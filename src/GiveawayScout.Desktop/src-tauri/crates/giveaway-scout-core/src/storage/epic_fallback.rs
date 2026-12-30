//! A technical failure is not store evidence. Keep the listing's real identity
//! and the original wait until the selected store can confirm or reject it.
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{
    Database, GiveawayItem, GiveawaySource, NotificationRecord, StorageError, campaigns,
    enqueue_notification, now_utc,
};
use crate::{GameStore, GiveawayKind, campaign_identity::epic_store_product_slug};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EpicProductStatus {
    Confirmed,
    Rejected,
    Unavailable,
}

// The parent wait already owns the normalized product slug and country.
// Do not enroll old waits until the source lists the game again.
pub(super) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS epic_link_checks (
            tracking_key TEXT PRIMARY KEY REFERENCES origin_waits(tracking_key) ON DELETE CASCADE,
            notification_id TEXT REFERENCES notification_history(id) ON DELETE CASCADE,
            last_attempt REAL
         );
         CREATE INDEX IF NOT EXISTS idx_epic_link_card ON epic_link_checks(notification_id);";

pub(super) fn migrate(tx: &Transaction<'_>, at: &str) -> Result<(), StorageError> {
    tx.execute_batch(SCHEMA)?;
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (36,?1)",
        [at],
    )?;
    Ok(())
}

pub(super) fn begin_feed(tx: &Transaction<'_>, source: GiveawaySource) -> Result<(), StorageError> {
    // A previous release may have saved waits for games that are no longer
    // listed. A successful empty feed also invalidates unseen candidates.
    tx.execute(
        "DELETE FROM epic_link_checks WHERE notification_id IS NULL AND tracking_key IN
         (SELECT tracking_key FROM campaign_members WHERE source=?1)",
        [source.storage_name()],
    )?;
    Ok(())
}

pub(super) fn observe(tx: &Transaction<'_>, tracking: &str) -> Result<(), StorageError> {
    tx.execute(
        "INSERT OR IGNORE INTO epic_link_checks(tracking_key)
         SELECT tracking_key FROM origin_waits WHERE tracking_key=?1 AND target_source='epicGamesStore'",
        [tracking],
    )?;
    Ok(())
}

pub(super) fn visible(db: &Connection, tracking: &str) -> Result<bool, StorageError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM epic_link_checks WHERE tracking_key=?1 AND notification_id IS NOT NULL)",
        [tracking], |row| row.get(0),
    )?)
}

fn opening_url(original: &str, slug: &str) -> String {
    if !slug.is_empty() {
        let url = format!("https://store.epicgames.com/p/{slug}");
        if epic_store_product_slug(&url).as_deref() == Some(slug) {
            return url;
        }
    } else if crate::is_gamer_power_redirect(original) && original.ends_with("-giveaway") {
        // The /open/ endpoint itself failed. Let the user read the article
        // while keeping the untouched claim URL for the next resolution.
        return original.replacen("/open/", "/", 1);
    }
    original.to_owned()
}

// Resolve the opening URL for history, pending delivery and old activation IDs
// without writing a fictitious official Epic offer into the campaign table.
pub(super) fn enrich(
    db: &Connection,
    campaign: &str,
    record: &mut NotificationRecord,
) -> Result<(), StorageError> {
    let slug: Option<String> = db.query_row(
        "SELECT w.target_key FROM campaign_members m JOIN origin_waits w USING(tracking_key)
         JOIN epic_link_checks p USING(tracking_key)
         WHERE m.campaign_id=?1 AND p.notification_id IS NOT NULL ORDER BY w.target_key DESC LIMIT 1",
        [campaign], |row| row.get(0),
    ).optional()?;
    if let Some(slug) = slug {
        record.origin_source = Some(GiveawaySource::EpicGamesStore);
        record.origin_name = Some("Epic Games Store".into());
        record.url = opening_url(&record.url, &slug);
    }
    Ok(())
}

struct Listing {
    campaign: String,
    notification: Option<String>,
    item: GiveawayItem,
}

