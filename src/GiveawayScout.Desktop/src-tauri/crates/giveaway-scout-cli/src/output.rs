use chrono::{DateTime, Local, NaiveDate, TimeZone};
use giveaway_scout_core::{
    AppSettings, DateFormat, GiveawaySource, NotificationRecord, SteamNewsDetails, SteamNewsStatus,
    TimeFormat,
};
use serde::Serialize;
use std::{
    borrow::Cow,
    fmt,
    io::{self, Write},
};

#[derive(Clone, Copy)]
pub struct DisplayFormat {
    pub ru: bool,
    date: DateFormat,
    time: TimeFormat,
}

impl DisplayFormat {
    pub fn new(settings: &AppSettings) -> Self {
        Self {
            ru: russian(settings),
            date: settings.date_format,
            time: settings.time_format,
        }
    }

    fn date_pattern(self) -> &'static str {
        match self.date {
            DateFormat::Dmy => "%d.%m.%Y",
            DateFormat::Mdy => "%-m/%-d/%Y",
            DateFormat::Ymd => "%Y-%m-%d",
        }
    }

    fn date_time(self, value: &str, zone: &impl TimeZone) -> String {
        let Ok(instant) = DateTime::parse_from_rfc3339(value) else {
            return one_line(value);
        };
        // Resolve the offset at each event separately, including DST changes
        // between receipt and expiry of the same offer.
        let local = instant.with_timezone(zone).naive_local();
        let date = self.date_pattern();
        let time = match self.time {
            TimeFormat::H24 => "%H:%M",
            TimeFormat::H12 => "%-I:%M %p",
        };
        format!("{}, {}", local.format(date), local.format(time))
    }

    fn news_status(self, news: &SteamNewsDetails) -> String {
        use SteamNewsStatus::*;
        match news.status {
            Planned => {
                let date = if let Some(at) = &news.at_utc {
                    self.date_time(at, &Local)
                } else {
                    NaiveDate::parse_from_str(&news.date, "%Y-%m-%d")
                        .map(|day| day.format(self.date_pattern()).to_string())
                        .unwrap_or_else(|_| "—".into())
                };
                let label = if news.tentative {
                    text(
                        self.ru,
                        "Предварительная дата перехода на платную модель —",
                        "Expected to become a paid game on",
                    )
                } else {
                    text(self.ru, "Станет платной", "Becomes a paid game on")
                };
                return format!("{label} {date}");
            }
            Overdue => text(
                self.ru,
                "Объявленная дата прошла, игра пока бесплатна",
                "The announced date has passed. The game is still free.",
            ),
            Cancelled => text(
                self.ru,
                "Разработчик отменил переход на платную модель",
                "The developer cancelled the price change.",
            ),
            Paid => text(self.ru, "Игра стала платной", "The game is now paid."),
            Undated => text(
                self.ru,
                "Переход отложен, новая дата пока неизвестна",
                "The price change was postponed. No new date has been announced.",
            ),
        }
        .into()
    }
}

pub fn localized_record(record: &NotificationRecord, ru: bool) -> Cow<'_, NotificationRecord> {
    match record.hidden_games_for_farm_title(ru) {
        Some(title) if title != record.title => {
            let mut localized = record.clone();
            localized.title = title.to_owned();
            Cow::Owned(localized)
        }
        _ => Cow::Borrowed(record),
    }
}

