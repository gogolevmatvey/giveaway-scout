//! Durable progress and independently verified Steam price transitions.
//! Each free period has one stable membership, even when the author publishes
//! multiple announcements, changes the date or cancels the transition.
use super::{
    AppSettings, Database, GameStore, GiveawayItem, GiveawaySource, StorageError, campaigns,
    capture_initial_modes, cleanup, enqueue_notification, mark_baseline, source_baseline_key,
};
use crate::{GiveawayKind, SteamNewsDetails, SteamNewsStatus, SteamNewsUpdate};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const SOURCE: GiveawaySource = GiveawaySource::SteamNews;
const WEEK: i64 = 7 * 86_400;
type MonitorState = (i64, Option<String>, Vec<SteamNewsUpdate>);

pub(super) fn migrate(
    tx: &Transaction<'_>,
    at: &str,
    add_column: bool,
) -> Result<(), StorageError> {
    if add_column {
        tx.execute_batch(
            "ALTER TABLE settings ADD COLUMN steam_news_enabled INTEGER NOT NULL
             DEFAULT 0 CHECK (steam_news_enabled IN (0,1))",
        )?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS steam_news_monitor (
            id INTEGER PRIMARY KEY CHECK(id=1),
            activated INTEGER NOT NULL,
            progress TEXT
         );
         CREATE TABLE IF NOT EXISTS steam_news_offers (
            campaign_id TEXT PRIMARY KEY REFERENCES campaigns(id) ON DELETE CASCADE,
            app_id INTEGER NOT NULL,
            gid TEXT NOT NULL,
            published INTEGER NOT NULL,
            country TEXT NOT NULL,
            verified_at INTEGER NOT NULL,
            details TEXT NOT NULL,
            status TEXT GENERATED ALWAYS AS (json_extract(details,'$.status')) VIRTUAL
         );
         CREATE UNIQUE INDEX IF NOT EXISTS idx_steam_news_open ON steam_news_offers(app_id)
             WHERE status!='paid';
         CREATE INDEX IF NOT EXISTS idx_steam_news_paid ON steam_news_offers(app_id,verified_at)
             WHERE status='paid';",
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations(version,applied_at_utc) VALUES (35,?1)",
        [at],
    )?;
    start_if_enabled(tx)
}

fn start_if_enabled(tx: &Transaction<'_>) -> Result<(), StorageError> {
    tx.execute(
        "INSERT OR IGNORE INTO steam_news_monitor(id,activated)
         SELECT 1,unixepoch() FROM settings WHERE id=1 AND steam_news_enabled
           AND steam_notifications_enabled AND steam_country IS NOT NULL",
        [],
    )?;
    Ok(())
}

pub(super) fn reset_monitor(tx: &Transaction<'_>) -> Result<(), StorageError> {
    tx.execute("DELETE FROM steam_news_monitor", [])?;
    tx.execute(
        "DELETE FROM app_metadata WHERE key=?1",
        [source_baseline_key(SOURCE)],
    )?;
    start_if_enabled(tx)
}

pub(super) fn settings_changed(
    tx: &Transaction<'_>,
    old: &AppSettings,
    new: &AppSettings,
) -> Result<(), StorageError> {
    if old.allows_source(SOURCE) != new.allows_source(SOURCE)
        || old.steam_country != new.steam_country
    {
        // Preserve visible history. In-flight deliveries must not reappear
        // after enabling a different country or resuming a paused source.
        tx.execute(
            "UPDATE notification_history SET delivery_state='suppressed'
             WHERE source='steamNews' AND delivery_state NOT IN ('delivered','suppressed')",
            [],
        )?;
        reset_monitor(tx)?;
    }
    Ok(())
}

pub(super) fn details(
    conn: &Connection,
    id: &str,
) -> Result<Option<SteamNewsDetails>, StorageError> {
    conn.query_row(
        "SELECT details FROM steam_news_offers WHERE campaign_id=?1",
        [id],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|json| serde_json::from_str(&json).map_err(StorageError::from))
    .transpose()
}

