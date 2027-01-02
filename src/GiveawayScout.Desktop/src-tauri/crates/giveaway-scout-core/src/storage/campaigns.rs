//! Campaign identity and aliases keep old activation UUIDs valid while history
//! and delivery expose one card for each confirmed giveaway.
pub(super) mod epic;
pub(super) mod fanatical;
pub(super) mod gog;
pub(super) mod pairs;
pub(super) mod steam;
pub(super) mod steam_packages;
pub(super) mod titles;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use url::Url;

use super::{StorageError, now_utc};
use crate::{
    campaign_identity::{canonical_legacy_games_for_farm_url, givee_event_id, identify_campaign},
    models::{
        GameStore, GiveawayItem, GiveawayKind, GiveawaySource, MobilePlatforms, NotificationRecord,
    },
    sources::ZEROS_FEED_URL,
};

pub(super) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS campaigns (
    id TEXT PRIMARY KEY,
    identity TEXT UNIQUE,
    anchor_history_id TEXT,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    kind TEXT NOT NULL,
    store TEXT NOT NULL,
    origin_source TEXT,
    origin_name TEXT,
    expires_at_utc TEXT,
    epic_country TEXT,
    direct_metadata INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS campaign_members (
    tracking_key TEXT PRIMARY KEY,
    campaign_id TEXT NOT NULL REFERENCES campaigns(id),
    source TEXT NOT NULL,
    source_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    store TEXT NOT NULL,
    mobile_platforms TEXT NOT NULL DEFAULT 'none' CHECK (mobile_platforms IN ('none','android','ios','both','mobile')),
    is_dlc INTEGER NOT NULL DEFAULT 0 CHECK(is_dlc IN (0,1))
);
CREATE INDEX IF NOT EXISTS idx_campaign_members_campaign ON campaign_members(campaign_id);
CREATE TABLE IF NOT EXISTS notification_campaigns (
    notification_id TEXT PRIMARY KEY REFERENCES notification_history(id) ON DELETE CASCADE,
    campaign_id TEXT NOT NULL REFERENCES campaigns(id)
);
CREATE INDEX IF NOT EXISTS idx_notification_campaigns_campaign ON notification_campaigns(campaign_id);
CREATE TABLE IF NOT EXISTS redirect_cache (
    original_url TEXT PRIMARY KEY,
    resolved_url TEXT,
    retry_after_utc TEXT,
    updated_at_utc TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS source_status (
    source TEXT PRIMARY KEY,
    status_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS source_initial_policy (
    source TEXT PRIMARY KEY,
    mode TEXT NOT NULL CHECK(mode IN ('silent','notifyCurrent'))
);
"#;

pub(super) fn parse_source(source: &str) -> Option<GiveawaySource> {
    GiveawaySource::ALL
        .into_iter()
        .find(|candidate| candidate.storage_name() == source)
}

fn source_id(tracking_key: Option<&str>, source: GiveawaySource, fallback: &str) -> String {
    tracking_key
        .and_then(|key| key.strip_prefix(&format!("{}:", source.tracking_prefix())))
        .unwrap_or(fallback)
        .to_owned()
}

/// All rows are retained. Aliases refer to their old physical UUID, but the
/// canonical anchor keeps the position of the earliest existing history card.
pub(super) fn migrate(transaction: &Transaction<'_>) -> Result<(), StorageError> {
    transaction.execute_batch(SCHEMA)?;
    transaction.execute_batch(epic::WRAPPER_SCHEMA)?;
    // Legacy aliases can call upsert_member twice for the same listing.
    transaction.execute_batch(super::origin_waits::SCHEMA)?;
    transaction.execute_batch(super::epic_fallback::SCHEMA)?;
    let records = {
        let mut statement = transaction.prepare(
            "SELECT id, tracking_key, source, kind, title, url, store FROM notification_history ORDER BY rowid"
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for (id, tracking, source, kind, title, url, store) in records {
        let source_enum = parse_source(&source);
        // Imported/user-created legacy records retain independent identities.
        let Some(source_enum) = source_enum else {
            let campaign_id = format!("legacy:{id}");
            transaction.execute("INSERT INTO campaigns(id,identity,anchor_history_id,title,url,kind,store) VALUES(?1,?1,?2,?3,?4,?5,?6)", params![campaign_id,id,title,url,kind,store])?;
            transaction.execute(
                "INSERT INTO notification_campaigns(notification_id,campaign_id) VALUES(?1,?2)",
                params![id, campaign_id],
            )?;
            continue;
        };
        let item = GiveawayItem {
            source: source_enum,
            mobile_platforms: MobilePlatforms::None,
            is_dlc: false,
            source_id: source_id(tracking.as_deref(), source_enum, &id),
            title,
            url,
            kind: if kind == "raffle" {
                GiveawayKind::Raffle
            } else {
                GiveawayKind::Giveaway
            },
            store: GameStore::from_storage_name(&store),
            details: None,
        };
        let (campaign_id, _) = upsert_member(transaction, &item)?;
        transaction.execute(
            "INSERT INTO notification_campaigns(notification_id,campaign_id) VALUES(?1,?2)",
            params![id, campaign_id],
        )?;
        transaction.execute(
            "UPDATE campaigns SET anchor_history_id=COALESCE(anchor_history_id,?1) WHERE id=?2",
            params![id, campaign_id],
        )?;
        synchronize(transaction, &campaign_id)?;
    }
    // Source IDs already prove some silent baseline identities even though
    // v12 retained no full item. Preserve these memberships without creating
    // a history card, so a later aggregator copy cannot notify again.
    let tracked = {
        let mut statement=transaction.prepare("SELECT t.source,t.source_id,t.title FROM tracked_giveaways t LEFT JOIN campaign_members m ON m.tracking_key=t.tracking_key WHERE m.tracking_key IS NULL")?;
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
    for (source, source_id, title) in tracked {
        let Some(source) = parse_source(&source) else {
            continue;
        };
        let url = match source {
            GiveawaySource::GiveeClub => {
                format!("https://givee.club/{}", source_id.trim_start_matches('/'))
            }
            GiveawaySource::GamesForFarm
                if source_id.starts_with("http://") || source_id.starts_with("https://") =>
            {
                source_id.clone()
            }
            GiveawaySource::GamesForFarm => format!(
                "https://freeanywhere.net/{}",
                source_id.trim_start_matches('/')
            ),
            GiveawaySource::Zeros => ZEROS_FEED_URL.to_owned(),
            GiveawaySource::FreeSteamKeys
            | GiveawaySource::GamerPower
            | GiveawaySource::EpicGamesStore
            | GiveawaySource::Fanatical
            | GiveawaySource::SteamNews
            | GiveawaySource::SteamDb => String::new(),
        };
        let inferred = GiveawayItem {
            source,
            mobile_platforms: MobilePlatforms::None,
            is_dlc: false,
            source_id,
            title,
            url,
            kind: GiveawayKind::Giveaway,
            store: GameStore::Unknown,
            details: None,
        };
        let matching = if let Some(identity) =
            identify_campaign(inferred.source, &inferred.source_id, &inferred.url)
        {
            transaction
                .query_row(
                    "SELECT id FROM campaigns WHERE identity=?1",
                    [identity.key],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
        } else {
            None
        };
        if let Some(campaign_id) = matching {
            // An inferred platform/type must not overwrite metadata actually
            // captured from an existing history row.
            transaction.execute("INSERT INTO campaign_members(tracking_key,campaign_id,source,source_id,url,title,kind,store) VALUES(?1,?2,?3,?4,?5,?6,'giveaway','unknown')",params![inferred.tracking_key(),campaign_id,inferred.source.storage_name(),inferred.source_id,inferred.url,inferred.title])?;
        } else {
            upsert_member(transaction, &inferred)?;
        }
    }
    Ok(())
}

struct ExistingMember {
    campaign_id: String,
    url: String,
    title: String,
    identity: Option<String>,
    origin: Option<String>,
    canonical_url: String,
}

fn same_listing_url(item: &GiveawayItem, previous_url: &str) -> bool {
    // Keep an existing pair when only the Givee event's locale changed.
    let event = |url: &str| givee_event_id(&Url::parse(url).ok()?);
    item.url == previous_url
        || (item.source == GiveawaySource::GiveeClub
            && event(previous_url).is_some_and(|id| event(&item.url) == Some(id)))
}

pub(super) fn upsert_member(
    transaction: &Transaction<'_>,
    item: &GiveawayItem,
) -> Result<(String, bool), StorageError> {
    let official = fanatical::identity(item);
    if let Some(offer) = &official
        && let Some(slug) = crate::fanatical_game_slug(&offer.url)
    {
        // Confirm aggregate listings before choosing a history anchor.
        fanatical::store_page(transaction, &slug, item.details.as_deref())?;
    }
    let tracking = item.tracking_key();
    let previous = transaction
        .query_row(
            "SELECT m.campaign_id,m.url,m.title,c.identity,c.origin_source,c.url
             FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
             WHERE m.tracking_key=?1",
            [&tracking],
            |row| {
                Ok(ExistingMember {
                    campaign_id: row.get(0)?,
                    url: row.get(1)?,
                    title: row.get(2)?,
                    identity: row.get(3)?,
                    origin: row.get(4)?,
                    canonical_url: row.get(5)?,
                })
            },
        )
        .optional()?;
    // A redirect refresh still carries the original DLC flag and wrapper URL.
    // Only the package verifier may change the corresponding claim metadata.
    if let Some(previous) = &previous
        && previous
            .identity
            .as_deref()
            .is_some_and(|key| key.starts_with("steam:package:"))
        && item.is_dlc
    {
        return Ok((previous.campaign_id.clone(), false));
    }
    if let Some(id) = steam_packages::direct_match(transaction, item)? {
        write_member(transaction, item, &id)?;
        return Ok((id, false));
    }
    let resolved: Option<String> = transaction
        .query_row(
            "SELECT resolved_url FROM redirect_cache WHERE original_url=?1",
            [&item.url],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let epic_product =
        epic::is_listing(item) && resolved.as_deref().and_then(epic::product_slug).is_some();
    let steam_product = item.source == GiveawaySource::GamerPower
        && resolved
            .as_deref()
            .and_then(crate::steam_store_app_id)
            .is_some();
    let effective_url = if item.source == GiveawaySource::SteamNews {
        // A Steam News card always opens the app verified by Steam. Cached
        // redirects from a different feed cannot identify a price transition.
        &item.url
    } else if epic_product || steam_product || item.mobile_platforms.is_mobile() {
        // A product link corroborates a listing while its opening link stays
        // with the aggregator until the store confirms the giveaway.
        &item.url
    } else {
        resolved.as_deref().unwrap_or(&item.url)
    };
    let mut identity = official
        .or_else(|| steam::identity(item))
        .or_else(|| epic::identity(item))
        .or_else(|| identify_campaign(item.source, &item.source_id, effective_url));
    // A GamerPower article slug can be used again for another GOG giveaway.
    // Preserve existing IDs, but never use a shared article as period evidence.
    if gog::is_listing(item) {
        if let Some(previous) = &previous
            && previous
                .identity
                .as_deref()
                .is_some_and(|id| id.starts_with("pair:gog:"))
            && same_listing_url(item, &previous.url)
        {
            write_member(transaction, item, &previous.campaign_id)?;
            return Ok((previous.campaign_id.clone(), false));
        }
        if item.source == GiveawaySource::GamerPower
            && let Some(offer) = &mut identity
            && offer.origin_source == Some(item.source)
        {
            offer.key = format!("gog:post:{tracking}");
        }
    }
    // A single promotional URL can advertise separate PC, DLC and phone licenses.
    if item.is_dlc
        && let Some(offer) = &mut identity
    {
        offer.key.insert_str(0, "dlc:");
    }
    if item.mobile_platforms.is_mobile()
        && let Some(offer) = &mut identity
    {
        offer.key.insert_str(0, "mobile:");
    }
    if steam::is_listing(item) {
        // A FreeSteamKeys post can link to the GamerPower article itself.
        // Keep that exact wrapper identity across either order of arrival.
        if item.source == GiveawaySource::GamerPower
            && crate::fanatical_game_slug(effective_url).is_some()
        {
            identity = crate::known_destination(&item.url);
        } else if item.source == GiveawaySource::FreeSteamKeys
            && let Some(wrapper) = &identity
            && wrapper.origin_source == Some(GiveawaySource::GamerPower)
            && let Some(offer) = fanatical::wrapper_identity(transaction, &wrapper.key)?
        {
            identity = Some(offer);
        }
    }
    let mut existing = previous.as_ref().map(|row| row.campaign_id.clone());
    let mut previous_identity = previous.as_ref().and_then(|row| row.identity.clone());
    if let Some(previous) = &previous {
        if epic::is_listing(item)
            && same_listing_url(item, &previous.url)
            && super::epic_fallback::visible(transaction, &tracking)?
        {
            // A second reporting site has its own wrapper identity. It must
            // not detach from an already merged card on the next poll.
            write_member(transaction, item, &previous.campaign_id)?;
            return Ok((previous.campaign_id.clone(), false));
        }
        // A provisional pair belongs to these two posts only. Refreshing a
        // wrapper must not replace the canonical product URL or offer ID.
        let paired = previous
            .identity
            .as_deref()
            .is_some_and(|key| key.starts_with("pair:"));
        if epic::history::retains(
            previous.identity.as_deref(),
            item,
            &previous.url,
            resolved.as_deref(),
        ) {
            write_member(transaction, item, &previous.campaign_id)?;
            return Ok((previous.campaign_id.clone(), false));
        }
        if paired
            && (steam::is_listing(item) || (item.is_dlc && item.store == GameStore::Steam))
            && (pairs::same_product(&item.url, resolved.as_deref(), &previous.canonical_url)
                || (previous.url == item.url && resolved.is_none()))
        {
            write_member(transaction, item, &previous.campaign_id)?;
            return Ok((previous.campaign_id.clone(), false));
        }
        let attached_to_fanatical = previous
            .identity
            .as_deref()
            .is_some_and(|key| key.starts_with("fanatical:"))
            && item.source != GiveawaySource::Fanatical;
        if attached_to_fanatical
            && steam::is_listing(item)
            && (crate::fanatical_game_slug(effective_url).is_some_and(|slug| {
                crate::fanatical_game_slug(&previous.canonical_url).as_ref() == Some(&slug)
            }) || (previous.url == item.url && resolved.is_none())
                || identity
                    .as_ref()
                    .is_some_and(|offer| Some(&offer.key) == previous.identity.as_ref()))
        {
            write_member(transaction, item, &previous.campaign_id)?;
            return Ok((previous.campaign_id.clone(), false));
        }
        let attached_to_steam = previous.origin.as_deref() == Some("steamDb")
            && matches!(
                item.source,
                GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower
            );
        if attached_to_steam
            && steam::is_listing(item)
            && steam::listing_app(&item.url, resolved.as_deref())
                .is_some_and(|app| crate::steam_store_app_id(&previous.canonical_url) == Some(app))
        {
            write_member(transaction, item, &previous.campaign_id)?;
            return Ok((previous.campaign_id.clone(), false));
        }
        let attached_to_epic = previous.origin.as_deref() == Some("epicGamesStore")
            && item.source != GiveawaySource::EpicGamesStore;
        if attached_to_epic
            && (epic::retains_attachment(
                item,
                &previous.url,
                &previous.title,
                resolved.as_deref(),
                &previous.canonical_url,
            ) || (item.source == GiveawaySource::FreeSteamKeys
                && identity
                    .as_ref()
                    .map(|value| epic::has_wrapper(transaction, &tracking, &value.key))
                    .transpose()?
                    .unwrap_or(false)))
        {
            write_member(transaction, item, &previous.campaign_id)?;
            epic::remember_listing_wrapper(transaction, item)?;
            return Ok((previous.campaign_id.clone(), false));
        }
        let retargeted = previous
            .identity
            .as_ref()
            .zip(identity.as_ref())
            .is_some_and(|(previous, next)| {
                // The GamerPower API ID identifies the offer even when its slug changes.
                item.source != GiveawaySource::GamerPower
                    && !previous.starts_with("local:")
                    && previous != &next.key
            });
        if paired || attached_to_epic || attached_to_steam || attached_to_fanatical || retargeted {
            // A publisher may edit an old post to point at another campaign. This
            // is evidence of reassignment, never evidence that two confirmed IDs
            // are equal. Keep historical attribution/activation UUIDs on the old
            // campaign and move only the current source membership.
            archive_member(transaction, item, &previous.campaign_id)?;
            existing = None;
            previous_identity = None;
        }
    }
    if item.source == GiveawaySource::FreeSteamKeys
        && let Some(identity) = &identity
        && let Some(epic_id) = epic::wrapper_campaign(transaction, &identity.key)?
    {
        let campaign_id = if let Some(existing) = existing
            && existing != epic_id
        {
            epic::merge_wrapper(transaction, &existing, &epic_id)?
        } else {
            epic_id
        };
        write_member(transaction, item, &campaign_id)?;
        epic::remember_wrapper(transaction, &tracking, &identity.key)?;
        return Ok((campaign_id, false));
    }
    let key = identity
        .as_ref()
        .map(|value| value.key.clone())
        .or(previous_identity)
        .unwrap_or_else(|| format!("local:{tracking}"));
    let matched: Option<String> = transaction
        .query_row(
            "SELECT id FROM campaigns WHERE identity=?1",
            [&key],
            |row| row.get(0),
        )
        .optional()?;
    let newly_created = existing.is_none() && matched.is_none();
    let campaign_id = match (existing, matched) {
        (Some(existing), Some(matched)) if existing != matched => {
            merge(transaction, &existing, &matched)?
        }
        (Some(existing), _) => existing,
        (_, Some(matched)) => matched,
        _ => {
            let id = uuid::Uuid::new_v4().to_string();
            transaction.execute(
                "INSERT INTO campaigns(id,identity,title,url,kind,store) VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    id,
                    key,
                    item.title,
                    item.url,
                    item.kind.storage_name(),
                    item.store.storage_name()
                ],
            )?;
            id
        }
    };
    transaction.execute(
        "UPDATE campaigns SET identity=?1 WHERE id=?2",
        params![key, campaign_id],
    )?;
    // Missing Games for Farm details or a missing mobile storefront on a
    // later poll must not erase an existing label or bypass its store filter.
    let retained;
    let item = if !newly_created
        && item.store == GameStore::Unknown
        && (item.mobile_platforms.is_mobile()
            || (item.source == GiveawaySource::GamesForFarm
                && !item.is_hidden_games_for_farm_adult()))
    {
        let store = transaction.query_row(
            "SELECT store FROM campaigns WHERE id=?1",
            [&campaign_id],
            |row| row.get::<_, String>(0),
        )?;
        retained = GiveawayItem {
            store: GameStore::from_storage_name(&store),
            ..item.clone()
        };
        &retained
    } else {
        item
    };
    write_member(transaction, item, &campaign_id)?;
    let origin_source = identity.as_ref().and_then(|value| value.origin_source);
    let origin_name = identity
        .as_ref()
        .and_then(|value| value.origin_name.clone());
    let url = identity
        .as_ref()
        .map(|value| value.url.as_str())
        .unwrap_or(effective_url);
    let direct = origin_source == Some(item.source)
        || (origin_source.is_none() && item.source != GiveawaySource::FreeSteamKeys);
    // Only store-verified connectors place a UTC deadline in details.
    let expires_at = match item.source {
        GiveawaySource::EpicGamesStore => item.details.as_deref(),
        GiveawaySource::SteamDb | GiveawaySource::Fanatical if identity.is_some() => {
            item.details.as_deref()
        }
        _ => None,
    };
    transaction.execute(
        "UPDATE campaigns SET
             url=CASE WHEN ?2='gamerPower' AND NOT ?4 AND direct_metadata=1 THEN url
                      WHEN ?9 OR origin_name IS NULL THEN ?1 ELSE url END,
             origin_source=CASE WHEN ?9 THEN ?2 ELSE origin_source END,
             origin_name=CASE WHEN ?9 THEN ?3 ELSE origin_name END,
             title=CASE WHEN ?4 OR direct_metadata=0 THEN ?5 ELSE title END,
             kind=CASE WHEN ?4 OR direct_metadata=0 THEN ?6 ELSE kind END,
             store=CASE WHEN ?4 OR direct_metadata=0 THEN ?7 ELSE store END,
             direct_metadata=MAX(direct_metadata,?4),
             expires_at_utc=COALESCE(?10,expires_at_utc)
         WHERE id=?8",
        params![
            url,
            origin_source.map(GiveawaySource::storage_name),
            origin_name,
            direct,
            titles::display_title(item),
            item.kind.storage_name(),
            item.store.storage_name(),
            campaign_id,
            identity.is_some(),
            expires_at
        ],
    )?;
    synchronize(transaction, &campaign_id)?;
    Ok((campaign_id, newly_created))
}

fn archive_member(
    transaction: &Transaction<'_>,
    item: &GiveawayItem,
    previous_campaign: &str,
) -> Result<(String, String), StorageError> {
    let archived_source_id = format!("archived:{}:{previous_campaign}", item.source_id);
    let archived_tracking = format!("{}:{archived_source_id}", item.source.tracking_prefix());
    transaction.execute(
        "INSERT OR IGNORE INTO campaign_members(tracking_key,campaign_id,source,source_id,url,title,kind,store,mobile_platforms,is_dlc)
         SELECT ?1,m.campaign_id,m.source,?2,c.url,m.title,m.kind,m.store,m.mobile_platforms,m.is_dlc
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id WHERE m.tracking_key=?3",
        params![archived_tracking, archived_source_id, item.tracking_key()],
    )?;
    transaction.execute(
        "DELETE FROM campaign_members WHERE tracking_key=?1",
        [item.tracking_key()],
    )?;
    Ok((archived_tracking, archived_source_id))
}

pub(super) fn write_member(
    transaction: &Transaction<'_>,
    item: &GiveawayItem,
    campaign_id: &str,
) -> Result<(), StorageError> {
    transaction.execute(
        "INSERT INTO campaign_members(tracking_key,campaign_id,source,source_id,url,title,kind,store,mobile_platforms,is_dlc)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
         ON CONFLICT(tracking_key) DO UPDATE SET campaign_id=excluded.campaign_id,url=excluded.url,
            title=excluded.title,kind=excluded.kind,store=excluded.store,is_dlc=excluded.is_dlc,
            mobile_platforms=CASE
                WHEN excluded.mobile_platforms='mobile' AND campaign_members.mobile_platforms!='none'
                    THEN campaign_members.mobile_platforms
                ELSE excluded.mobile_platforms END",
        params![item.tracking_key(),campaign_id,item.source.storage_name(),item.source_id,item.url,item.title,item.kind.storage_name(),item.store.storage_name(),item.mobile_platforms.storage_name(),item.is_dlc],
    )?;
    Ok(())
}

fn anchor_rank(transaction: &Transaction<'_>, id: &str) -> Result<Option<i64>, StorageError> {
    Ok(transaction.query_row("SELECT h.rowid FROM campaigns c JOIN notification_history h ON h.id=c.anchor_history_id WHERE c.id=?1",[id],|row|row.get(0)).optional()?)
}

pub(super) fn merge(
    transaction: &Transaction<'_>,
    first: &str,
    second: &str,
) -> Result<String, StorageError> {
    let first_rank = anchor_rank(transaction, first)?;
    let second_rank = anchor_rank(transaction, second)?;
    let (keep, remove) =
        if second_rank.is_some() && (first_rank.is_none() || second_rank < first_rank) {
            (second, first)
        } else {
            (first, second)
        };
    // Prefer already collected metadata from the actual origin, independently
    // from the source settings and from the UUID chosen as the stable anchor.
    transaction.execute("UPDATE campaigns SET
        title=CASE WHEN direct_metadata=0 AND (SELECT direct_metadata FROM campaigns WHERE id=?2)=1 THEN (SELECT title FROM campaigns WHERE id=?2) ELSE title END,
        kind=CASE WHEN direct_metadata=0 AND (SELECT direct_metadata FROM campaigns WHERE id=?2)=1 THEN (SELECT kind FROM campaigns WHERE id=?2) ELSE kind END,
        store=CASE WHEN direct_metadata=0 AND (SELECT direct_metadata FROM campaigns WHERE id=?2)=1 THEN (SELECT store FROM campaigns WHERE id=?2) ELSE store END,
        direct_metadata=MAX(direct_metadata,(SELECT direct_metadata FROM campaigns WHERE id=?2)),
        expires_at_utc=COALESCE(expires_at_utc,(SELECT expires_at_utc FROM campaigns WHERE id=?2)),
        anchor_history_id=COALESCE(anchor_history_id,(SELECT anchor_history_id FROM campaigns WHERE id=?2)) WHERE id=?1",params![keep,remove])?;
    transaction.execute(
        "UPDATE campaign_members SET campaign_id=?1 WHERE campaign_id=?2",
        params![keep, remove],
    )?;
    transaction.execute(
        "UPDATE notification_campaigns SET campaign_id=?1 WHERE campaign_id=?2",
        params![keep, remove],
    )?;
    transaction.execute("DELETE FROM campaigns WHERE id=?1", [remove])?;
    synchronize(transaction, keep)?;
    Ok(keep.to_owned())
}

/// Keep aliases' state synchronized, so old OS activations/read IDs and pending
/// delivery rechecks observe the same earliest read and successful delivery.
pub(super) fn synchronize(transaction: &Transaction<'_>, id: &str) -> Result<(), StorageError> {
    transaction.execute(
        "UPDATE notification_history SET
          read_at_utc=(SELECT MIN(h.read_at_utc) FROM notification_history h JOIN notification_campaigns n ON n.notification_id=h.id WHERE n.campaign_id=?1),
          delivery_state=CASE WHEN EXISTS(SELECT 1 FROM notification_history h JOIN notification_campaigns n ON n.notification_id=h.id WHERE n.campaign_id=?1 AND h.delivery_state='delivered') THEN 'delivered' ELSE delivery_state END,
          title=(SELECT title FROM campaigns WHERE id=?1),url=(SELECT url FROM campaigns WHERE id=?1),
          kind=(SELECT kind FROM campaigns WHERE id=?1),store=(SELECT store FROM campaigns WHERE id=?1)
         WHERE id IN(SELECT notification_id FROM notification_campaigns WHERE campaign_id=?1)", [id])?;
    Ok(())
}

pub(super) fn enrich(
    connection: &Connection,
    mut record: NotificationRecord,
) -> Result<NotificationRecord, StorageError> {
    // Historical records and pending toasts can outlive a campaign's last
    // appearance in the feed. Keep their original IDs and open the current URL.
    if record.url == "http://zeros.group/free/" {
        record.url = ZEROS_FEED_URL.to_owned();
    } else if let Ok(url) = Url::parse(&record.url)
        && let Some(url) = canonical_legacy_games_for_farm_url(&url)
    {
        record.url = url.into();
    }
    let campaign = connection
        .query_row(
            "SELECT c.id,c.origin_source,c.origin_name,c.expires_at_utc,p.claim_page_title,
                EXISTS (
                    SELECT 1 FROM gog_banner b JOIN campaign_members m ON m.campaign_id=c.id
                    JOIN gog_offers o ON o.tracking_key=m.tracking_key
                    WHERE c.identity='pair:gog:' || b.slug || ':' || c.id
                    AND o.product_id=b.product_id AND o.slug=b.slug AND o.expires_at_utc=b.expires_at_utc
                    AND b.expires_at_utc=c.expires_at_utc AND julianday(b.expires_at_utc)>julianday('now')
                ) FROM campaigns c
         LEFT JOIN steam_package_offers p ON p.campaign_id=c.id
         JOIN notification_campaigns n ON n.campaign_id=c.id WHERE n.notification_id=?1",
            [&record.id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get::<_, bool>(5)?,
                ))
            },
        )
        .optional()?;
    if let Some((id, source, name, expires_at, claim_page_title, active_gog)) = campaign {
        if active_gog {
            record.url = "https://www.gog.com/en#giveaway".to_owned();
        }
        record.campaign_id = Some(id.clone());
        record.origin_source = source.as_deref().and_then(parse_source);
        record.origin_name = name;
        record.expires_at_utc = expires_at;
        record.claim_page_title = claim_page_title;
        if record.store == GameStore::EpicGames
            && record.origin_source != Some(GiveawaySource::EpicGamesStore)
        {
            super::epic_fallback::enrich(connection, &id, &mut record)?;
        }
        if record.source == GiveawaySource::SteamNews.storage_name() {
            // A confirmed change stops delivery and starts retention. Its
            // observation time is not a deadline the user could have relied on.
            record.expires_at_utc = None;
            record.steam_news = super::steam_news::details(connection, &id)?;
        }
        let mut statement = connection.prepare(
            "SELECT DISTINCT source,mobile_platforms,is_dlc FROM campaign_members WHERE campaign_id=?1",
        )?;
        let sources = statement
            .query_map([&id], |row| {
                let mobile = MobilePlatforms::from_storage_name(&row.get::<_, String>(1)?);
                record.is_dlc |= record.claim_page_title.is_none() && row.get::<_, bool>(2)?;
                record.mobile_platforms = match (record.mobile_platforms, mobile) {
                    (MobilePlatforms::None | MobilePlatforms::Mobile, value) => value,
                    (_, MobilePlatforms::Both) => MobilePlatforms::Both,
                    (MobilePlatforms::Ios, MobilePlatforms::Android)
                    | (MobilePlatforms::Android, MobilePlatforms::Ios) => MobilePlatforms::Both,
                    (known, _) => known,
                };
                row.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        record.detected_sources = GiveawaySource::ALL
            .into_iter()
            .filter(|source| sources.iter().any(|name| name == source.storage_name()))
            .collect();
    }
    Ok(record)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectCacheEntry {
    pub url: Option<String>,
    pub retry_after_utc: Option<String>,
}

impl super::Database {
    pub fn cached_redirect(
        &self,
        original_url: &str,
    ) -> Result<Option<RedirectCacheEntry>, StorageError> {
        Ok(self
            .connection
            .query_row(
                "SELECT resolved_url,retry_after_utc FROM redirect_cache WHERE original_url=?1",
                [original_url],
                |row| {
                    Ok(RedirectCacheEntry {
                        url: row.get(0)?,
                        retry_after_utc: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }
    pub fn cache_redirect(
        &self,
        original_url: &str,
        resolved_url: Option<&str>,
        retry_after_utc: Option<&str>,
    ) -> Result<(), StorageError> {
        // Independent feed lookups may finish out of order. Keep the first
        // confirmed destination until the source publishes a different input
        // URL, which uses a separate cache key.
        self.connection.execute(
            "INSERT INTO redirect_cache(original_url,resolved_url,retry_after_utc,updated_at_utc)
             VALUES(?1,?2,CASE WHEN ?2 IS NULL THEN ?3 ELSE NULL END,?4)
             ON CONFLICT(original_url) DO UPDATE SET
               resolved_url=COALESCE(redirect_cache.resolved_url,excluded.resolved_url),
               retry_after_utc=CASE WHEN COALESCE(excluded.resolved_url,redirect_cache.resolved_url) IS NULL
                   THEN excluded.retry_after_utc ELSE NULL END,
               updated_at_utc=excluded.updated_at_utc",
            params![original_url,resolved_url,retry_after_utc,now_utc()?],
        )?;
        Ok(())
    }

    /// Record a freshly verified Epic product link for reconciliation. This
    /// also replaces old wrapper self-mappings made by the redirect resolver.
    pub fn cache_epic_product_link(
        &self,
        original_url: &str,
        product_url: &str,
    ) -> Result<(), StorageError> {
        if original_url == product_url || epic::product_slug(product_url).is_none() {
            return Ok(());
        }
        self.connection.execute(
            "INSERT INTO redirect_cache(original_url,resolved_url,retry_after_utc,updated_at_utc)
             VALUES(?1,?2,NULL,?3) ON CONFLICT(original_url) DO UPDATE SET
               resolved_url=excluded.resolved_url,retry_after_utc=NULL,
               updated_at_utc=excluded.updated_at_utc
             WHERE redirect_cache.resolved_url IS NOT excluded.resolved_url",
            params![original_url, product_url, now_utc()?],
        )?;
        Ok(())
    }
    pub fn pending_redirects(&self, limit: usize) -> Result<Vec<String>, StorageError> {
        let mut statement=self.connection.prepare("SELECT DISTINCT m.url FROM campaign_members m LEFT JOIN redirect_cache r ON r.original_url=m.url
            JOIN settings s ON s.id=1
            WHERE s.steam_notifications_enabled AND (
                 (m.source='freeSteamKeys' AND s.free_steam_keys_enabled AND m.url LIKE '%freesteamkeys.com/open/%')
                OR (m.source='gamerPower' AND s.gamer_power_enabled AND m.store='steam' AND m.kind='giveaway'
                    AND m.mobile_platforms='none' AND m.url LIKE '%gamerpower.com/open/%'))
              AND r.resolved_url IS NULL AND (r.retry_after_utc IS NULL OR r.retry_after_utc<=?1)
            ORDER BY m.rowid DESC LIMIT ?2")?;
        Ok(statement
            .query_map(
                params![now_utc()?, i64::try_from(limit).unwrap_or(i64::MAX)],
                |row| row.get(0),
            )?
            .collect::<Result<Vec<_>, _>>()?)
    }
    pub fn apply_resolved_url(
        &mut self,
        original_url: &str,
        resolved_url: &str,
    ) -> Result<(), StorageError> {
        let steam_db_enabled = self.settings()?.allows_source(GiveawaySource::SteamDb);
        let observed_at = now_utc()?;
        let transaction = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        transaction.execute("INSERT INTO redirect_cache(original_url,resolved_url,retry_after_utc,updated_at_utc) VALUES(?1,?2,NULL,?3) ON CONFLICT(original_url) DO UPDATE SET resolved_url=COALESCE(redirect_cache.resolved_url,excluded.resolved_url),retry_after_utc=NULL,updated_at_utc=excluded.updated_at_utc",params![original_url,resolved_url,now_utc()?])?;
        let members = {
            let mut statement = transaction.prepare(
                "SELECT source,source_id,title,kind,store,mobile_platforms,is_dlc FROM campaign_members WHERE url=?1",
            )?;
            statement
                .query_map([original_url], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, bool>(6)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        for (source, source_id, title, kind, store, mobile, is_dlc) in members {
            if let Some(source) = parse_source(&source) {
                let item = GiveawayItem {
                    source,
                    source_id,
                    title,
                    url: original_url.to_owned(),
                    kind: if kind == "raffle" {
                        GiveawayKind::Raffle
                    } else {
                        GiveawayKind::Giveaway
                    },
                    store: GameStore::from_storage_name(&store),
                    mobile_platforms: MobilePlatforms::from_storage_name(&mobile),
                    is_dlc,
                    details: None,
                };
                upsert_member(&transaction, &item)?;
                if item.is_dlc && item.store == GameStore::Steam {
                    pairs::reconcile(&transaction, &item.tracking_key(), pairs::Check::History)?;
                }
                if steam::is_listing(&item) {
                    if steam_db_enabled {
                        steam::reconcile_listing(&transaction, &item.tracking_key(), &observed_at)?;
                    }
                    fanatical::reconcile(&transaction, &item.tracking_key(), &observed_at)?;
                    pairs::reconcile(&transaction, &item.tracking_key(), pairs::Check::History)?;
                }
            }
        }
        transaction.commit()?;
        Ok(())
    }
}