/// Flush before acknowledging delivery. stdout and SQLite cannot be committed
/// atomically, so an interrupted process can retry a partially printed record.
pub fn notification(
    writer: &mut impl Write,
    record: &NotificationRecord,
    format: DisplayFormat,
    json: bool,
) -> Result<(), String> {
    if json {
        serde_json::to_writer(
            &mut *writer,
            &serde_json::json!({"type":"notification","record":record}),
        )
        .map_err(|error| error.to_string())?;
        writeln!(writer).map_err(|error| error.to_string())?;
    } else {
        let source = if record.is_hidden_games_for_farm_adult() {
            "Games for Farm"
        } else if record.steam_news.is_some() {
            "Steam News"
        } else if record.origin_source == Some(GiveawaySource::EpicGamesStore) {
            "Epic Games Store"
        } else if record.origin_name.is_none() && record.source.eq_ignore_ascii_case("fanatical") {
            "Fanatical"
        } else {
            record.origin_name.as_deref().unwrap_or(&record.source)
        };
        let platform = record
            .platform_display_name(format.ru)
            .unwrap_or_else(|| "Unknown".to_owned());
        writeln!(
            writer,
            "ID: {}\n[{}] {} ({}, {})",
            one_line(&record.id),
            format.date_time(&record.received_at_utc, &Local),
            one_line(&record.title),
            platform,
            one_line(source),
        )
        .map_err(|error| error.to_string())?;
        if let Some(news) = &record.steam_news {
            writeln!(
                writer,
                "{}\n{} {}",
                format.news_status(news),
                text(format.ru, "Объявление", "Announcement"),
                one_line(&news.announcement_url),
            )
            .map_err(|error| error.to_string())?;
        }
        if let Some(page) = &record.claim_page_title {
            writeln!(
                writer,
                "{} {}",
                text(format.ru, "Получить на странице", "Claim on the page for"),
                one_line(page)
            )
            .map_err(|error| error.to_string())?;
        }
        if let Some(expiry) = &record.expires_at_utc {
            writeln!(
                writer,
                "{} {}",
                text(format.ru, "До", "Until"),
                format.date_time(expiry, &Local)
            )
            .map_err(|error| error.to_string())?;
        }
        writeln!(writer, "{}", one_line(&record.url)).map_err(|error| error.to_string())?;
    }
    writer.flush().map_err(|error| error.to_string())
}

pub fn history_record(
    writer: &mut impl Write,
    record: &NotificationRecord,
    format: DisplayFormat,
) -> Result<(), String> {
    let status = if record.read_at_utc.is_some() {
        text(format.ru, "прочитано", "read")
    } else {
        text(format.ru, "не прочитано", "unread")
    };
    write!(writer, "[{status}] ").map_err(|error| error.to_string())?;
    notification(writer, record, format, false)
}

pub fn read_record(
    writer: &mut impl Write,
    record: &NotificationRecord,
    format: DisplayFormat,
    json: bool,
) -> Result<(), String> {
    if !json {
        return notification(writer, record, format, false);
    }
    let mut contents = serde_json::to_value(record).map_err(|error| error.to_string())?;
    // The read receipt is committed only after this document is flushed. Do not
    // present the old receipt as the result of the command.
    if let Some(fields) = contents.as_object_mut() {
        fields.remove("readAtUtc");
    }
    serde_json::to_writer(&mut *writer, &contents).map_err(|error| error.to_string())?;
    writeln!(writer).map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())
}

fn one_line(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

pub fn write_diagnostic(writer: &mut impl Write, message: fmt::Arguments<'_>) -> io::Result<()> {
    writeln!(writer, "{}", one_line(&message.to_string()))
}

#[cfg(any(not(target_os = "linux"), test))]
pub fn safe_notes(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() && !matches!(character, '\n' | '\t') {
                ' '
            } else {
                character
            }
        })
        .collect()
}

pub fn json(value: &impl Serialize) -> Result<(), String> {
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    writeln!(writer).map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())
}

pub fn russian(settings: &AppSettings) -> bool {
    match settings.language_code.as_deref() {
        Some("ru") => true,
        Some("en") => false,
        _ => sys_locale::get_locale().is_some_and(|locale| locale.to_lowercase().starts_with("ru")),
    }
}

