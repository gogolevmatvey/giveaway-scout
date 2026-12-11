use rusqlite::{Transaction, params};

use crate::{GameStore, GiveawayItem, GiveawayKind, GiveawaySource, StorageError};

pub(super) fn display_title(item: &GiveawayItem) -> &str {
    notification_title(item.source, item.kind, item.store, &item.title)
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
    let suffixes: &[&str] = match store {
        GameStore::EpicGames => &[" (Epic Games) Giveaway", " (Epic Games Store) Giveaway"],
        GameStore::Gog => &[" (GOG) Giveaway"],
        GameStore::Steam => &[" (Steam) Giveaway"],
        GameStore::Unknown => return title,
    };
    let trimmed = title.trim_end();
    suffixes
        .iter()
        .find_map(|suffix| {
            let split = trimmed.len().checked_sub(suffix.len())?;
            if !trimmed.get(split..)?.eq_ignore_ascii_case(suffix) {
                return None;
            }
            let name = trimmed[..split].trim_end();
            (!name.trim().is_empty()).then_some(name)
        })
        .unwrap_or(title)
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
    let titles = {
        let mut statement = transaction.prepare(
            "SELECT DISTINCT c.id,c.title,c.kind,c.store FROM campaigns c
             JOIN campaign_members m ON m.campaign_id=c.id AND m.title=c.title
                 AND m.kind=c.kind AND m.store=c.store
             WHERE m.source='giveeClub' AND c.origin_source IS NOT 'epicGamesStore'
                 AND c.origin_source IS NOT 'steamDb'",
        )?;
        statement
            .query_map([], |row| {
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
        let cleaned = givee_club_title(kind, GameStore::from_storage_name(&store), &title);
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
