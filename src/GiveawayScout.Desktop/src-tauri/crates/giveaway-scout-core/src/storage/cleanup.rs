//! Retention is per campaign, while presence and replay protection are per publication.
//! Only a successful comparable listing can start or confirm an absence.
mod markers;

use super::{AppSettings, Database, FeedCoverage, GiveawaySource, StorageError};
pub(super) use markers::{retired_mobile_only, skip_item, skip_package, skip_steam_news};
use rusqlite::{Transaction, TransactionBehavior, params};
use time::OffsetDateTime;

const DAY: i64 = 86_400;
const RETENTION: i64 = 90 * DAY;
const YEAR: i64 = 365 * DAY;
const INTERVAL: i64 = 7 * DAY;

#[derive(Debug, Default)]
pub struct CleanupReport {
    pub campaigns: usize,
    pub notifications: usize,
    pub markers_removed: usize,
    pub freed_bytes: u64,
}

pub(super) fn migrate(tx: &Transaction<'_>, at: &str) -> Result<(), StorageError> {
    // Older migrations may have rebuilt campaign_members even if a newer
    // migration number survives in a partially imported profile.
    for name in ["last_seen", "missing_since", "absent_at"] {
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('campaign_members') WHERE name=?1)",
            [name],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute_batch(&format!(
                "ALTER TABLE campaign_members ADD COLUMN {name} INTEGER"
            ))?;
        }
    }
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS cleanup_schedule (
            id INTEGER PRIMARY KEY CHECK(id=1),
            started_at INTEGER NOT NULL,
            due_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS retired_publications (
            key_hash BLOB PRIMARY KEY,
            event_hash BLOB,
            source TEXT NOT NULL,
            store TEXT NOT NULL,
            is_dlc INTEGER NOT NULL,
            last_seen INTEGER NOT NULL,
            missing_since INTEGER,
            absent_at INTEGER,
            ended_at INTEGER,
            package_id INTEGER,
            package_start INTEGER,
            steam_gap INTEGER NOT NULL DEFAULT 0
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS idx_retired_event ON retired_publications(event_hash)
            WHERE event_hash IS NOT NULL;
    ",
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO cleanup_schedule VALUES (1,unixepoch(?1),unixepoch(?1)+?2)",
        params![at, RETENTION],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations(version,applied_at_utc) VALUES (34,?1)",
        [at],
    )?;
    Ok(())
}

pub(super) fn observe<'a>(
    tx: &Transaction<'_>,
    keys: impl IntoIterator<Item = &'a str>,
    now: i64,
) -> Result<(), StorageError> {
    let mut statement = tx.prepare(
        "UPDATE campaign_members SET last_seen=?2,missing_since=NULL,absent_at=NULL
         WHERE tracking_key=?1",
    )?;
    for key in keys {
        statement.execute(params![key, now])?;
    }
    Ok(())
}

pub(super) fn finish_feed(
    tx: &Transaction<'_>,
    settings: &AppSettings,
    source: GiveawaySource,
    coverage: FeedCoverage,
    now: i64,
) -> Result<(), StorageError> {
    use GiveawaySource::*;
    // Keep Steam's existing distinction between an extension and a new
    // package period. This is not sufficient evidence to expire the marker.
    if source == SteamDb && coverage == FeedCoverage::Primary && settings.allows_source(source) {
        tx.execute(
            "UPDATE retired_publications SET steam_gap=1
            WHERE source='steamDb' AND is_dlc=0 AND steam_gap=0 AND ended_at<=?1 AND last_seen<?1",
            [now],
        )?;
    }
    // Both Steam feeds have rolling windows, Epic's weekly list excludes individual
    // products, and the Fanatical catalogue can contain just the best discounts.
    if !settings.allows_source(source)
        || matches!(source, SteamDb | SteamNews | EpicGamesStore | Fanatical)
        || matches!(
            coverage,
            FeedCoverage::Partial | FeedCoverage::PartialSupplement(_)
        )
    {
        return Ok(());
    }
    let dlc = matches!(coverage, FeedCoverage::Supplement(_));
    if dlc && (!settings.dlc_notifications_enabled || !matches!(source, FreeSteamKeys | GamerPower))
    {
        return Ok(());
    }
    for table in ["campaign_members", "retired_publications"] {
        let sql = format!(
            "UPDATE {table} SET missing_since=COALESCE(missing_since,?1),
               absent_at=CASE WHEN missing_since<=?1-?2 THEN ?1 END
             WHERE source=?3 AND is_dlc=?4 AND absent_at IS NULL
               AND (last_seen IS NULL OR last_seen<?1)
               AND (missing_since IS NULL OR missing_since<=?1-?2)
               AND (store!='steam' OR ?5) AND (store!='epicGames' OR ?6) AND (store!='gog' OR ?7)"
        );
        tx.prepare(&sql)?.execute(params![
            now,
            DAY,
            source.storage_name(),
            dlc,
            settings.steam_notifications_enabled,
            settings.epic_games_notifications_enabled,
            settings.gog_notifications_enabled,
        ])?;
    }
    Ok(())
}

