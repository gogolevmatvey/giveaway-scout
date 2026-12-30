//! An eligible cross-source link is only a request to check its destination.
//! Unavailable Epic product checks may also have a visible fallback card.
use rusqlite::{OptionalExtension, Transaction, params};

use super::{Database, StorageError, campaigns};
use crate::campaign_identity::epic_store_product_slug;
use crate::{
    AppSettings, GameStore, GiveawayItem, GiveawaySource, fanatical_game_slug, known_destination,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS origin_waits (
    tracking_key TEXT PRIMARY KEY REFERENCES campaign_members(tracking_key) ON DELETE CASCADE,
    target_source TEXT NOT NULL,
    target_key TEXT NOT NULL,
    epic_country TEXT
);
CREATE INDEX IF NOT EXISTS idx_origin_waits_target ON origin_waits(target_source, target_key);";

fn destination(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
) -> Result<Option<(GiveawaySource, String)>, StorageError> {
    if item.mobile_platforms.is_mobile()
        || item.is_hidden_games_for_farm_adult()
        || !matches!(
            item.source,
            GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower | GiveawaySource::GiveeClub
        )
    {
        return Ok(None);
    }
    let (resolved, retry): (Option<String>, bool) = tx
        .query_row(
            "SELECT resolved_url, retry_after_utc IS NOT NULL FROM redirect_cache WHERE original_url=?1",
            [&item.url],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or_default();
    let url = resolved.as_deref().unwrap_or(&item.url);
    if campaigns::steam::is_listing(item)
        && let Some(slug) = fanatical_game_slug(url)
    {
        return Ok(Some((GiveawaySource::Fanatical, slug)));
    }
    if campaigns::epic::is_listing(item) {
        if let Some(slug) = epic_store_product_slug(url) {
            return Ok(Some((GiveawaySource::EpicGamesStore, slug)));
        }
        // The empty key is reserved for an unresolved PC listing. It cannot
        // match a product or request an extra catalog check until resolved.
        if retry && resolved.is_none() {
            return Ok(Some((GiveawaySource::EpicGamesStore, String::new())));
        }
    }
    // A Steam store URL is not a SteamDB offer. A generic store, an
    // unresolvable redirect or a title alone must never block a notification.
    Ok(known_destination(url).and_then(|identity| {
        identity
            .origin_source
            .filter(|source| *source != item.source)
            .map(|source| (source, identity.key))
    }))
}

pub(super) fn defer(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
    settings: &AppSettings,
    checks: &mut Vec<GiveawaySource>,
) -> Result<bool, StorageError> {
    let Some((target, key)) = destination(tx, item)? else {
        return Ok(false);
    };
    if !settings.allows_source(target) {
        return Ok(false);
    }
    let country = if target == GiveawaySource::EpicGamesStore {
        settings.epic_games_country.as_deref()
    } else {
        None
    };
    let already_requested: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM origin_waits WHERE target_source=?1 AND target_key=?2)",
        params![target.storage_name(), key],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO origin_waits(tracking_key,target_source,target_key,epic_country) VALUES(?1,?2,?3,?4)",
        params![item.tracking_key(), target.storage_name(), key, country],
    )?;
    if !key.is_empty() && !already_requested && !checks.contains(&target) {
        checks.push(target);
    }
    Ok(true)
}

impl Database {
    /// Products still awaiting confirmation from the selected Epic store.
    /// A listing with no known expiry stays eligible until its wait is settled.
    pub fn pending_epic_products(&self, country: &str) -> Result<Vec<String>, StorageError> {
        let settings = self.settings()?;
        if !settings.allows_source(GiveawaySource::EpicGamesStore)
            || settings.epic_games_country.as_deref() != Some(country)
        {
            return Ok(Vec::new());
        }
        let mut statement = self.connection.prepare(
            "SELECT w.target_key,COALESCE(r.resolved_url,m.url)
             FROM origin_waits w JOIN campaign_members m USING(tracking_key)
             JOIN tracked_giveaways t USING(tracking_key)
             JOIN campaigns c ON c.id=m.campaign_id
             LEFT JOIN epic_link_checks p USING(tracking_key)
             LEFT JOIN redirect_cache r ON r.original_url=m.url
             WHERE w.target_source='epicGamesStore' AND w.epic_country=?1 AND w.target_key<>''
               AND ((m.source='giveeClub' AND ?2) OR (m.source='gamerPower' AND ?3))
               AND m.store='epicGames' AND m.kind='giveaway' AND NOT m.is_dlc AND m.mobile_platforms='none'
               AND (c.anchor_history_id IS NULL OR c.anchor_history_id=p.notification_id)
               AND (c.epic_country IS NULL OR c.epic_country=?1)
               AND c.origin_source IS NOT 'epicGamesStore'
               AND (c.expires_at_utc IS NULL OR julianday(c.expires_at_utc)>julianday('now'))
             ORDER BY p.tracking_key IS NULL, p.last_attempt, julianday(t.first_seen_utc) DESC, w.rowid DESC",
        )?;
        let mut rows = statement.query(params![
            country,
            settings.allows_source(GiveawaySource::GiveeClub),
            settings.allows_source(GiveawaySource::GamerPower),
        ])?;
        let mut products = Vec::new();
        while let Some(row) = rows.next()? {
            let slug: String = row.get(0)?;
            // A wrapper may now lead to a different game. Never use a stale
            // target or let an unvalidated database value become an address.
            if epic_store_product_slug(&row.get::<_, String>(1)?).as_ref() != Some(&slug) {
                continue;
            }
            let url = format!("https://store.epicgames.com/p/{slug}");
            if !products.contains(&url) {
                products.push(url);
                if products.len() == 64 {
                    break;
                }
            }
        }
        Ok(products)
    }

