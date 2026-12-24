pub(super) mod history;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{merge, parse_source, synchronize, titles::notification_title};
pub(super) use crate::campaign_identity::epic_store_product_slug as product_slug;
use crate::{
    CampaignIdentity, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, StorageError,
};

pub(super) const WRAPPER_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS epic_wrapper_identities (
    tracking_key TEXT NOT NULL REFERENCES campaign_members(tracking_key) ON DELETE CASCADE,
    identity TEXT NOT NULL,
    PRIMARY KEY (tracking_key, identity)
);
CREATE INDEX IF NOT EXISTS idx_epic_wrapper_identity ON epic_wrapper_identities(identity);
";

struct Offer {
    tracking_key: String,
    source_id: String,
    identity: CampaignIdentity,
    slug: String,
    title: String,
    title_key: String,
    start: OffsetDateTime,
    end: OffsetDateTime,
    deadline: String,
    country: Option<String>,
}

struct Listing {
    campaign_id: String,
    title: String,
    url: String,
    resolved_url: Option<String>,
    first_seen: String,
}

fn title_key(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn valid_slug(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn starts_at(source_id: &str) -> Option<OffsetDateTime> {
    let mut parts = source_id.split(':');
    let namespace = parts.next()?;
    let offer_id = parts.next()?;
    let timestamp = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !valid_slug(namespace) || !valid_slug(offer_id) {
        return None;
    }
    OffsetDateTime::from_unix_timestamp(timestamp).ok()
}

pub(in crate::storage) fn identity(item: &GiveawayItem) -> Option<CampaignIdentity> {
    if item.source != GiveawaySource::EpicGamesStore
        || item.kind != GiveawayKind::Giveaway
        || item.store != GameStore::EpicGames
    {
        return None;
    }
    offer_identity(&item.source_id, &item.url).map(|(identity, _, _)| identity)
}

fn offer_identity(
    source_id: &str,
    url: &str,
) -> Option<(CampaignIdentity, String, OffsetDateTime)> {
    let start = starts_at(source_id)?;
    let slug = product_slug(url)?;
    Some((
        CampaignIdentity {
            key: format!("epicGamesStore:{source_id}"),
            url: url.to_owned(),
            origin_source: Some(GiveawaySource::EpicGamesStore),
            origin_name: Some("Epic Games Store".to_owned()),
        },
        slug,
        start,
    ))
}

pub(in crate::storage) fn is_listing(item: &GiveawayItem) -> bool {
    matches!(
        item.source,
        GiveawaySource::GiveeClub | GiveawaySource::GamerPower
    ) && item.store == GameStore::EpicGames
        && !item.is_dlc
        && !item.mobile_platforms.is_mobile()
        && item.kind == GiveawayKind::Giveaway
}

pub(super) fn retains_attachment(
    item: &GiveawayItem,
    previous_url: &str,
    previous_title: &str,
    resolved_url: Option<&str>,
    official_url: &str,
) -> bool {
    if !is_listing(item) {
        return false;
    }
    let official = product_slug(official_url);
    let explicit = [Some(item.url.as_str()), resolved_url]
        .into_iter()
        .flatten()
        .filter_map(product_slug)
        .collect::<Vec<_>>();
    if !explicit.is_empty() {
        return explicit.iter().all(|slug| Some(slug) == official.as_ref());
    }
    let unchanged_title = title_key(notification_title(
        item.source,
        item.kind,
        item.store,
        &item.title,
    )) == title_key(notification_title(
        item.source,
        item.kind,
        item.store,
        previous_title,
    ));
    if !unchanged_title {
        return false;
    }
    if item.url == previous_url {
        return true;
    }
    if let (Some(previous), Some(current)) = (
        crate::identify_campaign(item.source, &item.source_id, previous_url),
        crate::identify_campaign(item.source, &item.source_id, &item.url),
    ) && previous.key == current.key
    {
        return true;
    }
    // GamerPower's stable API ID continues to denote the same offer after a
    // slug rename. An explicit conflicting store URL takes precedence above.
    item.source == GiveawaySource::GamerPower
}

fn is_wrapper_key(key: &str) -> bool {
    key.starts_with("givee:event:") || key.starts_with("gamerPower:")
}

pub(super) fn remember_wrapper(
    transaction: &Transaction<'_>,
    tracking: &str,
    identity: &str,
) -> Result<(), StorageError> {
    if is_wrapper_key(identity) {
        transaction.execute(
            "INSERT OR IGNORE INTO epic_wrapper_identities(tracking_key,identity) VALUES(?1,?2)",
            params![tracking, identity],
        )?;
    }
    Ok(())
}

pub(super) fn remember_listing_wrapper(
    transaction: &Transaction<'_>,
    item: &GiveawayItem,
) -> Result<(), StorageError> {
    if is_listing(item)
        && let Some(identity) = crate::identify_campaign(item.source, &item.source_id, &item.url)
    {
        remember_wrapper(transaction, &item.tracking_key(), &identity.key)?;
    }
    Ok(())
}

pub(super) fn has_wrapper(
    transaction: &Transaction<'_>,
    tracking: &str,
    identity: &str,
) -> Result<bool, StorageError> {
    Ok(transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM epic_wrapper_identities WHERE tracking_key=?1 AND identity=?2)",
        params![tracking, identity],
        |row| row.get::<_, bool>(0),
    )?)
}

