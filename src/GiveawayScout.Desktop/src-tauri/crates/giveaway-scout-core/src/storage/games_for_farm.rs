use std::collections::HashMap;

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::{Database, StorageError};
use crate::{GameStore, known_destination, sources::games_for_farm_page_url};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS games_for_farm_pages (
    page_url TEXT PRIMARY KEY,
    campaign_identity TEXT NOT NULL UNIQUE,
    store TEXT CHECK (store IN ('steam','epicGames','gog')),
    last_attempt INTEGER NOT NULL
);";

impl Database {
    /// Only successful detail lookups are authoritative. A failed attempt
    /// affects retry order, but must never become a negative cache entry.
    pub fn games_for_farm_stores(&self) -> Result<HashMap<String, GameStore>, StorageError> {
        let mut statement = self
            .connection
            .prepare("SELECT page_url,store FROM games_for_farm_pages WHERE store IS NOT NULL")?;
        let rows = statement.query_map([], |row| {
            let store: String = row.get(1)?;
            Ok((row.get(0)?, GameStore::from_storage_name(&store)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn games_for_farm_retries(&self) -> Result<HashMap<String, i64>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT page_url,last_attempt FROM games_for_farm_pages WHERE store IS NULL",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Give never-checked history priority, then rotate past unreachable
    /// pages, including when every check runs in a fresh CLI process.
    pub fn games_for_farm_history_pages(&self) -> Result<Vec<String>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT c.url FROM campaigns c
             JOIN notification_history h ON h.id=c.anchor_history_id
             LEFT JOIN games_for_farm_pages p ON p.campaign_identity=c.identity
             WHERE c.origin_source='gamesForFarm' AND c.store='unknown' AND h.store='unknown'
               AND p.store IS NULL
               AND EXISTS (SELECT 1 FROM campaign_members m WHERE m.campaign_id=c.id
                   AND m.source='gamesForFarm' AND m.source_id NOT GLOB 'hidden18:*')
             ORDER BY p.last_attempt ASC, h.rowid DESC",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut pages = Vec::new();
        for row in rows {
            if let Some(page) = games_for_farm_page_url(&row?) {
                pages.push(page);
            }
        }
        Ok(pages)
    }

    /// Called only after the coordinator accepts a completed source check.
    /// Unknown denotes an attempted page without a unique store link.
    pub fn apply_games_for_farm_stores(
        &mut self,
        attempted: &HashMap<String, GameStore>,
    ) -> Result<(), StorageError> {
        if attempted.is_empty() {
            return Ok(());
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let batch: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(last_attempt),0)+1 FROM games_for_farm_pages",
            [],
            |row| row.get(0),
        )?;
        for (page, &store) in attempted {
            if games_for_farm_page_url(page).as_deref() != Some(page.as_str()) {
                continue;
            }
            let Some(identity) = known_destination(page) else {
                continue;
            };
            let confirmed = (store != GameStore::Unknown).then(|| store.storage_name());
            transaction.execute(
                "INSERT INTO games_for_farm_pages(page_url,campaign_identity,store,last_attempt)
                 VALUES(?1,?2,?3,?4)
                 ON CONFLICT(page_url) DO UPDATE SET
                    store=COALESCE(excluded.store,games_for_farm_pages.store),
                    last_attempt=excluded.last_attempt",
                params![page, identity.key, confirmed, batch],
            )?;
            let Some(confirmed) = confirmed else {
                continue;
            };
            // Only change the store. A historical correction must preserve the
            // original links, aliases, read timestamps and delivery attempts.
            let campaign = transaction
                .query_row(
                    "UPDATE campaigns SET store=?1
                     WHERE identity=?2 AND origin_source='gamesForFarm' RETURNING id",
                    params![confirmed, identity.key],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            let Some(campaign) = campaign else {
                continue;
            };
            transaction.execute(
                "UPDATE campaign_members SET store=?1
                 WHERE campaign_id=?2 AND source='gamesForFarm' AND source_id NOT GLOB 'hidden18:*'",
                params![confirmed, campaign],
            )?;
            transaction.execute(
                "UPDATE notification_history SET store=?1 WHERE id IN
                    (SELECT notification_id FROM notification_campaigns WHERE campaign_id=?2)",
                params![confirmed, campaign],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }
}
