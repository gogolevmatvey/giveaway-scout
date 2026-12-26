use std::collections::HashSet;

use rusqlite::{OptionalExtension, Transaction, params};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{archive_member, merge, synchronize};
use crate::{
    CampaignIdentity, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, StorageError,
    steam_store_app_id,
};

pub(in crate::storage) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS steam_campaign_observations (
    tracking_key TEXT PRIMARY KEY REFERENCES campaign_members(tracking_key) ON DELETE CASCADE,
    observed_at_utc TEXT NOT NULL,
    observed_since_utc TEXT NOT NULL,
    batch TEXT,
    absent_at_utc TEXT
);";

struct Offer {
    tracking_key: String,
    identity: String,
    title: String,
    url: String,
    deadline: String,
    observed_since: String,
    batch: Option<String>,
}

pub(in crate::storage) fn identity(item: &GiveawayItem) -> Option<CampaignIdentity> {
    if item.source != GiveawaySource::SteamDb
        || item.kind != GiveawayKind::Giveaway
        || item.store != GameStore::Steam
    {
        return None;
    }
    let (app, package) = item.source_id.split_once(':')?;
    let app: u64 = app.parse().ok()?;
    let package: u64 = package.parse().ok()?;
    if package == 0 || steam_store_app_id(&item.url)? != app {
        return None;
    }
    OffsetDateTime::parse(item.details.as_deref()?, &Rfc3339).ok()?;
    Some(CampaignIdentity {
        key: format!("steam:freeToKeep:{app}:{package}"),
        url: format!("https://store.steampowered.com/app/{app}/"),
        origin_source: Some(GiveawaySource::SteamDb),
        origin_name: Some("SteamDB".to_owned()),
    })
}

pub(in crate::storage) fn is_listing(item: &GiveawayItem) -> bool {
    matches!(
        item.source,
        GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower
    ) && item.store == GameStore::Steam
        && !item.is_dlc
        && !item.mobile_platforms.is_mobile()
        && item.kind == GiveawayKind::Giveaway
}

pub(super) fn listing_app(url: &str, resolved: Option<&str>) -> Option<u64> {
    let direct = steam_store_app_id(url);
    let redirected = resolved.and_then(steam_store_app_id);
    if direct
        .zip(redirected)
        .is_some_and(|(direct, redirected)| direct != redirected)
    {
        return None;
    }
    direct.or(redirected)
}

/// A checked absence after expiry separates two offers using the same package.
/// A changed expiry without that evidence is treated as an extension.
pub(in crate::storage) fn roll_over_ended_offer(
    transaction: &Transaction<'_>,
    item: &GiveawayItem,
    now: &str,
) -> Result<(), StorageError> {
    let tracking = item.tracking_key();
    let previous: Option<String> = transaction
        .query_row(
            "SELECT c.id FROM campaigns c JOIN campaign_members m ON m.campaign_id=c.id
         JOIN steam_campaign_observations o ON o.tracking_key=m.tracking_key
         WHERE m.tracking_key=?1 AND c.origin_source='steamDb'
           AND julianday(o.absent_at_utc)>=julianday(c.expires_at_utc)
           AND julianday(?2)>=julianday(o.absent_at_utc)",
            params![tracking, now],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(previous) = previous {
        let (archived_tracking, archived_source_id) = archive_member(transaction, item, &previous)?;
        transaction.execute(
            "UPDATE tracked_giveaways SET tracking_key=?1,source_id=?2 WHERE tracking_key=?3",
            params![archived_tracking, archived_source_id, tracking],
        )?;
        transaction.execute(
            "UPDATE campaigns SET identity='archived:' || id || ':' || identity WHERE id=?1",
            [previous],
        )?;
    }
    Ok(())
}

pub(in crate::storage) fn observe(
    transaction: &Transaction<'_>,
    tracking: &str,
    at: &str,
    batch: Option<&str>,
) -> Result<(), StorageError> {
    transaction.execute(
        "INSERT INTO steam_campaign_observations (tracking_key,observed_at_utc,observed_since_utc,batch)
         VALUES (?1,?2,?2,?3)
         ON CONFLICT(tracking_key) DO UPDATE SET observed_at_utc=excluded.observed_at_utc,
             observed_since_utc=CASE WHEN absent_at_utc IS NULL THEN observed_since_utc ELSE excluded.observed_at_utc END,
             batch=excluded.batch,absent_at_utc=NULL",
        params![tracking, at, batch],
    )?;
    Ok(())
}

pub(in crate::storage) fn forget_missing(
    transaction: &Transaction<'_>,
    source: GiveawaySource,
    at: &str,
) -> Result<(), StorageError> {
    if source == GiveawaySource::SteamDb {
        // Keep proof of a successful absence. A failed check never calls this.
        // A pre-expiration absence cannot by itself prove the campaign ended.
        transaction.execute(
            "UPDATE steam_campaign_observations SET absent_at_utc=?1
             WHERE observed_at_utc<>?1 AND tracking_key IN (
                 SELECT m.tracking_key FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
                 WHERE m.source='steamDb' AND
                     (absent_at_utc IS NULL OR julianday(absent_at_utc)<julianday(c.expires_at_utc)))",
            [at],
        )?;
    } else {
        transaction.execute(
            "DELETE FROM steam_campaign_observations WHERE observed_at_utc<>?1 AND tracking_key IN (
                 SELECT tracking_key FROM campaign_members WHERE source=?2)",
            params![at, source.storage_name()],
        )?;
    }
    Ok(())
}