pub(super) fn wrapper_campaign(
    transaction: &Transaction<'_>,
    identity: &str,
) -> Result<Option<String>, StorageError> {
    if !is_wrapper_key(identity) {
        return Ok(None);
    }
    let mut statement = transaction.prepare(
        "SELECT DISTINCT c.id FROM epic_wrapper_identities w
         JOIN campaign_members m ON m.tracking_key=w.tracking_key
         JOIN campaigns c ON c.id=m.campaign_id
         WHERE w.identity=?1 AND m.source IN ('giveeClub','gamerPower')
           AND c.origin_source='epicGamesStore' LIMIT 2",
    )?;
    let mut rows = statement.query([identity])?;
    let first = rows.next()?.map(|row| row.get(0)).transpose()?;
    Ok(if rows.next()?.is_none() { first } else { None })
}

fn remember_existing_wrappers(
    transaction: &Transaction<'_>,
    campaign_id: &str,
) -> Result<(), StorageError> {
    let mut statement = transaction.prepare(
        "SELECT m.tracking_key,m.source,m.source_id,m.url,r.resolved_url,c.identity
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         LEFT JOIN redirect_cache r ON r.original_url=m.url
         WHERE m.campaign_id=?1 AND m.source IN ('giveeClub','gamerPower','freeSteamKeys')
           AND m.source_id NOT LIKE 'archived:%'",
    )?;
    let rows = statement.query_map([campaign_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
        ))
    })?;
    for row in rows {
        let (tracking, source, source_id, url, resolved, previous) = row?;
        let Some(source) = parse_source(&source) else {
            continue;
        };
        let effective = if source == GiveawaySource::FreeSteamKeys {
            resolved.as_deref().unwrap_or(&url)
        } else {
            &url
        };
        let identity = crate::identify_campaign(source, &source_id, effective).map(|id| id.key);
        if let Some(identity) = identity.or(previous) {
            remember_wrapper(transaction, &tracking, &identity)?;
        }
    }
    Ok(())
}

pub(in crate::storage) fn record_country(
    transaction: &Transaction<'_>,
    campaign_id: &str,
    country: &str,
) -> Result<(), StorageError> {
    transaction.execute(
        "UPDATE campaigns SET epic_country=?1 WHERE id=?2",
        params![country, campaign_id],
    )?;
    Ok(())
}