    /// Repeated feed polls must not keep pushing the first retry into the future.
    pub fn postpone_epic_link(&self, original: &str) -> Result<(), StorageError> {
        let now = OffsetDateTime::now_utc();
        let due = (now + time::Duration::minutes(15)).format(&Rfc3339)?;
        self.connection.execute(
            "INSERT INTO redirect_cache(original_url,resolved_url,retry_after_utc,updated_at_utc)
             VALUES(?1,NULL,?2,?3) ON CONFLICT(original_url) DO UPDATE SET
               resolved_url=NULL,retry_after_utc=excluded.retry_after_utc,updated_at_utc=excluded.updated_at_utc
             WHERE (resolved_url IS NULL OR resolved_url=original_url)
               AND (retry_after_utc IS NULL OR julianday(retry_after_utc)<=julianday(?3))",
            params![original,due,now.format(&Rfc3339)?],
        )?;
        Ok(())
    }

    pub fn next_epic_link_retry(&self) -> Result<Option<i64>, StorageError> {
        Ok(self.connection.query_row(
            "SELECT MIN(unixepoch(r.retry_after_utc)) FROM origin_waits w
             JOIN campaign_members m USING(tracking_key) JOIN redirect_cache r ON r.original_url=m.url
             JOIN settings s ON s.id=1 AND s.epic_games_store_enabled AND s.epic_games_notifications_enabled
             WHERE w.target_source='epicGamesStore' AND w.target_key='' AND w.epic_country=s.epic_games_country
               AND ((m.source='giveeClub' AND s.givee_club_enabled) OR (m.source='gamerPower' AND s.gamer_power_enabled))",
            [], |row| row.get(0),
        )?)
    }

