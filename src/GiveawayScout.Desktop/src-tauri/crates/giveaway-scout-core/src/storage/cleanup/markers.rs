//! Minimized replay keys. No titles, provider descriptions or URLs are retained.
use crate::{
    GameStore, GiveawayItem, GiveawaySource, StorageError, fanatical_game_slug, identify_campaign,
    storage::SteamCandidate,
};
use rusqlite::{OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

// Must remain stable across process restarts and Rust upgrades.
fn digest(value: &str) -> [u8; 16] {
    let mut result = [0; 16];
    result.copy_from_slice(&Sha256::digest(value.as_bytes())[..16]);
    result
}

fn event(key: &str) -> Option<[u8; 16]> {
    // These identities name an individual event. An article slug, a product
    // URL or a game title alone can be reused by an unrelated promotion.
    let bare = key.trim_start_matches("mobile:").trim_start_matches("dlc:");
    [
        "givee:event:",
        "gleam:",
        "alienwareArena:giveaway:",
        "gamesForFarm:",
    ]
    .iter()
    .any(|prefix| bare.starts_with(prefix))
    .then(|| digest(key))
}

pub(in crate::storage) fn retire(
    tx: &Transaction<'_>,
    id: &str,
    now: i64,
) -> Result<(), StorageError> {
    let mut members = tx.prepare(
        "SELECT m.tracking_key,c.identity,n.app_id FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         LEFT JOIN steam_news_offers n ON n.campaign_id=c.id
         WHERE c.id=?1 AND m.source_id NOT LIKE 'archived:%'"
    )?;
    let mut insert = tx.prepare(
        "INSERT OR REPLACE INTO retired_publications
           (key_hash,event_hash,source,store,is_dlc,last_seen,missing_since,absent_at,
            ended_at,package_id,package_start,steam_gap)
         SELECT ?1,?2,m.source,m.store,m.is_dlc,COALESCE(m.last_seen,?3),m.missing_since,
                CASE WHEN n.app_id IS NOT NULL THEN COALESCE(unixepoch(c.expires_at_utc),?3)
                     ELSE m.absent_at END,
                unixepoch(c.expires_at_utc),p.package_id,p.started_at,
                COALESCE(n.status='paid',unixepoch(o.absent_at_utc)>=unixepoch(c.expires_at_utc),0)
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         LEFT JOIN steam_news_offers n ON n.campaign_id=c.id
         LEFT JOIN steam_package_offers p ON p.campaign_id=c.id
         LEFT JOIN steam_campaign_observations o USING(tracking_key)
         WHERE m.tracking_key=?4",
    )?;
    let mut rows = members.query([id])?;
    while let Some(row) = rows.next()? {
        let key = row.get::<_, String>(0)?;
        let identity = row.get::<_, Option<String>>(1)?;
        let news_app = row.get::<_, Option<u32>>(2)?;
        insert.execute(params![
            digest(&key),
            news_app
                .map(steam_news_event)
                .or_else(|| identity.as_deref().and_then(event)),
            now,
            key
        ])?;
    }
    Ok(())
}

// A reminder has a new GID but does not normally start a new free period.
// Only a confirmed paid price between the two announcements proves a gap.
fn steam_news_event(app: u32) -> [u8; 16] {
    digest(&format!("steamNews:app:{app}"))
}

pub(in crate::storage) fn skip_steam_news(
    tx: &Transaction<'_>,
    app: u32,
    published: i64,
    now: i64,
) -> Result<bool, StorageError> {
    // The rolling feed cannot establish an absence after retention. Extend
    // replay protection for one year from this observation, never indefinitely.
    Ok(tx.execute(
        "UPDATE retired_publications SET last_seen=?3,absent_at=?3
         WHERE event_hash=?1 AND (steam_gap=0 OR ended_at>=?2)",
        params![steam_news_event(app), published, now],
    )? != 0)
}

struct Marker {
    end: Option<i64>,
    package: Option<u32>,
    start: Option<i64>,
    steam_gap: bool,
}

fn lookup(tx: &Transaction<'_>, key: &[u8; 16]) -> Result<Option<Marker>, StorageError> {
    Ok(tx.prepare(
        "SELECT ended_at,package_id,package_start,steam_gap FROM retired_publications WHERE key_hash=?1",
    )?.query_row([key], |r| Ok(Marker {
         end:r.get(0)?, package:r.get(1)?, start:r.get(2)?, steam_gap:r.get(3)?
    })).optional()?)
}

// A store-only listing is ambiguous. Keep the last known mobile classification
// unless the same listing has also appeared explicitly for PC.
pub(in crate::storage) fn retired_mobile_only(
    tx: &Transaction<'_>,
    mobile_key: &str,
    pc_key: &str,
) -> Result<bool, StorageError> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM retired_publications WHERE key_hash=?1)
            AND NOT EXISTS(SELECT 1 FROM campaign_members WHERE tracking_key=?2)
            AND NOT EXISTS(SELECT 1 FROM retired_publications WHERE key_hash=?3)",
        params![digest(mobile_key), pc_key, digest(pc_key)],
        |r| r.get(0),
    )?)
}