fn offers(
    connection: &Connection,
    country: Option<&str>,
    campaign_id: Option<&str>,
) -> Result<Vec<Offer>, StorageError> {
    let mut statement = connection.prepare(
        "SELECT m.tracking_key,m.source_id,m.title,m.url,c.expires_at_utc,c.epic_country
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         WHERE m.source='epicGamesStore' AND m.kind='giveaway' AND m.store='epicGames'
           AND m.mobile_platforms='none' AND NOT m.is_dlc
           AND c.expires_at_utc IS NOT NULL AND (?1 IS NULL OR c.epic_country=?1)
           AND (?2 IS NULL OR c.id=?2)",
    )?;
    let rows = statement.query_map([country, campaign_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut offers = Vec::new();
    for row in rows {
        let (tracking_key, source_id, title, url, deadline, country) = row?;
        if let Some((identity, slug, start)) = offer_identity(&source_id, &url)
            && let Ok(end) = OffsetDateTime::parse(&deadline, &Rfc3339)
            && start < end
        {
            offers.push(Offer {
                tracking_key,
                source_id,
                identity,
                slug,
                title_key: title_key(&title),
                title,
                start,
                end,
                deadline,
                country,
            });
        }
    }
    Ok(offers)
}

// A weekly vaulted card and the game's own catalogue entry can have
// unrelated namespaces and offer IDs. Reuse the first observed ID across
// polls and restarts only for the exact same product and promotion window.
#[derive(Default)]
pub(in crate::storage) struct PromotionIds(
    HashMap<(String, OffsetDateTime, OffsetDateTime), String>,
);

impl PromotionIds {
    pub(in crate::storage) fn load(
        connection: &Connection,
        country: &str,
    ) -> Result<Self, StorageError> {
        let mut ids = Self::default();
        for offer in offers(connection, Some(country), None)? {
            ids.0
                .insert((offer.slug, offer.start, offer.end), offer.source_id);
        }
        Ok(ids)
    }

    pub(in crate::storage) fn resolve(&mut self, item: &mut Cow<'_, GiveawayItem>) {
        if item.source != GiveawaySource::EpicGamesStore
            || item.kind != GiveawayKind::Giveaway
            || item.store != GameStore::EpicGames
            || item.is_dlc
            || item.mobile_platforms.is_mobile()
        {
            return;
        }
        if let Some(start) = starts_at(&item.source_id)
            && let Some(slug) = product_slug(&item.url)
            && let Some(end) = item
                .details
                .as_deref()
                .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
            && start < end
        {
            let id = self
                .0
                .entry((slug, start, end))
                .or_insert_with(|| item.source_id.clone());
            if *id != item.source_id {
                item.to_mut().source_id.clone_from(id);
            }
        }
    }
}

fn matching_offer<'a>(offers: &'a [Offer], listing: &Listing) -> Option<&'a Offer> {
    let seen = OffsetDateTime::parse(&listing.first_seen, &Rfc3339).ok()?;
    let direct = product_slug(&listing.url);
    let resolved = listing.resolved_url.as_deref().and_then(product_slug);
    if direct
        .as_ref()
        .zip(resolved.as_ref())
        .is_some_and(|(a, b)| a != b)
    {
        return None;
    }
    let slug = direct.or(resolved);
    let title = title_key(&listing.title);
    let mut matching = offers.iter().filter(|offer| {
        offer.start <= seen
            && seen < offer.end
            && match &slug {
                Some(slug) => offer.slug == *slug,
                None => !title.is_empty() && offer.title_key == title,
            }
    });
    let first = matching.next()?;
    matching.next().is_none().then_some(first)
}

