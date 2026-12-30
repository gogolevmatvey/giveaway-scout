//! Parse only complete calendar days. Never turn a local date into midnight
//! UTC, nor infer a timezone from the customer's country or the app locale.
use regex::{Captures, Regex};
use std::sync::LazyLock;
use time::{Date, Month, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

static DATES: LazyLock<Regex> = LazyLock::new(|| {
    let month = r"(?:jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t(?:ember)?)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?|января|февраля|марта|апреля|мая|июня|июля|августа|сентября|октября|ноября|декабря)";
    let year = r"(?:,?\s+(20[0-9]{2})\b)?";
    Regex::new(&format!(
        r"(?x)
        \b([0-9]{{1,2}})(?:st|nd|rd|th)?\s+({month})\b{year}
        | \b({month})\.?\s+([0-9]{{1,2}})(?:st|nd|rd|th)?\b{year}
        | (?:(20[0-9]{{2}})\s*(?:年|년)\s*)?([0-9]{{1,2}})\s*(?:月|월)\s*([0-9]{{1,2}})\s*(?:日|일)
        | \b(20[0-9]{{2}})-([0-9]{{2}})-([0-9]{{2}})\b
    "
    ))
    .unwrap()
});

static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
    r"^,?\s*(?:(?:at|в|@|t)\s*)?([0-9]{1,2})(?::([0-9]{2}))?\s*(am|pm)?\s*",
    r"(?:(?:utc|gmt)\s*([+-])([0-9]{1,2})(?::?([0-9]{2}))?|",
    r"(utc|gmt|pst|pdt|est|edt|cet|cest|msk|мск|jst|kst|pacific daylight time|pacific standard time|z))\b"
)).unwrap()
});

const MONTHS: [(&str, &str); 12] = [
    ("jan", "января"),
    ("feb", "февраля"),
    ("mar", "марта"),
    ("apr", "апреля"),
    ("may", "мая"),
    ("jun", "июня"),
    ("jul", "июля"),
    ("aug", "августа"),
    ("sep", "сентября"),
    ("oct", "октября"),
    ("nov", "ноября"),
    ("dec", "декабря"),
];

fn calendar(caps: &Captures<'_>, published: Date) -> Option<Date> {
    let (year, month, day) = if caps.get(1).is_some() || caps.get(4).is_some() {
        let (y, m, d) = if caps.get(1).is_some() {
            (3, 2, 1)
        } else {
            (6, 4, 5)
        };
        let idx = MONTHS
            .iter()
            .position(|&(en, ru)| caps[m].starts_with(en) || &caps[m] == ru)?;
        (caps.get(y), idx as u8 + 1, caps[d].parse().ok()?)
    } else if caps.get(8).is_some() {
        (caps.get(7), caps[8].parse().ok()?, caps[9].parse().ok()?)
    } else {
        (caps.get(10), caps[11].parse().ok()?, caps[12].parse().ok()?)
    };
    let year = match year {
        Some(y) => y.as_str().parse().ok()?,
        None if u8::from(published.month()) >= 10 && month <= 3 => published.year() + 1,
        None => published.year(),
    };
    let date = Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()?;
    // Overnight announcements can be dated the preceding day in UTC.
    ((date - published).whole_days() >= -1).then_some(date)
}

fn clock(suffix: &str, day: Date) -> Option<String> {
    let c = CLOCK.captures(suffix)?;
    let mut hour = c[1].parse::<u8>().ok()?;
    let minute = c.get(2).map_or(Some(0), |m| m.as_str().parse().ok())?;
    if let Some(period) = c.get(3) {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + if period.as_str() == "pm" { 12 } else { 0 };
    } else if c.get(2).is_none() {
        return None;
    }
    let offset = if let Some(sign) = c.get(4) {
        let hours = c[5].parse::<i32>().ok()?;
        let mins = c
            .get(6)
            .map_or(Some(0), |m| m.as_str().parse::<i32>().ok())?;
        if hours > 14 || mins >= 60 {
            return None;
        }
        (hours * 60 + mins) * if sign.as_str() == "-" { -1 } else { 1 }
    } else {
        60 * match &c[7] {
            "pst" | "pacific standard time" => -8,
            "pdt" | "pacific daylight time" => -7,
            "est" => -5,
            "edt" => -4,
            "cet" => 1,
            "cest" => 2,
            "msk" | "мск" => 3,
            "jst" | "kst" => 9,
            "utc" | "gmt" | "z" => 0,
            _ => return None,
        }
    };
    day.with_hms(hour, minute, 0)
        .ok()?
        .assume_offset(UtcOffset::from_whole_seconds(offset * 60).ok()?)
        .to_offset(UtcOffset::UTC)
        .format(&Rfc3339)
        .ok()
}

pub(super) struct When {
    pub date: Date,
    pub at: Option<String>,
    pub first: usize,
    pub last: usize,
}

pub(super) fn find(text: &str, published: i64) -> impl Iterator<Item = When> + '_ {
    let published = OffsetDateTime::from_unix_timestamp(published)
        .ok()
        .map(|d| d.date());
    DATES.captures_iter(text).filter_map(move |caps| {
        let whole = caps.get(0)?;
        let day = calendar(&caps, published?)?;
        Some(When {
            date: day,
            at: clock(&text[whole.end()..], day),
            first: whole.start(),
            last: whole.end(),
        })
    })
}