    pub fn due_epic_links(&self) -> Result<Vec<String>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT DISTINCT m.url FROM origin_waits w JOIN campaign_members m USING(tracking_key)
             JOIN redirect_cache r ON r.original_url=m.url
             JOIN settings s ON s.id=1 AND s.epic_games_store_enabled AND s.epic_games_notifications_enabled
             WHERE w.target_source='epicGamesStore' AND w.target_key='' AND w.epic_country=s.epic_games_country
               AND ((m.source='giveeClub' AND s.givee_club_enabled) OR (m.source='gamerPower' AND s.gamer_power_enabled))
               AND julianday(r.retry_after_utc)<=julianday('now')
             ORDER BY r.retry_after_utc LIMIT 16",
        )?;
        Ok(statement
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// Only call after a successful lookup positively identifies an external
    /// giveaway. A timeout or an unrecognized page must keep its wait.
    pub fn finish_external_epic_link(&self, original: &str) -> Result<Vec<String>, StorageError> {
        let tx = self.connection.unchecked_transaction()?;
        let negative: Option<bool> = tx
            .query_row(
                "SELECT resolved_url IS NULL AND retry_after_utc IS NOT NULL
             FROM redirect_cache WHERE original_url=?1",
                [original],
                |r| r.get(0),
            )
            .optional()?;
        // A concurrent successful lookup wins. Normal external links have
        // neither a negative cache entry nor a deferred notification.
        if negative == Some(false) || epic_store_product_slug(original).is_some()
            || (negative.is_none() && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM origin_waits w JOIN campaign_members m USING(tracking_key)
                 WHERE w.target_source='epicGamesStore' AND w.target_key='' AND m.url=?1)",
                [original], |r| r.get::<_,bool>(0),
            )?) {
            return Ok(Vec::new());
        }
        tx.execute(
            "DELETE FROM redirect_cache WHERE original_url=?1
            AND resolved_url IS NULL AND retry_after_utc IS NOT NULL",
            [original],
        )?;
        let waits = {
            let mut statement = tx.prepare(
                "DELETE FROM origin_waits WHERE target_source='epicGamesStore' AND target_key=''
                    AND tracking_key IN (SELECT tracking_key FROM campaign_members WHERE url=?1)
                 RETURNING tracking_key, epic_country",
            )?;
            statement
                .query_map([original], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        let mut ids = Vec::new();
        if !waits.is_empty() {
            let settings = self.settings()?;
            let now = super::now_utc()?;
            let batch = tx.query_row(
                "SELECT COALESCE(MAX(discovery_batch),0)+1 FROM notification_history",
                [],
                |r| r.get(0),
            )?;
            for (tracking, country) in waits {
                if country.is_none()
                    || country != settings.epic_games_country
                    || !settings.allows_source(GiveawaySource::EpicGamesStore)
                    || !settings.allows_store(GameStore::EpicGames)
                {
                    continue;
                }
                let listing = tx.query_row(
                    "SELECT m.source,m.source_id,m.title,c.id FROM campaign_members m
                     JOIN campaigns c ON c.id=m.campaign_id JOIN tracked_giveaways t USING(tracking_key)
                     WHERE m.tracking_key=?1 AND m.url=?2 AND m.source IN ('giveeClub','gamerPower')
                       AND m.store='epicGames' AND m.kind='giveaway' AND NOT m.is_dlc AND m.mobile_platforms='none'
                       AND c.anchor_history_id IS NULL AND c.epic_country IS NULL AND c.expires_at_utc IS NULL
                       AND (c.origin_source IS NULL OR c.origin_source=m.source)
                       AND NOT EXISTS(SELECT 1 FROM notification_campaigns WHERE campaign_id=c.id)",
                    params![tracking,original],
                    |r| Ok((r.get::<_,String>(0)?,r.get(1)?,r.get(2)?,r.get::<_,String>(3)?)),
                ).optional()?;
                let Some((source, source_id, title, campaign)) = listing else {
                    continue;
                };
                let Some(source) =
                    campaigns::parse_source(&source).filter(|s| settings.allows_source(*s))
                else {
                    continue;
                };
                let item = GiveawayItem {
                    source,
                    source_id,
                    title,
                    url: original.to_owned(),
                    store: GameStore::EpicGames,
                    kind: crate::GiveawayKind::Giveaway,
                    details: None,
                    mobile_platforms: Default::default(),
                    is_dlc: false,
                };
                tx.execute(
                    "UPDATE campaigns SET url=?1 WHERE id=?2",
                    params![original, campaign],
                )?;
                ids.push(super::enqueue_notification(
                    &tx,
                    &item,
                    &campaign,
                    &now,
                    batch,
                    ids.len(),
                    None,
                )?);
            }
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Promote all waits for this address to one catalog request per product.
    /// Previously visible listings can now share one direct store link.
    pub fn resolve_epic_link(&self, original: &str, product: &str) -> Result<bool, StorageError> {
        let Some(slug) = epic_store_product_slug(product) else {
            return Ok(false);
        };
        let tx = self.connection.unchecked_transaction()?;
        self.cache_epic_product_link(original, product)?;
        let requested:bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM origin_waits WHERE target_source='epicGamesStore' AND target_key=?1)",
            [&slug], |r|r.get(0),
        )?;
        super::epic_fallback::separate_retargeted(&tx, original, &slug)?;
        let changed = tx.execute(
            "UPDATE origin_waits SET target_key=?1 WHERE target_source='epicGamesStore' AND target_key<>?1
             AND tracking_key IN (SELECT tracking_key FROM campaign_members WHERE url=?2)",
            params![slug,original],
        )?;
        if changed > 0 {
            super::epic_fallback::resolved(&tx, &slug)?;
        }
        tx.commit()?;
        Ok(changed > 0 && !requested)
    }
}

/// A pending second Steam listing can acquire a destination during the
/// one-off redirect retry. Never promote its hidden alias ahead of the store.
pub(super) fn defer_retry(
    tx: &Transaction<'_>,
    tracking: &str,
    settings: &AppSettings,
    checks: &mut Vec<GiveawaySource>,
) -> Result<bool, StorageError> {
    let listing = tx
        .query_row(
            "SELECT m.source,m.source_id,m.url,m.title FROM campaign_members m
         JOIN campaigns c ON c.id=m.campaign_id WHERE m.tracking_key=?1
           AND c.anchor_history_id IS NULL AND m.store='steam' AND m.kind='giveaway'
           AND m.mobile_platforms='none' AND NOT m.is_dlc AND m.source IN ('freeSteamKeys','gamerPower')",
            [tracking],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                ))
            },
        )
        .optional()?;
    let Some((source, source_id, url, title)) = listing else {
        return Ok(false);
    };
    let Some(source) = campaigns::parse_source(&source) else {
        return Ok(false);
    };
    if !settings.allows_source(source) || !settings.allows_store(GameStore::Steam) {
        return Ok(true);
    }
    defer(
        tx,
        &GiveawayItem {
            source,
            source_id,
            url,
            title,
            store: GameStore::Steam,
            kind: crate::GiveawayKind::Giveaway,
            details: None,
            mobile_platforms: Default::default(),
            is_dlc: false,
        },
        settings,
        checks,
    )
}