// An unresolved redirect is not evidence that a same-titled promotion is
// the target. A failed lookup can be recorded before the wait is created.
fn awaiting_product(
    transaction: &Transaction<'_>,
    tracking: &str,
    listing: &Listing,
) -> Result<bool, StorageError> {
    if product_slug(&listing.url).is_some()
        || listing
            .resolved_url
            .as_deref()
            .and_then(product_slug)
            .is_some()
    {
        return Ok(false);
    }
    Ok(transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM origin_waits WHERE tracking_key=?1
            AND target_source='epicGamesStore' AND target_key='')
         OR EXISTS(SELECT 1 FROM redirect_cache WHERE original_url=?2
            AND resolved_url IS NULL AND retry_after_utc IS NOT NULL)",
        params![tracking, listing.url],
        |row| row.get(0),
    )?)
}

fn canonicalize(
    transaction: &Transaction<'_>,
    campaign_id: &str,
    offer: &Offer,
) -> Result<(), StorageError> {
    transaction.execute(
        "UPDATE campaigns SET identity=?1,title=?2,url=?3,kind='giveaway',store='epicGames',
            origin_source='epicGamesStore',origin_name=?4,expires_at_utc=?5,
            direct_metadata=1,epic_country=?6 WHERE id=?7",
        params![
            offer.identity.key,
            offer.title,
            offer.identity.url,
            offer.identity.origin_name,
            offer.deadline,
            offer.country,
            campaign_id
        ],
    )?;
    synchronize(transaction, campaign_id)
}

fn attach(
    transaction: &Transaction<'_>,
    listing_campaign: &str,
    offer: &Offer,
) -> Result<(String, bool), StorageError> {
    let offer_campaign: String = transaction.query_row(
        "SELECT campaign_id FROM campaign_members WHERE tracking_key=?1",
        [&offer.tracking_key],
        |row| row.get(0),
    )?;
    if listing_campaign == offer_campaign {
        return Ok((offer_campaign, false));
    }
    // Both IDs denote existing data. The member lookup remains valid when
    // earlier matches leave a different campaign ID as the oldest anchor.
    remember_existing_wrappers(transaction, listing_campaign)?;
    let campaign_id = merge(transaction, listing_campaign, &offer_campaign)?;
    canonicalize(transaction, &campaign_id, offer)?;
    Ok((campaign_id, true))
}

pub(super) fn merge_wrapper(
    transaction: &Transaction<'_>,
    existing: &str,
    epic: &str,
) -> Result<String, StorageError> {
    let offer = offers(transaction, None, Some(epic))?
        .pop()
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    attach(transaction, existing, &offer).map(|(id, _)| id)
}

pub(in crate::storage) fn reconcile_listing(
    transaction: &Transaction<'_>,
    item: &GiveawayItem,
    campaign_id: String,
    new_campaign: bool,
    country: &str,
) -> Result<(String, bool), StorageError> {
    let tracking_key = item.tracking_key();
    let listing = transaction
        .query_row(
            "SELECT m.campaign_id,m.url,r.resolved_url,t.first_seen_utc
             FROM campaign_members m
             JOIN campaigns c ON c.id=m.campaign_id
             JOIN tracked_giveaways t ON t.tracking_key=m.tracking_key
             LEFT JOIN redirect_cache r ON r.original_url=m.url
             WHERE m.tracking_key=?1 AND c.origin_source IS NOT 'epicGamesStore'",
            [&tracking_key],
            |row| {
                Ok(Listing {
                    campaign_id: row.get(0)?,
                    url: row.get(1)?,
                    resolved_url: row.get(2)?,
                    first_seen: row.get(3)?,
                    title: notification_title(item.source, item.kind, item.store, &item.title)
                        .to_owned(),
                })
            },
        )
        .optional()?;
    if let Some(listing) = listing {
        let offers = offers(transaction, Some(country), None)?;
        if let Some(offer) = matching_offer(&offers, &listing)
            && !awaiting_product(transaction, &tracking_key, &listing)?
            && history::permits_offer(transaction, &listing.campaign_id, offer)?
        {
            let (id, _) = attach(transaction, &listing.campaign_id, offer)?;
            return Ok((id, false));
        }
    }
    Ok((campaign_id, new_campaign))
}

