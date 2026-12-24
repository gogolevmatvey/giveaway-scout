use super::*;
use giveaway_scout_core::SourceFailureReason;
use std::sync::LazyLock;
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

fn data(ru: bool) -> &'static serde_json::Value {
    static EN: LazyLock<serde_json::Value> =
        LazyLock::new(|| serde_json::from_str(include_str!("../assets/en.json")).unwrap());
    static RU: LazyLock<serde_json::Value> =
        LazyLock::new(|| serde_json::from_str(include_str!("../assets/ru.json")).unwrap());
    if ru { &RU } else { &EN }
}
pub(super) fn tr(ru: bool, key: &str) -> String {
    let mut node = &data(ru)["strings"];
    for token in key.split('.') {
        node = &node[token];
    }
    node.as_str().unwrap_or(key).to_string()
}
pub(super) fn countries(ru: bool) -> Vec<(String, String)> {
    data(ru)["countries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r[0].as_str().unwrap().to_string(),
                r[1].as_str().unwrap().to_string(),
            )
        })
        .collect()
}
pub(super) fn default_settings() -> AppSettings {
    let mut value = giveaway_scout_platform::default_settings_for_profile(None);
    value.language_code = Some(
        if sys_locale::get_locale().is_some_and(|s| s.to_lowercase().starts_with("ru")) {
            "ru"
        } else {
            "en"
        }
        .into(),
    );
    value
}
pub(super) fn stamp(value: &str, settings: &AppSettings) -> String {
    let Ok(t) = OffsetDateTime::parse(value, &Rfc3339) else {
        return "—".into();
    };
    let local = t.to_offset(UtcOffset::local_offset_at(t).unwrap_or(UtcOffset::UTC));
    display(local, settings.date_format, settings.time_format)
}
fn display(t: OffsetDateTime, date: DateFormat, time: TimeFormat) -> String {
    let (year, month, day) = (t.year(), u8::from(t.month()), t.day());
    let date = match date {
        DateFormat::Dmy => format!("{day:02}.{month:02}.{year}"),
        DateFormat::Mdy => format!("{month}/{day}/{year}"),
        DateFormat::Ymd => format!("{year}-{month:02}-{day:02}"),
    };
    let (h, m) = (t.hour(), t.minute());
    match time {
        TimeFormat::H24 => format!("{date}, {h:02}:{m:02}"),
        TimeFormat::H12 => format!(
            "{date}, {}:{m:02} {}",
            (h + 11) % 12 + 1,
            if h < 12 { "AM" } else { "PM" }
        ),
    }
}
pub(super) fn name(s: GiveawaySource) -> &'static str {
    use GiveawaySource::*;
    match s {
        SteamDb => "SteamDB",
        FreeSteamKeys => "FreeSteamKeys",
        GamerPower => "GamerPower",
        GiveeClub => "Givee Club",
        GamesForFarm => "Games for Farm",
        Zeros => "Zeros",
        Fanatical => "Fanatical",
        EpicGamesStore => "Epic Games Store",
    }
}
fn recognized(value: &str) -> Option<GiveawaySource> {
    let s = value.replace(' ', "");
    GiveawaySource::ALL
        .into_iter()
        .find(|x| x.storage_name().eq_ignore_ascii_case(&s))
}
pub(super) fn describe(r: &NotificationRecord, ru: bool) -> String {
    let src = r.origin_source.or_else(|| recognized(&r.source));
    let mut tags = vec![];
    if src == Some(GiveawaySource::EpicGamesStore) {
        tags.push("Epic Games Store".to_string());
        if ru && r.mobile_platforms == giveaway_scout_core::MobilePlatforms::Mobile {
            tags.push("Мобильные устройства".to_owned());
        } else if let Some(dev) = r.mobile_platforms.display_name() {
            tags.push(dev.to_owned());
        }
        if r.is_dlc {
            tags.push("DLC".into());
        }
    } else {
        tags.push(
            r.platform_display_name(ru)
                .unwrap_or_else(|| tr(ru, "unknownPlatform")),
        );
        let origin = r
            .origin_name
            .clone()
            .or_else(|| src.map(|s| name(s).to_string()))
            .unwrap_or_else(|| tr(ru, "unknownSource"));
        if r.origin_source.is_none() && recognized(&origin).is_none() {
            let via = if r.detected_sources.is_empty() {
                src.into_iter().map(name).collect::<Vec<_>>()
            } else {
                r.detected_sources.iter().copied().map(name).collect()
            };
            tags.push(origin);
            if !via.is_empty() {
                tags.push(tr(ru, "foundVia").replace("{{sources}}", &via.join(", ")))
            }
        } else {
            tags.push(origin);
        }
    }
    tags.push(tr(
        ru,
        if r.is_hidden_games_for_farm_adult() {
            "openGiveawayList"
        } else if r.kind.eq_ignore_ascii_case("raffle") {
            "kind.raffle"
        } else {
            "kind.giveaway"
        },
    ));
    tags.join(" · ")
}
pub(super) fn failure(reason: &SourceFailureReason, ru: bool) -> String {
    use SourceFailureReason::*;
    let key = match reason {
        Timeout => "Timeout",
        Connection => "Connection",
        Http { status } => {
            return tr(
                ru,
                if *status == 429 {
                    "sourceErrorRateLimit"
                } else {
                    "sourceErrorHttp"
                },
            )
            .replace("{{status}}", &status.to_string());
        }
        InvalidFeed => "InvalidFeed",
        EpicCatalogUnavailable => "EpicCatalogUnavailable",
        EpicCatalogRegionUnverified => "EpicCatalogRegionUnverified",
        DlcFeedUnavailable => "DlcFeedUnavailable",
        ZerosConnectionLimit => "ZerosConnectionLimit",
        Unknown => "Unknown",
    };
    tr(ru, &format!("sourceError{key}"))
}