pub(in crate::storage) fn reconcile_listing(
    transaction: &Transaction<'_>,
    tracking: &str,
    now: &str,
) -> Result<Option<(String, String)>, StorageError> {
    let listing = transaction
        .query_row(
            "SELECT m.campaign_id,m.url,r.resolved_url,o.observed_at_utc,o.batch
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         JOIN steam_campaign_observations o ON o.tracking_key=m.tracking_key
         LEFT JOIN redirect_cache r ON r.original_url=m.url
         JOIN settings s ON s.id=1
         WHERE m.tracking_key=?1 AND m.source IN ('freeSteamKeys','gamerPower')
           AND s.steam_db_enabled AND s.steam_notifications_enabled
           AND ((m.source='freeSteamKeys' AND s.free_steam_keys_enabled)
                OR (m.source='gamerPower' AND s.gamer_power_enabled))
           AND m.kind='giveaway' AND m.store='steam' AND m.mobile_platforms='none' AND NOT m.is_dlc AND c.origin_source IS NOT 'steamDb'",
            [tracking],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((listing_id, url, resolved, observed_at, batch)) = listing else {
        return Ok(None);
    };
    let Some(app) = listing_app(&url, resolved.as_deref()) else {
        return Ok(None);
    };
    let offers = {
        let mut statement = transaction.prepare(
            "SELECT m.tracking_key,c.identity,m.title,c.url,c.expires_at_utc,o.observed_since_utc,o.batch
             FROM campaigns c JOIN campaign_members m ON m.campaign_id=c.id
             JOIN steam_campaign_observations o ON o.tracking_key=m.tracking_key
             WHERE m.source='steamDb' AND c.origin_source='steamDb'
               AND c.identity GLOB ?1 AND o.absent_at_utc IS NULL
               AND julianday(c.expires_at_utc)>julianday(?2)
             LIMIT 2",
        )?;
        statement
            .query_map(params![format!("steam:freeToKeep:{app}:*"), now], |row| {
                Ok(Offer {
                    tracking_key: row.get(0)?,
                    identity: row.get(1)?,
                    title: row.get(2)?,
                    url: row.get(3)?,
                    deadline: row.get(4)?,
                    observed_since: row.get(5)?,
                    batch: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    let [offer] = offers.as_slice() else {
        return Ok(None);
    };
    let matches_observation = OffsetDateTime::parse(&observed_at, &Rfc3339)
        .ok()
        .zip(OffsetDateTime::parse(&offer.observed_since, &Rfc3339).ok())
        .zip(OffsetDateTime::parse(&offer.deadline, &Rfc3339).ok())
        .is_some_and(|((listing, verified_since), deadline)| {
            listing < deadline
                && (listing >= verified_since || (batch.is_some() && batch == offer.batch))
        });
    if !matches_observation {
        return Ok(None);
    }
    let offer_id: String = transaction.query_row(
        "SELECT campaign_id FROM campaign_members WHERE tracking_key=?1",
        [&offer.tracking_key],
        |row| row.get(0),
    )?;
    let canonical_id = merge(transaction, &listing_id, &offer_id)?;
    transaction.execute(
        "UPDATE campaigns SET identity=?1,title=?2,url=?3,expires_at_utc=?4,
            origin_source='steamDb',origin_name='SteamDB',kind='giveaway',store='steam',direct_metadata=1
         WHERE id=?5",
        params![offer.identity, offer.title, offer.url, offer.deadline, canonical_id],
    )?;
    synchronize(transaction, &canonical_id)?;
    Ok(Some((canonical_id, offer.tracking_key.clone())))
}

pub(in crate::storage) fn reconcile_existing(
    transaction: &Transaction<'_>,
    now: &str,
) -> Result<HashSet<String>, StorageError> {
    let listings = {
        let mut statement = transaction.prepare(
            "SELECT m.tracking_key FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
             JOIN steam_campaign_observations o ON o.tracking_key=m.tracking_key
             WHERE m.source IN ('freeSteamKeys','gamerPower')
               AND m.kind='giveaway' AND m.store='steam' AND c.origin_source IS NOT 'steamDb'",
        )?;
        statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut matched = HashSet::new();
    for tracking in listings {
        if let Some((_, offer_key)) = reconcile_listing(transaction, &tracking, now)? {
            matched.insert(offer_key);
        }
    }
    Ok(matched)
}