pub fn text(ru: bool, russian: &'static str, english: &'static str) -> &'static str {
    if ru { russian } else { english }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;
    use giveaway_scout_core::{
        Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
        dispatch_pending_notifications,
    };
    use std::sync::Mutex;

    #[test]
    fn date_and_time_preferences_are_independent_of_language() {
        let zone = FixedOffset::east_opt(3 * 3600).unwrap();
        for ru in [true, false] {
            for (date, expected_date) in [
                (DateFormat::Dmy, "09.01.2026"),
                (DateFormat::Mdy, "1/9/2026"),
                (DateFormat::Ymd, "2026-01-09"),
            ] {
                for (time, expected_time) in
                    [(TimeFormat::H24, "18:05"), (TimeFormat::H12, "6:05 PM")]
                {
                    let format = DisplayFormat { ru, date, time };
                    assert_eq!(
                        format.date_time("2026-01-09T15:05:45.123Z", &zone),
                        format!("{expected_date}, {expected_time}")
                    );
                }
            }
        }
    }

    #[test]
    fn event_offsets_can_change_the_day_and_hour() {
        let format = DisplayFormat {
            ru: false,
            date: DateFormat::Ymd,
            time: TimeFormat::H12,
        };
        let winter = FixedOffset::west_opt(5 * 3600).unwrap();
        let summer = FixedOffset::west_opt(4 * 3600).unwrap();
        for (timestamp, offset, expected) in [
            ("2026-01-01T04:05:00Z", winter, "2025-12-31, 11:05 PM"),
            ("2026-01-01T05:05:00Z", winter, "2026-01-01, 12:05 AM"),
            ("2026-01-01T17:05:00Z", winter, "2026-01-01, 12:05 PM"),
            ("2026-03-08T06:59:00Z", winter, "2026-03-08, 1:59 AM"),
            ("2026-03-08T07:00:00Z", summer, "2026-03-08, 3:00 AM"),
        ] {
            assert_eq!(format.date_time(timestamp, &offset), expected);
        }
        assert_eq!(format.date_time("invalid\nvalue", &summer), "invalid value");
    }

    #[test]
    fn terminal_text_does_not_inject_control_sequences() {
        assert_eq!(one_line("Game\n\u{1b}[31m"), "Game  [31m");
        assert_eq!(
            safe_notes("Notes\n\u{1b}]8;;evil\u{7}"),
            "Notes\n ]8;;evil "
        );
    }

    #[test]
    fn diagnostic_writes_one_line_and_preserves_printable_unicode() {
        let mut output = Vec::new();
        let message = "Игра 🎮\tцена\r\nдетали\u{7f}\u{85}ok";
        write_diagnostic(&mut output, format_args!("Source: {message}")).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "Source: Игра 🎮 цена  детали  ok\n"
        );
    }

    #[test]
    fn failed_flush_stays_pending_and_successful_retry_preserves_unread() {
        struct BrokenFlush(Vec<u8>);
        impl Write for BrokenFlush {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "test pipe closed",
                ))
            }
        }
        let mut database = Database::open_in_memory().unwrap();
        let mut settings = database.settings().unwrap();
        settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
        database.update_settings(&settings).unwrap();
        database
            .process_discovered_items(
                &[GiveawayItem {
                    source: GiveawaySource::GiveeClub,
                    source_id: "stdout-test".into(),
                    title: "Игра".into(),
                    url: "https://example.invalid/game".into(),
                    kind: GiveawayKind::Giveaway,
                    store: GameStore::Steam,
                    mobile_platforms: Default::default(),
                    is_dlc: false,
                    details: None,
                }],
                &[GiveawaySource::GiveeClub],
            )
            .unwrap();
        let database = Mutex::new(database);
        let mut broken = BrokenFlush(Vec::new());
        let report = dispatch_pending_notifications(&database, |record, settings| {
            notification(&mut broken, record, DisplayFormat::new(settings), true)
        })
        .unwrap();
        assert_eq!(report.failed, 1);
        let pending = database.lock().unwrap().pending_notifications().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].read_at_utc.is_none());
        let mut output = Vec::new();
        let report = dispatch_pending_notifications(&database, |record, settings| {
            notification(&mut output, record, DisplayFormat::new(settings), true)
        })
        .unwrap();
        assert_eq!(report.delivered, 1);
        assert!(
            database
                .lock()
                .unwrap()
                .pending_notifications()
                .unwrap()
                .is_empty()
        );
        assert!(
            database.lock().unwrap().notifications().unwrap()[0]
                .read_at_utc
                .is_none()
        );
        let value: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(value["type"], "notification");
        assert_eq!(value["record"]["title"], "Игра");
        assert_eq!(value["record"]["receivedAtUtc"], pending[0].received_at_utc);
    }
}