fn save_progress(
    conn: &Connection,
    country: &str,
    activated: i64,
    progress: &str,
) -> Result<bool, StorageError> {
    Ok(conn.execute(
        "UPDATE steam_news_monitor SET progress=?1 WHERE id=1 AND activated=?2
           AND EXISTS(SELECT 1 FROM settings WHERE id=1 AND steam_country=?3
              AND steam_news_enabled AND steam_notifications_enabled)",
        params![progress, activated, country],
    )? != 0)
}

impl Database {
    /// The cursor and unresolved candidates are owned by the scanner. Open
    /// campaigns remain available for verification even after leaving the feed.
    pub fn steam_news_state(&self) -> Result<MonitorState, StorageError> {
        let monitor = self
            .connection
            .query_row(
                "SELECT activated,progress FROM steam_news_monitor WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((activated, progress)) = monitor else {
            return Ok((0, None, Vec::new()));
        };
        let mut stmt = self.connection.prepare(
            "SELECT n.app_id,n.gid,n.published,c.title,n.details FROM steam_news_offers n
             JOIN campaigns c ON c.id=n.campaign_id
             WHERE n.status NOT IN ('paid','cancelled') ORDER BY n.app_id",
        )?;
        let mut rows = stmt.query([])?;
        let mut open = Vec::new();
        while let Some(row) = rows.next()? {
            open.push(SteamNewsUpdate {
                app_id: row.get(0)?,
                gid: row.get(1)?,
                published: row.get(2)?,
                title: row.get(3)?,
                details: serde_json::from_str(&row.get::<_, String>(4)?)?,
            });
        }
        Ok((activated, progress, open))
    }

    /// Save a failed scan's retry state without recording a successful check.
    pub fn steam_news_checkpoint(
        &self,
        country: &str,
        activated: i64,
        progress: &str,
    ) -> Result<(), StorageError> {
        save_progress(&self.connection, country, activated, progress)?;
        Ok(())
    }

    /// The entire page batch commits together. If the region changed or the
    /// user paused the source while the request was in flight, discard it.
    pub fn apply_steam_news(
        &mut self,
        country: &str,
        activated: i64,
        progress: &str,
        updates: &[SteamNewsUpdate],
        now: &str,
    ) -> Result<Vec<GiveawayItem>, StorageError> {
        let now_unix = OffsetDateTime::parse(now, &Rfc3339)
            .map_err(|_| StorageError::InvalidDiscoveryBatch)?
            .unix_timestamp();
        let settings = self.settings()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !save_progress(&tx, country, activated, progress)? {
            return Ok(Vec::new());
        }
        capture_initial_modes(&tx, &settings)?;
        let batch: i64 = tx.query_row(
            "SELECT COALESCE(MAX(discovery_batch),0)+1 FROM notification_history",
            [],
            |row| row.get(0),
        )?;
        let mut fresh = Vec::new();
        let since = activated.max(now_unix - WEEK);
        // A reminder, cancellation and store recheck may arrive together.
        // Prefer authoritative price evidence, then the newest post.
        let mut ordered: Vec<_> = updates.iter().collect();
        ordered.sort_by_key(|u| {
            std::cmp::Reverse((
                u.details.status == SteamNewsStatus::Paid,
                u.published,
                u.details.status == SteamNewsStatus::Cancelled,
                u.gid.parse::<u64>().unwrap_or_default(),
            ))
        });
        let mut seen = std::collections::HashSet::new();
        for update in ordered.into_iter().filter(|u| seen.insert(u.app_id)) {
            if let Some((item, campaign)) = store(&tx, update, country, since, now, now_unix)? {
                enqueue_notification(&tx, &item, &campaign, now, batch, fresh.len(), None)?;
                fresh.push(item);
            }
        }
        mark_baseline(&tx, [SOURCE])?;
        tx.commit()?;
        Ok(fresh)
    }
}