pub(super) fn observe_filtered(
    tx: &Transaction<'_>,
    keys: &[String],
    now: i64,
) -> Result<(), StorageError> {
    for key in keys {
        replay(tx, &digest(key), false, now)?;
    }
    Ok(())
}

fn replay(
    tx: &Transaction<'_>,
    key: &[u8; 16],
    new_period: bool,
    now: i64,
) -> Result<bool, StorageError> {
    if new_period {
        tx.execute("DELETE FROM retired_publications WHERE key_hash=?1", [key])?;
    } else {
        tx.prepare(
            "UPDATE retired_publications SET last_seen=?2,missing_since=NULL,
                absent_at=CASE WHEN source='steamNews' THEN ?2 END WHERE key_hash=?1",
        )?
        .execute(params![key, now])?;
    }
    Ok(!new_period)
}

// Steam packages can publish before their originating DLC feed is processed.
pub(in crate::storage) fn skip_package(
    tx: &Transaction<'_>,
    candidate: &SteamCandidate,
    now: i64,
) -> Result<bool, StorageError> {
    let key = digest(&candidate.item.tracking_key());
    let Some(marker) = lookup(tx, &key)? else {
        return Ok(false);
    };
    let new_period = candidate.offer.as_ref().is_some_and(|offer| {
        offer.deadline > now
            && (marker.package != Some(offer.package_id)
                || marker.start.zip(candidate.start).map_or_else(
                    || marker.end.is_some_and(|end| end <= now),
                    |(old, new)| old != new,
                ))
    });
    replay(tx, &key, new_period, now)
}

pub(in crate::storage) fn skip_item(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
    now: i64,
) -> Result<bool, StorageError> {
    let key = digest(&item.tracking_key());
    if let Some(marker) = lookup(tx, &key)? {
        let new_period = match marker.end {
            Some(end) if end <= now => renewed(tx, item, &marker, end, now)?,
            _ => false,
        };
        return replay(tx, &key, new_period, now);
    }
    // A different provider can link to an event we already announced.
    let Some(known) = event_of(tx, item)? else {
        return Ok(false);
    };
    let copied = tx.prepare(
        "INSERT INTO retired_publications(key_hash,event_hash,source,store,is_dlc,last_seen,ended_at)
         SELECT ?1,event_hash,?2,?3,?4,?5,ended_at FROM retired_publications WHERE event_hash=?6 LIMIT 1"
    )?.execute(params![key,item.source.storage_name(),item.store.storage_name(),item.is_dlc,now,known])?;
    Ok(copied != 0)
}

fn resolved(tx: &Transaction<'_>, item: &GiveawayItem) -> Result<Option<String>, StorageError> {
    Ok(tx
        .prepare("SELECT resolved_url FROM redirect_cache WHERE original_url=?1")?
        .query_row([&item.url], |r| r.get(0))
        .optional()?
        .flatten())
}

fn event_of(tx: &Transaction<'_>, item: &GiveawayItem) -> Result<Option<[u8; 16]>, StorageError> {
    if item.source == GiveawaySource::SteamNews {
        // Price transitions are keyed by app and verified period, never by URL.
        return Ok(None);
    }
    let target = resolved(tx, item)?;
    let Some(identity) = identify_campaign(
        item.source,
        &item.source_id,
        target.as_deref().unwrap_or(&item.url),
    ) else {
        return Ok(None);
    };
    let mobile = if item.mobile_platforms.is_mobile() {
        "mobile:"
    } else {
        ""
    };
    let dlc = if item.is_dlc { "dlc:" } else { "" };
    Ok(event(&format!("{mobile}{dlc}{}", identity.key)))
}

fn renewed(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
    marker: &Marker,
    end: i64,
    now: i64,
) -> Result<bool, StorageError> {
    use GiveawaySource::*;
    match item.source {
        SteamDb => Ok(marker.steam_gap
            && item
                .details
                .as_deref()
                .and_then(|date| OffsetDateTime::parse(date, &Rfc3339).ok())
                .is_some_and(|date| date.unix_timestamp() > now)),
        GiveeClub | GamerPower if item.store == GameStore::Gog => Ok(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM gog_links l JOIN gog_banner b ON l.slug=b.slug
             WHERE l.original_url=?1 AND unixepoch(b.checked_at_utc)>=?2-600
             AND unixepoch(b.expires_at_utc)>?2)",
            params![item.url, now],
            |r| r.get(0),
        )?),
        GamerPower | FreeSteamKeys if item.store == GameStore::Steam && !item.is_dlc => {
            let target = resolved(tx, item)?;
            let Some(slug) = fanatical_game_slug(target.as_deref().unwrap_or(&item.url)) else {
                return Ok(false);
            };
            Ok(tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM fanatical_pages WHERE slug=?1 AND
                unixepoch(checked_at_utc)>=?2 AND unixepoch(expires_at_utc)>?3 AND sold_out=0)",
                params![slug, end, now],
                |r| r.get(0),
            )?)
        }
        // Direct Epic and Fanatical keys already include the publication period.
        _ => Ok(false),
    }
}