pub(in crate::storage) fn reconcile_existing(
    transaction: &Transaction<'_>,
    country: Option<&str>,
) -> Result<HashSet<String>, StorageError> {
    let offers = offers(transaction, country, None)?;
    let mut matched = HashSet::new();
    if offers.is_empty() {
        return Ok(matched);
    }
    let listings = {
        let mut statement = transaction.prepare(
            "SELECT m.tracking_key,m.title,m.source,m.url,r.resolved_url,
                    COALESCE(t.first_seen_utc,(
                        SELECT MIN(h.received_at_utc) FROM notification_history h
                        JOIN notification_campaigns n ON n.notification_id=h.id
                        WHERE n.campaign_id=m.campaign_id AND h.source=m.source
                          AND (h.tracking_key=m.tracking_key OR
                               (h.tracking_key IS NULL AND h.id=m.source_id))
                    ))
             FROM campaign_members m
             JOIN campaigns c ON c.id=m.campaign_id
             LEFT JOIN tracked_giveaways t ON t.tracking_key=m.tracking_key
             LEFT JOIN redirect_cache r ON r.original_url=m.url
             WHERE m.source IN ('giveeClub','gamerPower') AND m.kind='giveaway'
                   AND m.mobile_platforms='none' AND NOT m.is_dlc
                   AND m.store='epicGames' AND c.origin_source IS NOT 'epicGamesStore'",
        )?;
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    for (tracking, title, source, url, resolved_url, first_seen) in listings {
        let (Some(source), Some(first_seen)) = (parse_source(&source), first_seen) else {
            continue;
        };
        let campaign_id = transaction.query_row(
            "SELECT m.campaign_id FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
             WHERE m.tracking_key=?1 AND c.origin_source IS NOT 'epicGamesStore'",
            [&tracking],
            |row| row.get::<_, String>(0),
        ).optional()?;
        let Some(campaign_id) = campaign_id else {
            continue;
        };
        // The v21 migration reconciles old records without a confirmed region.
        // Keep its original Givee Club title matching policy.
        let title = if country.is_none() && source == GiveawaySource::GiveeClub {
            title
        } else {
            notification_title(source, GiveawayKind::Giveaway, GameStore::EpicGames, &title)
                .to_owned()
        };
        let listing = Listing {
            campaign_id,
            url,
            resolved_url,
            first_seen,
            title,
        };
        if let Some(offer) = matching_offer(&offers, &listing)
            && (country.is_none() || !awaiting_product(transaction, &tracking, &listing)?)
            && history::permits_offer(transaction, &listing.campaign_id, offer)?
            && attach(transaction, &listing.campaign_id, offer)?.1
        {
            matched.insert(offer.tracking_key.clone());
        }
    }
    Ok(matched)
}

pub(in crate::storage) fn migrate(transaction: &Transaction<'_>) -> Result<(), StorageError> {
    transaction.execute_batch(WRAPPER_SCHEMA)?;
    reconcile_existing(transaction, None)?;
    let titles = {
        let mut statement = transaction.prepare(
            "SELECT DISTINCT c.id,c.title,m.store FROM campaigns c
             JOIN campaign_members m ON m.campaign_id=c.id AND m.title=c.title
             WHERE m.source='gamerPower' AND m.kind='giveaway'
               AND (c.origin_source IS NULL OR c.origin_source='gamerPower')",
        )?;
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    for (id, title, store) in titles {
        let cleaned = notification_title(
            GiveawaySource::GamerPower,
            GiveawayKind::Giveaway,
            GameStore::from_storage_name(&store),
            &title,
        );
        if cleaned != title {
            transaction.execute(
                "UPDATE campaigns SET title=?1 WHERE id=?2",
                params![cleaned, id],
            )?;
            synchronize(transaction, &id)?;
        }
    }
    Ok(())
}