fn valid_link(update: &SteamNewsUpdate) -> bool {
    let url = &update.details.announcement_url;
    let positive_id =
        |s: &str| s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u64>().is_ok_and(|id| id > 0);
    positive_id(&update.gid)
        && (url
            == &format!(
                "https://store.steampowered.com/news/externalpost/steam_community_announcements/{}",
                update.gid
            )
            || url
                .strip_prefix(&format!(
                    "https://steamcommunity.com/ogg/{}/announcements/detail/",
                    update.app_id
                ))
                .is_some_and(positive_id))
}

fn store(
    tx: &Transaction<'_>,
    update: &SteamNewsUpdate,
    country: &str,
    since: i64,
    now: &str,
    now_unix: i64,
) -> Result<Option<(GiveawayItem, String)>, StorageError> {
    use SteamNewsStatus::*;
    if update.app_id == 0 || update.title.trim().is_empty() || !valid_link(update) {
        return Err(StorageError::InvalidDiscoveryBatch);
    }
    let status = update.details.status;
    let active = tx
        .query_row(
            "SELECT m.source_id,n.published,n.status,n.gid
         FROM steam_news_offers n JOIN campaign_members m ON m.campaign_id=n.campaign_id
         WHERE n.app_id=?1 AND n.status!='paid'",
            [update.app_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    let source_id = if let Some((id, published, previous, gid)) = active {
        // Old pages of a catch-up scan must never undo a cancellation or a
        // later date correction. Same-GID edits still update the existing card.
        if status != Paid
            && (update.published < published
                || (update.published == published
                    && (previous == "cancelled"
                        || update.gid.parse::<u64>().ok() < gid.parse::<u64>().ok())))
        {
            return Ok(None);
        }
        id
    } else {
        if !matches!(status, Planned | Overdue)
            || update.published < since
            || cleanup::skip_steam_news(tx, update.app_id, update.published, now_unix)?
            || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM steam_news_offers
                    WHERE app_id=?1 AND status='paid' AND verified_at>=?2)",
                params![update.app_id, update.published],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(None);
        }
        format!("{}:{}", update.app_id, update.gid)
    };
    let item = GiveawayItem {
        source: SOURCE,
        source_id,
        kind: GiveawayKind::GoingPaid,
        store: GameStore::Steam,
        title: update.title.clone(),
        url: format!("https://store.steampowered.com/app/{}/", update.app_id),
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    };
    let tracking = item.tracking_key();
    if cleanup::skip_item(tx, &item, now_unix)? {
        return Ok(None);
    }
    let (campaign, created) = campaigns::upsert_member(tx, &item)?;
    tx.execute(
        "INSERT INTO tracked_giveaways(tracking_key,source,source_id,title,first_seen_utc)
         VALUES(?1,'steamNews',?2,?3,?4)
         ON CONFLICT(tracking_key) DO UPDATE SET title=excluded.title",
        params![tracking, item.source_id, item.title, now],
    )?;
    tx.execute(
        "INSERT INTO steam_news_offers(campaign_id,app_id,gid,published,country,verified_at,details)
         VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(campaign_id) DO UPDATE SET gid=excluded.gid,published=excluded.published,
             country=excluded.country,verified_at=excluded.verified_at,details=excluded.details",
        params![campaign,update.app_id,update.gid,update.published,country,now_unix,
            serde_json::to_string(&update.details)?],
    )?;
    // Only observed completion is an expiry for retention purposes. The
    // calendar date from an announcement is never a store deadline.
    tx.execute(
        "UPDATE campaigns SET origin_source='steamNews',origin_name='Steam News',
            expires_at_utc=?2 WHERE id=?1",
        params![campaign, matches!(status, Paid | Cancelled).then_some(now)],
    )?;
    cleanup::observe(tx, [tracking.as_str()], now_unix)?;
    if !matches!(status, Planned | Overdue) {
        tx.execute(
            "UPDATE notification_history SET delivery_state='suppressed'
             WHERE tracking_key=?1 AND delivery_state NOT IN ('delivered','suppressed')",
            [tracking],
        )?;
    }
    Ok(created.then_some((item, campaign)))
}