/// Campaign matching has already checked the event ID, or the product,
/// region and promotion period. A name inferred from a URL is not proof.
pub(super) fn confirm(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
    campaign: &str,
) -> Result<bool, StorageError> {
    let key = match item.source {
        GiveawaySource::Fanatical => fanatical_game_slug(&item.url),
        GiveawaySource::EpicGamesStore => epic_store_product_slug(&item.url),
        GiveawaySource::GamesForFarm | GiveawaySource::GiveeClub | GiveawaySource::GamerPower => {
            crate::identify_campaign(item.source, &item.source_id, &item.url)
                .filter(|identity| identity.origin_source == Some(item.source))
                .map(|identity| identity.key)
        }
        _ => None,
    };
    let Some(key) = key else { return Ok(false) };
    let matched = tx.execute(
        "DELETE FROM origin_waits WHERE target_source=?1 AND target_key=?2
           AND tracking_key IN (SELECT tracking_key FROM campaign_members WHERE campaign_id=?3)",
        params![item.source.storage_name(), key, campaign],
    )?;
    if matched == 0 {
        return Ok(false);
    }
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM campaigns WHERE id=?1 AND anchor_history_id IS NULL
           AND (expires_at_utc IS NULL OR julianday(expires_at_utc)>julianday('now')))",
        [campaign],
        |row| row.get(0),
    )?)
}

pub(super) fn expire(tx: &Transaction<'_>) -> Result<(), StorageError> {
    tx.execute(
        "DELETE FROM origin_waits WHERE tracking_key IN (
            SELECT w.tracking_key FROM origin_waits w JOIN campaign_members m USING(tracking_key)
            JOIN campaigns c ON c.id=m.campaign_id
            LEFT JOIN epic_link_checks p USING(tracking_key)
            WHERE (c.anchor_history_id IS NOT NULL AND
                  (c.origin_source='epicGamesStore' OR p.notification_id IS NOT c.anchor_history_id))
               OR julianday(c.expires_at_utc)<=julianday('now')
        )",
        [],
    )?;
    Ok(())
}

pub(super) fn cancel_disabled(
    tx: &Transaction<'_>,
    settings: &AppSettings,
) -> Result<(), StorageError> {
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM origin_waits)", [], |r| {
        r.get::<_, bool>(0)
    })? {
        return Ok(());
    }
    for source in GiveawaySource::ALL {
        if !settings.allows_source(source) {
            tx.execute(
                "DELETE FROM origin_waits WHERE (target_source=?1 OR tracking_key IN (
                SELECT tracking_key FROM campaign_members WHERE source=?1)) AND tracking_key NOT IN
                 (SELECT tracking_key FROM epic_link_checks WHERE notification_id IS NOT NULL)",
                [source.storage_name()],
            )?;
        }
    }
    for store in [GameStore::Steam, GameStore::EpicGames, GameStore::Gog] {
        if !settings.allows_store(store) {
            tx.execute(
                "DELETE FROM origin_waits WHERE tracking_key IN (
                SELECT tracking_key FROM campaign_members WHERE store=?1) AND tracking_key NOT IN
                 (SELECT tracking_key FROM epic_link_checks WHERE notification_id IS NOT NULL)",
                [store.storage_name()],
            )?;
        }
    }
    if let Some(country) = &settings.epic_games_country {
        // The user has already seen these cards. Verify them in the new
        // country, but never let an in-flight reply for the old one decide.
        tx.execute(
            "UPDATE origin_waits SET epic_country=?1 WHERE target_source='epicGamesStore'
             AND epic_country IS NOT ?1 AND tracking_key IN
               (SELECT tracking_key FROM epic_link_checks WHERE notification_id IS NOT NULL)",
            [country],
        )?;
        tx.execute(
            "UPDATE campaigns SET epic_country=?1 WHERE anchor_history_id IN
               (SELECT notification_id FROM epic_link_checks WHERE notification_id IS NOT NULL)",
            [country],
        )?;
    }
    tx.execute(
        "DELETE FROM origin_waits WHERE target_source='epicGamesStore' AND epic_country IS NOT ?1
           AND tracking_key NOT IN (SELECT tracking_key FROM epic_link_checks WHERE notification_id IS NOT NULL)",
        [&settings.epic_games_country],
    )?;
    Ok(())
}
