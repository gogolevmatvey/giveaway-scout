use std::borrow::Cow;

use rusqlite::{Transaction, params};

use crate::{GameStore, GiveawayItem, GiveawayKind, GiveawaySource, StorageError};

pub(super) fn display_title(item: &GiveawayItem) -> Cow<'_, str> {
    if item.is_dlc
        && matches!(
            item.source,
            GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower
        )
    {
        return dlc_title(item);
    }
    let title = notification_title(item.source, item.kind, item.store, &item.title);
    if item.source == GiveawaySource::GamerPower
        && item.mobile_platforms.is_mobile()
        && title == item.title
    {
        return strip_giveaway_suffix(
            title,
            &[
                " (Android) Giveaway",
                " (iOS) Giveaway",
                " (Android, iOS) Giveaway",
                " (iOS, Android) Giveaway",
                " Giveaway",
            ],
        )
        .unwrap_or(title)
        .into();
    }
    title.into()
}

fn dlc_title(item: &GiveawayItem) -> Cow<'_, str> {
    let mut name = item.title.as_str();
    if item.source == GiveawaySource::GamerPower {
        let platform: &[&str] = match item.store {
            GameStore::Steam => &[" (Steam)", " Steam", " Steam Keys"],
            GameStore::EpicGames => &[
                " (Epic Games)",
                " (Epic Games Store)",
                " Epic Games Store",
                " Epic Games",
            ],
            GameStore::Gog => &[" (GOG)", " (GOG.com)", " GOG", " GOG.com"],
            GameStore::Unknown => &[],
        };
        let claim = strip_giveaway_suffix(name, &[" Giveaway"]).unwrap_or(name);
        let without_key = strip_giveaway_suffix(claim, &[" Key"]).unwrap_or(claim);
        let without_dlc =
            strip_giveaway_suffix(without_key, &[" DLC", " (DLC)"]).unwrap_or(without_key);
        // Preserve the last word of a real title such as "The Key".
        name = strip_giveaway_suffix(without_dlc, platform).unwrap_or(claim);
        if item.mobile_platforms.is_mobile() {
            name = strip_giveaway_suffix(
                name,
                &[
                    " (Mobile)",
                    " (Android)",
                    " (iOS)",
                    " (Android, iOS)",
                    " (iOS, Android)",
                ],
            )
            .unwrap_or(name);
        }
    }
    name = strip_giveaway_suffix(name, &[" DLC", " (DLC)"]).unwrap_or(name);

    // Both feeds use a colon or a spaced dash between the game and add-on.
    // Keep the original in campaign_members and don't change internal hyphens.
    if !name.contains(": ") {
        for separator in [" - ", " – ", " — "] {
            if let Some((game, addon)) = name.split_once(separator) {
                return format!("{game}: {addon}").into();
            }
        }
    }
    name.into()
}

pub(super) fn notification_title(
    source: GiveawaySource,
    kind: GiveawayKind,
    store: GameStore,
    title: &str,
) -> &str {
    match source {
        GiveawaySource::GiveeClub => givee_club_title(kind, store, title),
        GiveawaySource::GamerPower if kind == GiveawayKind::Giveaway => {
            gamer_power_title(store, title)
        }
        _ => title,
    }
}

fn gamer_power_title(store: GameStore, title: &str) -> &str {
    if let Some(name) = crate::sources::mobile_title(title) {
        return name;
    }
    let suffixes: &[&str] = match store {
        GameStore::EpicGames => &[" (Epic Games) Giveaway", " (Epic Games Store) Giveaway"],
        GameStore::Gog => &[" (GOG) Giveaway"],
        GameStore::Steam => {
            return strip_words(title, &["Steam", "Key", "Giveaway"])
                .or_else(|| strip_words(title, &["(Steam)", "Key", "Giveaway"]))
                .or_else(|| strip_words(title, &["(Steam)", "Giveaway"]))
                .filter(|name| !name.is_empty())
                .unwrap_or(title);
        }
        GameStore::Unknown => return title,
    };
    strip_giveaway_suffix(title, suffixes).unwrap_or(title)
}