impl Database {
    /// Products filtered out by region are still present on the source site.
    /// Refresh existing rows and replay keys without creating any offers.
    pub fn observe_filtered_publications(
        &mut self,
        items: &[crate::GiveawayItem],
    ) -> Result<(), StorageError> {
        if items.is_empty() {
            return Ok(());
        }
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let keys: Vec<_> = items
            .iter()
            .map(crate::GiveawayItem::tracking_key)
            .collect();
        observe(&tx, keys.iter().map(String::as_str), now)?;
        markers::observe_filtered(&tx, &keys, now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn cleanup_due(&mut self) -> Result<Option<CleanupReport>, StorageError> {
        self.cleanup_at(OffsetDateTime::now_utc().unix_timestamp())
    }

    fn cleanup_at(&mut self, now: i64) -> Result<Option<CleanupReport>, StorageError> {
        const DUE: &str = "SELECT EXISTS(SELECT 1 FROM cleanup_schedule,settings
                WHERE auto_cleanup_enabled=1 AND due_at<=?1)";
        if !self
            .connection
            .query_row(DUE, [now], |r| r.get::<_, bool>(0))?
        {
            return Ok(None);
        }
        let before = self.data_size_bytes()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.query_row(DUE, [now], |r| r.get::<_, bool>(0))? {
            return Ok(None);
        }
        let mut report = CleanupReport::default();
        let candidates = candidates(&tx, now)?;
        for id in &candidates {
            markers::retire(&tx, id, now)?;
            report.notifications += remove_campaign(&tx, id)?;
            report.campaigns += 1;
        }
        report.markers_removed = tx.execute(
            "DELETE FROM retired_publications WHERE absent_at<=?1",
            [now - YEAR],
        )?;
        tx.execute(
            "UPDATE cleanup_schedule SET due_at=?1 WHERE id=1",
            [now + INTERVAL],
        )?;
        tx.commit()?;

        // Compact only after substantial churn. SQLite can reuse small gaps on
        // its own. A busy reader must never roll back a successful cleanup.
        if report.campaigns + report.markers_removed != 0 {
            if let Err(error) = self.reclaim_space() {
                log::warn!("Could not compact Scout storage after cleanup: {error}");
            }
            report.freed_bytes = before.saturating_sub(self.data_size_bytes().unwrap_or(before));
        }
        Ok(Some(report))
    }

    fn reclaim_space(&self) -> Result<(), StorageError> {
        let compact: bool = self.connection.query_row(
            "SELECT freelist_count>=64 AND freelist_count*5>=page_count
             FROM pragma_freelist_count,pragma_page_count",
            [],
            |r| r.get(0),
        )?;
        if compact {
            self.connection.execute_batch("VACUUM")?;
        }
        self.connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
        Ok(())
    }
}

fn candidates(tx: &Transaction<'_>, now: i64) -> Result<Vec<String>, StorageError> {
    // All publications of an undated campaign have to qualify, including
    // articles on a second site. Legacy entries get a fresh observation window.
    let mut statement = tx.prepare(
        "SELECT c.id FROM campaigns c CROSS JOIN cleanup_schedule s
         WHERE (unixepoch(c.expires_at_utc)<=?1 OR (c.expires_at_utc IS NULL
             AND (s.started_at<=?2 OR EXISTS (SELECT 1 FROM campaign_members WHERE campaign_id=c.id))
             AND NOT EXISTS (
                 SELECT 1 FROM campaign_members m WHERE m.campaign_id=c.id
                 AND CASE WHEN m.absent_at IS NOT NULL AND m.missing_since IS NOT NULL
                          THEN m.missing_since>?1
                          ELSE COALESCE(m.last_seen,s.started_at)>?2 END)))
         AND NOT EXISTS (
             SELECT 1 FROM notification_campaigns n
             JOIN notification_history h ON h.id=n.notification_id
             WHERE n.campaign_id=c.id AND (
               h.read_at_utc IS NULL OR h.delivery_state NOT IN ('delivered','suppressed')
               OR EXISTS(SELECT 1 FROM fanatical_waits WHERE notification_id=h.id)
               OR EXISTS(SELECT 1 FROM gog_waits WHERE notification_id=h.id)))
         AND NOT EXISTS (
             SELECT 1 FROM campaign_members m WHERE m.campaign_id=c.id AND (
               EXISTS(SELECT 1 FROM origin_waits WHERE tracking_key=m.tracking_key AND target_source!='epicGamesStore')
               OR EXISTS(SELECT 1 FROM legacy_gamer_power_devices WHERE tracking_key=m.tracking_key)
               OR EXISTS(SELECT 1 FROM steam_package_retries WHERE tracking_key=m.tracking_key AND deadline>?3)
               OR EXISTS(SELECT 1 FROM fanatical_waits WHERE partner=m.tracking_key)
               OR EXISTS(SELECT 1 FROM gog_waits WHERE partner=m.tracking_key)
               OR EXISTS(SELECT 1 FROM redirect_cache WHERE original_url=m.url AND m.store!='epicGames'
                         AND resolved_url IS NULL AND retry_after_utc IS NOT NULL)))"
    )?;
    Ok(statement
        .query_map(params![now - RETENTION, now - YEAR, now], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?)
}

fn remove_campaign(tx: &Transaction<'_>, id: &str) -> Result<usize, StorageError> {
    // A formerly merged notification may have kept a tracking key that
    // belongs to a different period today. Use the membership links instead.
    let removed = tx.execute(
        "DELETE FROM notification_history WHERE id IN
         (SELECT notification_id FROM notification_campaigns WHERE campaign_id=?1)",
        [id],
    )?;
    for table in ["steam_package_retries", "tracked_giveaways"] {
        tx.prepare(&format!(
            "DELETE FROM {table} WHERE tracking_key IN
            (SELECT tracking_key FROM campaign_members WHERE campaign_id=?1)"
        ))?
        .execute([id])?;
    }
    for (table, column) in [
        ("redirect_cache", "original_url"),
        ("gog_links", "original_url"),
        ("games_for_farm_pages", "page_url"),
    ] {
        tx.prepare(&format!("DELETE FROM {table} WHERE {column} IN
            (SELECT url FROM campaign_members WHERE campaign_id=?1 UNION SELECT url FROM campaigns WHERE id=?1)
            AND NOT EXISTS(SELECT 1 FROM campaign_members m WHERE m.url={table}.{column} AND m.campaign_id!=?1)
            AND NOT EXISTS(SELECT 1 FROM campaigns c WHERE c.url={table}.{column} AND c.id!=?1)"))?.execute([id])?;
    }
    tx.execute("DELETE FROM campaign_members WHERE campaign_id=?1", [id])?;
    tx.execute("DELETE FROM campaigns WHERE id=?1", [id])?;
    Ok(removed)
}

#[cfg(test)]
mod tests;