fn listings(
    tx: &Transaction<'_>,
    country: &str,
    slug: &str,
    source: Option<GiveawaySource>,
) -> Result<Vec<Listing>, StorageError> {
    let mut statement = tx.prepare(
        "SELECT m.campaign_id,p.notification_id,m.source,m.source_id,c.title,m.url,r.resolved_url
         FROM origin_waits w JOIN campaign_members m USING(tracking_key)
         JOIN epic_link_checks p USING(tracking_key)
         JOIN campaigns c ON c.id=m.campaign_id
         LEFT JOIN redirect_cache r ON r.original_url=m.url
         WHERE w.target_source='epicGamesStore' AND w.epic_country=?1 AND w.target_key=?2
           AND (?3 IS NULL OR m.source=?3) AND m.source IN ('giveeClub','gamerPower')
           AND m.store='epicGames' AND m.kind='giveaway' AND NOT m.is_dlc AND m.mobile_platforms='none'
           AND c.origin_source IS NOT 'epicGamesStore'
           AND c.anchor_history_id IS p.notification_id
           AND (c.expires_at_utc IS NULL OR julianday(c.expires_at_utc)>julianday('now'))
         ORDER BY p.notification_id IS NULL,w.rowid"
    )?;
    let mut rows = statement.query(params![
        country,
        slug,
        source.map(GiveawaySource::storage_name)
    ])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let url: String = row.get(5)?;
        let resolved: Option<String> = row.get(6)?;
        let actual = epic_store_product_slug(resolved.as_deref().unwrap_or(&url));
        if actual.as_deref().unwrap_or_default() != slug {
            continue;
        }
        let Some(source) = campaigns::parse_source(&row.get::<_, String>(2)?) else {
            continue;
        };
        result.push(Listing {
            campaign: row.get(0)?,
            notification: row.get(1)?,
            item: GiveawayItem {
                source,
                source_id: row.get(3)?,
                title: row.get(4)?,
                url,
                store: GameStore::EpicGames,
                kind: GiveawayKind::Giveaway,
                details: None,
                mobile_platforms: Default::default(),
                is_dlc: false,
            },
        });
    }
    Ok(result)
}

// Only known, identical product pages in the same store may share an anchor.
// Existing history aliases retain the earliest read/delivery state.
fn show(
    tx: &Transaction<'_>,
    country: &str,
    slug: &str,
    entries: &[Listing],
    new_items: &mut Vec<GiveawayItem>,
) -> Result<(), StorageError> {
    let Some(first) = entries.first() else {
        return Ok(());
    };
    let mut campaign = first.campaign.clone();
    for other in entries.iter().skip(1) {
        if other.campaign != campaign {
            campaign = campaigns::merge(tx, &campaign, &other.campaign)?;
        }
    }
    let id: Option<String> = tx.query_row(
        "SELECT anchor_history_id FROM campaigns WHERE id=?1",
        [&campaign],
        |r| r.get(0),
    )?;
    let id = if let Some(id) = id {
        id
    } else {
        let batch = tx.query_row(
            "SELECT COALESCE(MAX(discovery_batch),0)+1 FROM notification_history",
            [],
            |r| r.get(0),
        )?;
        let mut item = first.item.clone();
        item.url = opening_url(&item.url, slug);
        let id = enqueue_notification(tx, &item, &campaign, &now_utc()?, batch, 0, None)?;
        new_items.push(item);
        id
    };
    campaigns::epic::record_country(tx, &campaign, country)?;
    tx.execute(
        "UPDATE epic_link_checks SET notification_id=?1 WHERE tracking_key IN
         (SELECT tracking_key FROM campaign_members WHERE campaign_id=?2)",
        params![id, campaign],
    )?;
    Ok(())
}

// A publisher can reuse a wrapper. An edited post cannot redirect a second
// site's still valid card or cause a rejection to delete the other game.
pub(super) fn separate_retargeted(
    tx: &Transaction<'_>,
    original: &str,
    slug: &str,
) -> Result<(), StorageError> {
    let mut statement = tx.prepare(
        "SELECT m.tracking_key,m.campaign_id FROM campaign_members m
         JOIN origin_waits w USING(tracking_key) JOIN epic_link_checks p USING(tracking_key)
         WHERE m.url=?1 AND w.target_key<>?2 AND p.notification_id IS NOT NULL
           AND EXISTS(SELECT 1 FROM campaign_members other WHERE other.campaign_id=m.campaign_id AND other.url<>?1)"
    )?;
    let moves = statement
        .query_map(params![original, slug], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (tracking, previous) in moves {
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "UPDATE campaigns SET identity='local:'||id WHERE id=?1",
            [&previous],
        )?;
        tx.execute(
            "INSERT INTO campaigns(id,identity,title,url,kind,store)
             SELECT ?1,'local:'||?1,title,url,kind,store FROM campaign_members WHERE tracking_key=?2",
            params![id,tracking],
        )?;
        tx.execute(
            "UPDATE campaign_members SET campaign_id=?1 WHERE tracking_key=?2",
            params![id, tracking],
        )?;
        tx.execute("UPDATE epic_link_checks SET notification_id=NULL,last_attempt=NULL WHERE tracking_key=?1", [&tracking])?;
    }
    Ok(())
}