fn strip_giveaway_suffix<'a>(title: &'a str, suffixes: &[&str]) -> Option<&'a str> {
    let trimmed = title.trim_end();
    suffixes.iter().find_map(|suffix| {
        let split = trimmed.len().checked_sub(suffix.len())?;
        if !trimmed.get(split..)?.eq_ignore_ascii_case(suffix) {
            return None;
        }
        let name = trimmed[..split].trim_end();
        (!name.trim().is_empty()).then_some(name)
    })
}

fn givee_club_title(kind: GiveawayKind, store: GameStore, title: &str) -> &str {
    let Some(without_kind) = strip_words(title, &[kind.storage_name()]) else {
        return title;
    };
    let without_keys = strip_words(without_kind, &["cdkeys"]).unwrap_or(without_kind);
    let name = match store {
        GameStore::Steam => strip_words(without_keys, &["Steam"]),
        GameStore::EpicGames => strip_words(without_keys, &["Epic", "Games", "Store"])
            .or_else(|| strip_words(without_keys, &["Epic", "Games"])),
        _ => None,
    };
    name.filter(|name| !name.is_empty()).unwrap_or(title)
}

fn strip_words<'a>(mut text: &'a str, words: &[&str]) -> Option<&'a str> {
    for word in words.iter().rev() {
        let text_end = text.trim_end();
        let (prefix, token) = text_end
            .rsplit_once(char::is_whitespace)
            .unwrap_or(("", text_end));
        if !token.eq_ignore_ascii_case(word) {
            return None;
        }
        text = prefix;
    }
    Some(text.trim_end())
}

pub(in crate::storage) fn migrate_givee_club_titles(
    transaction: &Transaction<'_>,
) -> Result<(), StorageError> {
    migrate_source_titles(transaction, GiveawaySource::GiveeClub)
}

pub(in crate::storage) fn migrate_gamer_power_titles(
    transaction: &Transaction<'_>,
) -> Result<(), StorageError> {
    migrate_source_titles(transaction, GiveawaySource::GamerPower)
}

fn migrate_source_titles(
    transaction: &Transaction<'_>,
    source: GiveawaySource,
) -> Result<(), StorageError> {
    // Only change titles still attributable to a raw member of this source.
    // A verified store's title is authoritative even when the words match.
    let titles = {
        let mut statement = transaction.prepare(
            "SELECT DISTINCT c.id,c.title,c.kind,c.store FROM campaigns c
             JOIN campaign_members m ON m.campaign_id=c.id AND m.title=c.title
                 AND m.kind=c.kind AND m.store=c.store
             WHERE m.source=?1 AND c.origin_source IS NOT 'epicGamesStore'
                 AND c.origin_source IS NOT 'steamDb' AND c.origin_source IS NOT 'fanatical'",
        )?;
        statement
            .query_map([source.storage_name()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    for (id, title, kind, store) in titles {
        let kind = match kind.as_str() {
            "giveaway" => GiveawayKind::Giveaway,
            "raffle" => GiveawayKind::Raffle,
            _ => continue,
        };
        let store = GameStore::from_storage_name(&store);
        if source == GiveawaySource::GamerPower && store != GameStore::Steam {
            continue;
        }
        let cleaned = notification_title(source, kind, store, &title);
        if cleaned != title {
            transaction.execute(
                "UPDATE campaigns SET title=?1 WHERE id=?2",
                params![cleaned, id],
            )?;
            transaction.execute(
                "UPDATE notification_history SET title=?1 WHERE id IN
                   (SELECT notification_id FROM notification_campaigns WHERE campaign_id=?2)",
                params![cleaned, id],
            )?;
        }
    }
    Ok(())
}
