use std::io::Write;

use giveaway_scout_core::{Database, NotificationRecord};

fn find(database: &Database, id: &str) -> Result<NotificationRecord, String> {
    database
        .notification(id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("History record not found: {id}"))
}

pub fn read(
    database: &Database,
    id: &str,
    writer: &mut impl Write,
    json: bool,
) -> Result<(), String> {
    let record = find(database, id)?;
    let settings = database.settings().map_err(|error| error.to_string())?;
    let format = crate::output::DisplayFormat::new(&settings);
    let record = crate::output::localized_record(&record, format.ru);
    crate::output::read_record(writer, &record, format, json)?;
    database
        .mark_notification_read(id)
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn open_with(
    database: &Database,
    id: &str,
    launch: impl FnOnce(&str) -> Result<(), String>,
) -> Result<String, String> {
    let record = find(database, id)?;
    let url =
        url::Url::parse(&record.url).map_err(|error| format!("Invalid giveaway URL: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only HTTP(S) giveaway URLs can be opened".to_owned());
    }
    launch(url.as_str())?;
    database
        .mark_notification_read(id)
        .map_err(|error| error.to_string())?;
    Ok(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use giveaway_scout_core::{
        GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    };
    use std::{cell::Cell, io};

    fn seed(url: &str) -> (Database, NotificationRecord) {
        let mut database = Database::open_in_memory().unwrap();
        let mut settings = database.settings().unwrap();
        settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
        database.update_settings(&settings).unwrap();
        database
            .process_discovered_items(
                &[GiveawayItem {
                    source: GiveawaySource::GiveeClub,
                    source_id: "read-fixture".into(),
                    title: "Тестовая игра".into(),
                    url: url.into(),
                    kind: GiveawayKind::Giveaway,
                    store: GameStore::Steam,
                    mobile_platforms: Default::default(),
                    is_dlc: false,
                    details: None,
                }],
                &[GiveawaySource::GiveeClub],
            )
            .unwrap();
        let record = database.notifications().unwrap().remove(0);
        (database, record)
    }

    struct BrokenOutput {
        flush_fails: bool,
    }
    impl Write for BrokenOutput {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.flush_fails {
                Ok(bytes.len())
            } else {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }

    #[test]
    fn steam_news_has_two_links_a_calendar_date_and_machine_readable_status() {
        use giveaway_scout_core::{DateFormat, SteamNewsDetails, SteamNewsStatus};
        let (database, mut row) = seed("https://store.steampowered.com/app/3751810/");
        let link = "https://steamcommunity.com/ogg/3751810/announcements/detail/759583093144160201";
        row.kind = GiveawayKind::GoingPaid.storage_name().into();
        row.source = GiveawaySource::SteamNews.storage_name().into();
        row.steam_news = Some(SteamNewsDetails {
            date: "2026-12-29".into(),
            at_utc: None,
            tentative: true,
            status: SteamNewsStatus::Planned,
            announcement_url: link.into(),
        });
        for (language, date, label) in [
            (
                "en",
                DateFormat::Mdy,
                "Expected to become a paid game on 12/29/2026",
            ),
            (
                "ru",
                DateFormat::Dmy,
                "Предварительная дата перехода на платную модель — 29.12.2026",
            ),
        ] {
            let mut settings = database.settings().unwrap();
            settings.language_code = Some(language.into());
            settings.date_format = date;
            let format = crate::output::DisplayFormat::new(&settings);
            let mut output = Vec::new();
            crate::output::history_record(&mut output, &row, format).unwrap();
            let result = String::from_utf8(output).unwrap();
            assert!(result.lines().any(|line| line == label));
            assert!(
                result.contains("Steam News") && result.contains(link) && result.contains(&row.url)
            );
            let mut json = Vec::new();
            crate::output::notification(&mut json, &row, format, true).unwrap();
            let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
            let record = &value["record"];
            assert_eq!(record["kind"], "goingPaid");
            assert_eq!(record["steamNews"]["date"], "2026-12-29");
            assert_eq!(record["steamNews"]["tentative"], true);
            assert_eq!(record["steamNews"]["announcementUrl"], link);
            assert_eq!(record["steamNews"]["status"], "planned");
            assert!(record.get("expiresAtUtc").is_none());
        }
    }

    #[test]
    fn claim_page_is_localized_and_in_json() {
        let (database, mut record) = seed("https://store.steampowered.com/app/123/");
        record.claim_page_title = Some("Winter ride".into());
        let mut settings = database.settings().unwrap();
        for (lang, prefix) in [
            ("en", "Claim on the page for"),
            ("ru", "Получить на странице"),
        ] {
            settings.language_code = Some(lang.into());
            let format = crate::output::DisplayFormat::new(&settings);
            let mut out = Vec::new();
            crate::output::notification(&mut out, &record, format, false).unwrap();
            let text = String::from_utf8(out).unwrap();
            assert!(text.contains(&format!("{prefix} Winter ride")));
            assert!(text.contains(&record.url));
            let mut json = Vec::new();
            crate::output::notification(&mut json, &record, format, true).unwrap();
            let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
            assert_eq!(value["record"]["claimPageTitle"], "Winter ride");
        }
    }

    #[test]
    fn epic_fallback_uses_the_store_in_text_and_keeps_discovery_metadata_in_json() {
        let (database, mut record) = seed("https://example.invalid/game");
        record.source = GiveawaySource::GamerPower.storage_name().into();
        record.origin_source = Some(GiveawaySource::EpicGamesStore);
        record.origin_name = None;
        record.store = GameStore::EpicGames;
        record.detected_sources = vec![GiveawaySource::GamerPower, GiveawaySource::GiveeClub];
        let format = crate::output::DisplayFormat::new(&database.settings().unwrap());
        let mut output = Vec::new();
        crate::output::history_record(&mut output, &record, format).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("Epic Games Store"));
        assert!(!text.contains(&record.source));
        let mut json = Vec::new();
        crate::output::notification(&mut json, &record, format, true).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(value["record"]["source"], record.source);
        assert_eq!(
            value["record"]["detectedSources"].as_array().unwrap().len(),
            2
        );
    }

    #[test]
    fn text_notifications_format_expiry_and_omit_unknown_store_for_mobile_offers() {
        let (database, mut record) = seed("https://example.invalid/game");
        let mut settings = database.settings().unwrap();
        record.received_at_utc = "2026-01-09T14:00:00Z".into();
        record.expires_at_utc = Some("2026-04-04T03:00:00Z".into());
        record.store = GameStore::Unknown;
        record.mobile_platforms = giveaway_scout_core::MobilePlatforms::Ios;
        for (language, prefix) in [("en", "Until "), ("ru", "До ")] {
            settings.language_code = Some(language.into());
            let format = crate::output::DisplayFormat::new(&settings);
            let mut output = Vec::new();
            crate::output::notification(&mut output, &record, format, false).unwrap();
            let text = String::from_utf8(output).unwrap();
            assert!(text.contains("(iOS, "));
            assert!(!text.contains("Unknown"));
            assert!(!text.contains(&record.received_at_utc));
            assert!(!text.contains(record.expires_at_utc.as_deref().unwrap()));
            assert!(text.lines().any(|line| line.starts_with(prefix)));
            let mut output = Vec::new();
            crate::output::notification(&mut output, &record, format, true).unwrap();
            let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(json["record"]["receivedAtUtc"], record.received_at_utc);
            assert_eq!(json["record"]["expiresAtUtc"], "2026-04-04T03:00:00Z");
        }
    }

    #[test]
    fn failed_write_or_flush_does_not_mark_read_in_either_format() {
        for json in [false, true] {
            for flush_fails in [false, true] {
                let (database, record) = seed("https://example.invalid/game");
                assert!(
                    read(
                        &database,
                        &record.id,
                        &mut BrokenOutput { flush_fails },
                        json
                    )
                    .is_err()
                );
                assert_eq!(database.notification(&record.id).unwrap().unwrap(), record);
                let mut output = Vec::new();
                read(&database, &record.id, &mut output, json).unwrap();
                let updated = database.notification(&record.id).unwrap().unwrap();
                assert!(updated.read_at_utc.is_some());
                assert_eq!(updated.delivery_state, record.delivery_state);
                assert_eq!(updated.delivery_attempts, record.delivery_attempts);
                if json {
                    let document: serde_json::Value = serde_json::from_slice(&output).unwrap();
                    assert_eq!(document["id"], record.id);
                    assert!(document.get("readAtUtc").is_none());
                }
            }
        }
    }

    #[test]
    fn browser_failure_preserves_unread_and_success_preserves_delivery() {
        let (database, before) = seed("https://example.invalid/Игра");
        assert!(open_with(&database, &before.id, |_| Err("No browser".into())).is_err());
        assert_eq!(database.notification(&before.id).unwrap().unwrap(), before);
        let url = open_with(&database, &before.id, |url| {
            assert_eq!(url, "https://example.invalid/%D0%98%D0%B3%D1%80%D0%B0");
            assert!(
                database
                    .notification(&before.id)
                    .unwrap()
                    .unwrap()
                    .read_at_utc
                    .is_none()
            );
            Ok(())
        })
        .unwrap();
        assert!(url.starts_with("https://"));
        let mut after = database.notification(&before.id).unwrap().unwrap();
        assert!(after.read_at_utc.take().is_some());
        assert_eq!(after, before);
    }

    #[test]
    fn unsafe_url_and_missing_id_never_reach_launcher() {
        for url in [
            "file:///C:/Windows/notepad.exe",
            "javascript:alert(1)",
            "not a URL",
        ] {
            let (database, before) = seed(url);
            let called = Cell::new(false);
            assert!(
                open_with(&database, &before.id, |_| {
                    called.set(true);
                    Ok(())
                })
                .is_err()
            );
            assert!(!called.get());
            assert_eq!(database.notification(&before.id).unwrap().unwrap(), before);
            assert!(
                open_with(&database, "missing", |_| {
                    called.set(true);
                    Ok(())
                })
                .is_err()
            );
            assert!(!called.get());
        }
    }
}