pub(super) fn resolved(tx: &Transaction<'_>, slug: &str) -> Result<(), StorageError> {
    let country: Option<String> = tx
        .query_row(
            "SELECT w.epic_country FROM origin_waits w JOIN epic_link_checks p USING(tracking_key)
         WHERE w.target_key=?1 AND p.notification_id IS NOT NULL LIMIT 1",
            [slug],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(country) = country {
        let mut entries = listings(tx, &country, slug, None)?;
        entries.retain(|entry| entry.notification.is_some());
        show(tx, &country, slug, &entries, &mut Vec::new())?;
        // A weekly offer may already have arrived while its redirect was down.
        campaigns::epic::reconcile_existing(tx, Some(&country))?;
        super::origin_waits::expire(tx)?;
    }
    Ok(())
}

fn reject(tx: &Transaction<'_>, country: &str, slug: &str) -> Result<(), StorageError> {
    for entry in listings(tx, country, slug, None)? {
        if let Some(id) = entry.notification {
            // Clear aliases too so a queued toast, old activation or pending
            // delivery cannot resurrect a rejected card. Keep tracked IDs.
            if tx.execute(
                "UPDATE campaigns SET anchor_history_id=NULL,epic_country=NULL
                 WHERE id=?1 AND anchor_history_id=?2 AND epic_country=?3 AND origin_source IS NOT 'epicGamesStore'",
                params![entry.campaign,id,country],
            )? > 0 {
                tx.execute(
                    "DELETE FROM notification_history WHERE id IN
                     (SELECT notification_id FROM notification_campaigns WHERE campaign_id=?1)",
                    [&entry.campaign],
                )?;
            }
        }
    }
    tx.execute(
        "DELETE FROM origin_waits WHERE target_source='epicGamesStore' AND epic_country=?1 AND target_key=?2",
        params![country,slug],
    )?;
    Ok(())
}

impl Database {
    /// Apply only attempted pages. Confirmed offers have already gone through
    /// the normal store ingestion and merged with their matching listings.
    pub fn settle_epic_products(
        &self,
        country: &str,
        results: &[(String, EpicProductStatus)],
    ) -> Result<Vec<GiveawayItem>, StorageError> {
        let mut new_items = Vec::new();
        let settings = self.settings()?;
        if results.is_empty()
            || !settings.allows_source(GiveawaySource::EpicGamesStore)
            || settings.epic_games_country.as_deref() != Some(country)
        {
            return Ok(new_items);
        }
        let tx = self.connection.unchecked_transaction()?;
        for (url, status) in results {
            let Some(slug) = epic_store_product_slug(url) else {
                continue;
            };
            match status {
                EpicProductStatus::Confirmed => continue,
                EpicProductStatus::Rejected => reject(&tx, country, &slug)?,
                EpicProductStatus::Unavailable => {
                    let entries = listings(&tx, country, &slug, None)?;
                    show(&tx, country, &slug, &entries, &mut new_items)?;
                    tx.execute(
                        "UPDATE epic_link_checks SET last_attempt=julianday('now') WHERE tracking_key IN
                         (SELECT tracking_key FROM origin_waits WHERE epic_country=?1 AND target_key=?2)",
                        params![country,slug],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(new_items)
    }

    /// A failed wrapper lookup is not a shared product identity. Give each
    /// eligible post its own opening link until we know the destination.
    pub fn publish_unresolved_epic_links(
        &self,
        country: &str,
        source: GiveawaySource,
    ) -> Result<Vec<GiveawayItem>, StorageError> {
        let mut new_items = Vec::new();
        let settings = self.settings()?;
        if !settings.allows_source(source)
            || !settings.allows_source(GiveawaySource::EpicGamesStore)
            || settings.epic_games_country.as_deref() != Some(country)
        {
            return Ok(new_items);
        }
        let tx = self.connection.unchecked_transaction()?;
        for entry in listings(&tx, country, "", Some(source))? {
            if entry.notification.is_none() {
                show(&tx, country, "", &[entry], &mut new_items)?;
            }
        }
        tx.commit()?;
        Ok(new_items)
    }
}