#[cfg(test)]
mod tests {
    use super::{
        DateFormat, GiveawaySource, OffsetDateTime, Rfc3339, TimeFormat, countries, describe,
        display, name, recognized, tr,
    };
    #[test]
    fn detection_and_device_labels() {
        let demo = crate::Backend::demo_profile(true, false);
        assert_eq!(
            describe(&demo.history[0], false),
            "Epic Games Store · Giveaway"
        );
        assert_eq!(
            describe(&demo.history[5], true),
            "Steam · Fanatical · Раздача"
        );
        assert_eq!(
            describe(&demo.history[6], false),
            "Epic Games · Android, iOS · GamerPower · Giveaway"
        );
        assert_eq!(
            describe(&demo.history[9], true),
            "Steam · Gleam · найдено через FreeSteamKeys · Раздача"
        );
        assert_eq!(
            describe(&demo.history[7], false),
            "Steam · Givee Club · Raffle"
        );
    }
    #[test]
    fn date_formats() {
        let dt = OffsetDateTime::parse("2026-12-18T18:05:00Z", &Rfc3339).unwrap();
        assert_eq!(
            display(dt, DateFormat::Dmy, TimeFormat::H24),
            "18.12.2026, 18:05"
        );
        assert_eq!(
            display(dt, DateFormat::Mdy, TimeFormat::H12),
            "12/18/2026, 6:05 PM"
        );
        assert_eq!(
            display(
                dt.replace_hour(0).unwrap(),
                DateFormat::Ymd,
                TimeFormat::H12
            ),
            "2026-12-18, 12:05 AM"
        );
    }
    #[test]
    fn catalogs() {
        for ru in [true, false] {
            assert_eq!(countries(ru).len(), 249);
            for s in GiveawaySource::ALL {
                assert_eq!(recognized(name(s)), Some(s));
                assert!(
                    !tr(ru, &format!("{}Description", s.storage_name())).ends_with("Description")
                );
            }
        }
    }
}
