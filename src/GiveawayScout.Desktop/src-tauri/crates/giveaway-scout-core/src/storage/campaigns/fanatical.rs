//! Only a verified store deadline identifies a specific Fanatical offer.
//! The separate pair fallback never assigns a deadline to a product.
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{archive_member, merge, synchronize};
use crate::storage::now_utc;
use crate::{
    Database, GiveawayItem, StorageError, fanatical_game_slug, is_free_steam_keys_redirect,
    is_gamer_power_redirect,
};

pub(in crate::storage) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fanatical_pages (
    slug TEXT PRIMARY KEY, checked_at_utc TEXT NOT NULL, expires_at_utc TEXT, sold_out INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS fanatical_waits (
    notification_id TEXT PRIMARY KEY REFERENCES notification_history(id) ON DELETE CASCADE,
    partner TEXT NOT NULL, due_utc TEXT NOT NULL
);";

pub(in crate::storage) enum Decision {
    Ordinary,
    Merged,
    Ended,
    Wait(String),
}

pub struct FanaticalRetry {
    pub id: String,
    pub urls: Vec<String>,
}

fn slug_for(db: &Connection, url: &str) -> Result<Option<String>, StorageError> {
    let resolved: Option<String> = db
        .query_row(
            "SELECT resolved_url FROM redirect_cache WHERE original_url=?1",
            [url],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(fanatical_game_slug(resolved.as_deref().unwrap_or(url)))
}

fn canonical(slug: &str) -> String {
    format!("https://www.fanatical.com/en/game/{slug}")
}

pub(in crate::storage) fn identity(item: &GiveawayItem) -> Option<crate::CampaignIdentity> {
    if item.source != crate::GiveawaySource::Fanatical
        || item.kind != crate::GiveawayKind::Giveaway
        || item.store != crate::GameStore::Steam
    {
        return None;
    }
    let slug = fanatical_game_slug(&item.url)?;
    let end = item.details.as_deref()?;
    let expiry = OffsetDateTime::parse(end, &Rfc3339).ok()?;
    if expiry <= OffsetDateTime::now_utc()
        || expiry
            .to_offset(time::UtcOffset::UTC)
            .format(&Rfc3339)
            .ok()?
            != end
        || item.source_id != format!("{slug}:{end}")
        || item.title.trim().is_empty()
    {
        return None;
    }
    Some(crate::CampaignIdentity {
        key: format!("fanatical:{slug}:{end}"),
        url: canonical(&slug),
        origin_source: Some(crate::GiveawaySource::Fanatical),
        origin_name: Some("Fanatical".into()),
    })
}

pub(super) fn wrapper_identity(
    db: &Connection,
    wrapper: &str,
) -> Result<Option<crate::CampaignIdentity>, StorageError> {
    let mut stmt = db.prepare(
        "SELECT m.url,c.identity,c.url FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         WHERE m.source='gamerPower' AND m.source_id NOT LIKE 'archived:%'
           AND c.identity LIKE 'fanatical:%' AND julianday(c.expires_at_utc)>julianday('now')",
    )?;
    let mut rows = stmt.query([])?;
    let mut found = None;
    while let Some(row) = rows.next()? {
        if crate::known_destination(&row.get::<_, String>(0)?)
            .is_some_and(|value| value.key == wrapper)
        {
            if found.is_some() {
                return Ok(None);
            }
            found = Some(crate::CampaignIdentity {
                key: row.get(1)?,
                url: row.get(2)?,
                origin_source: None,
                origin_name: Some("Fanatical".into()),
            });
        }
    }
    Ok(found)
}

// Keep an old offer's UUID, source aliases and read status on the old period
// if an aggregator reuses its API ID during a subsequent promotion.
pub(in crate::storage) fn roll_over(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
    now: &str,
) -> Result<(), StorageError> {
    let Some(slug) = slug_for(tx, &item.url)? else {
        return Ok(());
    };
    let tracking = item.tracking_key();
    let previous: Option<String> = tx
        .query_row(
            "SELECT c.id FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         JOIN fanatical_pages p ON p.slug=?2
         WHERE m.tracking_key=?1 AND c.origin_name='Fanatical' AND c.url=?3
          AND julianday(c.expires_at_utc)<=julianday(?4)
          AND julianday(p.expires_at_utc)>julianday(?4)
          AND julianday(p.checked_at_utc)>=julianday(c.expires_at_utc)",
            params![tracking, slug, canonical(&slug), now],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = previous {
        let (key, source_id) = archive_member(tx, item, &id)?;
        // An offer first seen after sell-out never got a store deadline.
        // Release the provider's fallback identity before reusing its ID.
        tx.execute(
            "UPDATE campaigns SET identity='archived:' || id || ':' || identity
             WHERE id=?1 AND (identity LIKE 'local:%' OR identity LIKE 'gamerPower:%')",
            [&id],
        )?;
        tx.execute(
            "UPDATE tracked_giveaways SET tracking_key=?1,source_id=?2 WHERE tracking_key=?3",
            params![key, source_id, tracking],
        )?;
    }
    Ok(())
}

pub(in crate::storage) fn defer(
    tx: &Transaction<'_>,
    id: &str,
    partner: &str,
    now: &str,
) -> Result<(), StorageError> {
    tx.execute(
        "INSERT INTO fanatical_waits(notification_id,partner,due_utc)
        VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ',?3,'+15 minutes'))",
        params![id, partner, now],
    )?;
    Ok(())
}

fn unresolved(url: &str, resolved: Option<&str>) -> bool {
    resolved.is_none() && (is_free_steam_keys_redirect(url) || is_gamer_power_redirect(url))
}

pub(in crate::storage) fn reconcile(
    tx: &Transaction<'_>,
    tracking: &str,
    now: &str,
) -> Result<Decision, StorageError> {
    // Don't stamp an unrelated, inactive historical listing with today's deadline.
    let listing = tx
        .query_row(
            "SELECT m.campaign_id,m.source,m.url,c.title,r.resolved_url,c.identity,c.expires_at_utc
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         LEFT JOIN steam_campaign_observations o ON o.tracking_key=m.tracking_key
         LEFT JOIN redirect_cache r ON r.original_url=m.url
         WHERE m.tracking_key=?1 AND m.store='steam' AND m.kind='giveaway'
          AND m.mobile_platforms='none' AND NOT m.is_dlc
          AND m.source IN ('freeSteamKeys','gamerPower') AND c.origin_source IS NOT 'steamDb'
          AND (julianday(o.observed_at_utc)>=julianday(?2,'-20 minutes') OR EXISTS(
           SELECT 1 FROM origin_waits w WHERE w.tracking_key=m.tracking_key AND w.target_source='fanatical'
          ) OR EXISTS(
           SELECT 1 FROM fanatical_waits w JOIN notification_history h ON h.id=w.notification_id
           WHERE w.partner=m.tracking_key OR h.tracking_key=m.tracking_key))",
            params![tracking, now],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()?;
    let Some((id, source, url, title, resolved, identity, expires)) = listing else {
        return Ok(Decision::Ordinary);
    };
    let slug = fanatical_game_slug(resolved.as_deref().unwrap_or(&url));
    if let Some(slug) = &slug {
        let target = canonical(slug);
        let page = tx
            .query_row(
                "SELECT expires_at_utc,sold_out FROM fanatical_pages WHERE slug=?1
             AND julianday(checked_at_utc)>=julianday(?2,'-15 minutes')",
                params![slug, now],
                |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, bool>(1)?)),
            )
            .optional()?;
        if let Some((_, true)) = page {
            tx.execute(
                "UPDATE campaigns SET origin_name='Fanatical',origin_source=NULL,url=?1,
                expires_at_utc=COALESCE(expires_at_utc,strftime('%Y-%m-%dT%H:%M:%fZ','now')) WHERE id=?2",
                params![target, id],
            )?;
            synchronize(tx, &id)?;
            return Ok(Decision::Ended);
        }
        if let Some((Some(end), false)) = page {
            let key = format!("fanatical:{slug}:{end}");
            let current = OffsetDateTime::now_utc();
            if !OffsetDateTime::parse(&end, &Rfc3339).is_ok_and(|at| at > current)
                || expires
                    .as_deref()
                    .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
                    .is_some_and(|at| at <= current)
            {
                return Ok(Decision::Ended);
            }
            if identity.starts_with("fanatical:") && expires.as_ref() != Some(&end) {
                // A late lookup is not evidence that an old listing ran again.
                return Ok(Decision::Ordinary);
            }
            let other: Option<String> = tx
                .query_row(
                    "SELECT id FROM campaigns WHERE identity=?1 AND id<>?2",
                    params![key, id],
                    |row| row.get(0),
                )
                .optional()?;
            let merged = other.is_some();
            let campaign = if let Some(other) = other {
                merge(tx, &other, &id)?
            } else {
                id.clone()
            };
            tx.execute(
                "UPDATE campaigns SET identity=?1,origin_source=CASE WHEN EXISTS(
                    SELECT 1 FROM campaign_members WHERE campaign_id=?4 AND source='fanatical'
                ) THEN 'fanatical' END,origin_name='Fanatical',
                url=?2,expires_at_utc=?3 WHERE id=?4",
                params![key, target, end, campaign],
            )?;
            synchronize(tx, &campaign)?;
            if merged {
                tx.execute(
                    "DELETE FROM fanatical_waits WHERE notification_id IN
                    (SELECT notification_id FROM notification_campaigns WHERE campaign_id=?1)",
                    [&campaign],
                )?;
                return Ok(Decision::Merged);
            }
        } else {
            tx.execute("UPDATE campaigns SET origin_name='Fanatical',origin_source=NULL,url=?1 WHERE id=?2 AND origin_source IS NOT 'fanatical'",
            params![target,id])?;
            synchronize(tx, &id)?;
        }
    } else if !unresolved(&url, resolved.as_deref()) {
        return Ok(Decision::Ordinary);
    }

    // Only the second possible notification is held. An unrelated external
    // site or different Fanatical product must never be delayed by title alone.
    if tx.query_row(
        "SELECT anchor_history_id IS NOT NULL FROM campaigns WHERE id=?1",
        [&id],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(Decision::Ordinary);
    }
    let mut statement = tx.prepare(
        "SELECT m.tracking_key,m.url,r.resolved_url,c.title,c.expires_at_utc FROM campaign_members m
         JOIN campaigns c ON c.id=m.campaign_id
         LEFT JOIN steam_campaign_observations o ON o.tracking_key=m.tracking_key
         LEFT JOIN tracked_giveaways t ON t.tracking_key=m.tracking_key
         LEFT JOIN redirect_cache r ON r.original_url=m.url
         WHERE m.source IN ('freeSteamKeys','gamerPower','fanatical') AND m.source<>?1 AND m.store='steam'
           AND m.mobile_platforms='none' AND NOT m.is_dlc
           AND m.kind='giveaway' AND c.id<>?2
           AND (c.anchor_history_id IS NOT NULL OR (?5 AND EXISTS(
               SELECT 1 FROM origin_waits w WHERE w.tracking_key=m.tracking_key
               AND w.target_source='fanatical')))
           AND (c.expires_at_utc IS NULL OR julianday(c.expires_at_utc)>julianday(?3))
           AND (julianday(o.observed_at_utc)>=julianday(?3,'-1 hour') OR c.identity LIKE 'fanatical:%'
                OR julianday(t.first_seen_utc)>=julianday(?3,'-1 hour'))
         ORDER BY c.title=?4 COLLATE NOCASE DESC, julianday(t.first_seen_utc) DESC")?;
    let mut rows = statement.query(params![source, id, now, title, slug.is_none()])?;
    while let Some(row) = rows.next()? {
        let other_url: String = row.get(1)?;
        let other_resolved: Option<String> = row.get(2)?;
        let other_slug = fanatical_game_slug(other_resolved.as_deref().unwrap_or(&other_url));
        let matches = match (&slug, &other_slug) {
            (Some(a), Some(b)) => {
                a == b && (expires.is_none() || row.get::<_, Option<String>>(4)?.is_none())
            }
            (None, Some(_)) => title.eq_ignore_ascii_case(&row.get::<_, String>(3)?),
            (Some(_), None) => {
                unresolved(&other_url, other_resolved.as_deref())
                    && title.eq_ignore_ascii_case(&row.get::<_, String>(3)?)
            }
            _ => false,
        };
        if matches {
            return Ok(Decision::Wait(row.get(0)?));
        }
    }
    Ok(Decision::Ordinary)
}

impl Database {
    pub fn fanatical_slug(&self, url: &str) -> Result<Option<String>, StorageError> {
        slug_for(&self.connection, url)
    }

    pub fn fanatical_lookup_due(&self, slug: &str) -> Result<bool, StorageError> {
        Ok(self.connection.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM fanatical_pages
            WHERE slug=?1 AND julianday(checked_at_utc)>julianday('now','-15 minutes')
            AND (expires_at_utc IS NULL OR julianday(expires_at_utc)>julianday('now')))",
            [slug],
            |r| r.get(0),
        )?)
    }

    /// The caller has completed the web request before taking the DB lock.
    pub fn record_fanatical_page(
        &mut self,
        slug: &str,
        result: Option<&str>,
    ) -> Result<(), StorageError> {
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        store_page(&tx, slug, result)?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn store_page(
    tx: &Transaction<'_>,
    slug: &str,
    result: Option<&str>,
) -> Result<(), StorageError> {
    if fanatical_game_slug(&canonical(slug)).as_deref() != Some(slug) {
        return Ok(());
    }
    let at = OffsetDateTime::now_utc();
    let now = at.format(&Rfc3339)?;
    let expiry = result
        .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
        .filter(|end| *end > at)
        .map(|end| end.to_offset(time::UtcOffset::UTC).format(&Rfc3339))
        .transpose()?;
    let sold_out = result == Some("sold_out");
    tx.execute(
        "INSERT OR REPLACE INTO fanatical_pages(slug,checked_at_utc,expires_at_utc,sold_out)
            VALUES(?1,?2,?3,?4)",
        params![slug, now, expiry, sold_out],
    )?;
    if sold_out {
        tx.execute(
            "DELETE FROM origin_waits WHERE target_source='fanatical' AND target_key=?1",
            [slug],
        )?;
        // Use the delivery query's clock for an immediate stop. SQLite can
        // round a Rust timestamp up past its own millisecond value of 'now'.
        tx.execute(
            "UPDATE campaigns SET expires_at_utc=strftime('%Y-%m-%dT%H:%M:%fZ','now')
              WHERE url=?1 AND origin_name='Fanatical'
              AND (expires_at_utc IS NULL OR julianday(expires_at_utc)>julianday('now'))",
            [canonical(slug)],
        )?;
    } else if expiry.is_some() {
        let members = {
            let mut stmt=tx.prepare("SELECT m.tracking_key,COALESCE(r.resolved_url,m.url) FROM campaign_members m
                    LEFT JOIN redirect_cache r ON r.original_url=m.url
                    WHERE m.source IN ('freeSteamKeys','gamerPower') AND m.kind='giveaway' AND m.store='steam'
                    AND m.mobile_platforms='none' AND NOT m.is_dlc
                    AND COALESCE(r.resolved_url,m.url) LIKE 'https://%fanatical.com/%'")?;
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for (key, url) in members {
            if fanatical_game_slug(&url).as_deref() == Some(slug) {
                reconcile(tx, &key, &now)?;
            }
        }
    }
    Ok(())
}

impl Database {
    pub fn next_fanatical_retry(&self) -> Result<Option<OffsetDateTime>, StorageError> {
        let due: Option<String> =
            self.connection
                .query_row("SELECT MIN(due_utc) FROM fanatical_waits", [], |row| {
                    row.get(0)
                })?;
        Ok(due.and_then(|s| OffsetDateTime::parse(&s, &Rfc3339).ok()))
    }

    pub fn due_fanatical_retries(&self) -> Result<Vec<FanaticalRetry>, StorageError> {
        let mut stmt = self.connection.prepare(
            "SELECT w.notification_id, a.url, b.url
            FROM fanatical_waits w JOIN notification_history h ON h.id=w.notification_id
            LEFT JOIN campaign_members a ON a.tracking_key=h.tracking_key
            LEFT JOIN campaign_members b ON b.tracking_key=w.partner
            WHERE julianday(w.due_utc)<=julianday('now') ORDER BY w.due_utc LIMIT 8",
        )?;
        Ok(stmt
            .query_map([], |row| {
                Ok(FanaticalRetry {
                    id: row.get(0)?,
                    urls: [row.get::<_, Option<String>>(1)?, row.get(2)?]
                        .into_iter()
                        .flatten()
                        .collect(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }

    /// Runs once after an actual retry. Already merged/cleared entries are a no-op.
    pub fn finish_fanatical_retry(
        &mut self,
        id: &str,
    ) -> Result<Option<crate::GiveawaySource>, StorageError> {
        let settings = self.settings()?;
        let mut checks = Vec::new();
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let pair = tx
            .query_row(
                "SELECT w.partner,h.tracking_key FROM fanatical_waits w
            JOIN notification_history h ON h.id=w.notification_id WHERE w.notification_id=?1
            AND julianday(w.due_utc)<=julianday('now')",
                [id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        if let Some((partner, tracking)) = pair {
            let now = now_utc()?;
            reconcile(&tx, &partner, &now)?;
            let ended = matches!(reconcile(&tx, &tracking, &now)?, Decision::Ended);
            if !ended
                && !super::pairs::reconcile(&tx, &tracking, super::pairs::Check::Retry(&partner))?
            {
                if crate::storage::origin_waits::defer_retry(
                    &tx,
                    &tracking,
                    &settings,
                    &mut checks,
                )? {
                    tx.execute("DELETE FROM notification_history WHERE id=?1", [id])?;
                } else {
                    tx.execute("UPDATE campaigns SET anchor_history_id=?1 WHERE anchor_history_id IS NULL
                        AND id IN(SELECT campaign_id FROM notification_campaigns WHERE notification_id=?1)",[id])?;
                }
            }
            tx.execute("DELETE FROM fanatical_waits WHERE notification_id=?1", [id])?;
        }
        tx.commit()?;
        Ok(checks.pop())
    }
}
