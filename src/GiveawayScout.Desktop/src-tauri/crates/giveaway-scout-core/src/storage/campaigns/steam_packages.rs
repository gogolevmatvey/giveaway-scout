//! These are claims made on a DLC page. Keep the original tracking keys even
//! when the package also grants a game, so that later evidence can update the
//! original notification without making it eligible for another delivery.

use rusqlite::{OptionalExtension, Transaction, params};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use super::{archive_member, merge, steam, synchronize, write_member};
use crate::{
    AppSettings, Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    StorageError,
    steam_offers::{PicsPackage, SteamOffer},
    storage::{
        FORCE_SILENT_BASELINE_KEY, TRACKING_INITIALIZED_KEY, metadata_value, set_metadata,
        supplement_baseline_key,
    },
};

const SOURCES: [GiveawaySource; 3] = [
    GiveawaySource::SteamDb,
    GiveawaySource::FreeSteamKeys,
    GiveawaySource::GamerPower,
];
const RETRY_SECONDS: i64 = 15 * 60;
const UNKNOWN_LIFETIME: i64 = 24 * 60 * 60;

pub(in crate::storage) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS steam_package_offers(
    campaign_id TEXT PRIMARY KEY REFERENCES campaigns(id) ON DELETE CASCADE,
    package_id INTEGER NOT NULL,
    started_at INTEGER,
    app_id INTEGER NOT NULL,
    parent_id INTEGER NOT NULL,
    country TEXT NOT NULL,
    claim_page_title TEXT,
    change_number INTEGER,
    appids_json TEXT,
    game_allowed INTEGER NOT NULL,
    UNIQUE(package_id,started_at)
);
CREATE TABLE IF NOT EXISTS steam_package_retries(
    tracking_key TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    country TEXT NOT NULL,
    item_json TEXT NOT NULL,
    game_allowed INTEGER NOT NULL,
    dlc_allowed INTEGER NOT NULL,
    retry_at INTEGER NOT NULL,
    deadline INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_steam_package_retry_at ON steam_package_retries(retry_at);";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamCandidate {
    pub item: GiveawayItem,
    pub offer: Option<SteamOffer>,
    pub package: Option<PicsPackage>,
    pub start: Option<i64>,
    /// None means retry. False without an offer means the page is unavailable.
    pub game: Option<bool>,
}

fn baseline_key(source: GiveawaySource) -> String {
    format!("steam.packages.baseline.{}", source.storage_name())
}

pub(in crate::storage) fn reset(tx: &Transaction<'_>) -> Result<(), StorageError> {
    tx.execute("DELETE FROM steam_package_retries", [])?;
    for source in SOURCES {
        set_metadata(tx, &baseline_key(source), "silent")?;
    }
    set_metadata(
        tx,
        &supplement_baseline_key(GiveawaySource::SteamDb),
        "silent",
    )
}

pub(in crate::storage) fn settings_changed(
    tx: &Transaction<'_>,
    old: &AppSettings,
    new: &AppSettings,
) -> Result<(), StorageError> {
    let initialized = metadata_value(tx, TRACKING_INITIALIZED_KEY)?.as_deref() == Some("true");
    if old.dlc_notifications_enabled != new.dlc_notifications_enabled {
        if !new.dlc_notifications_enabled {
            tx.execute("UPDATE steam_package_retries SET dlc_allowed=0", [])?;
        }
        if initialized {
            set_metadata(
                tx,
                &supplement_baseline_key(GiveawaySource::SteamDb),
                "silent",
            )?;
        }
    }
    let changed = old.steam_country != new.steam_country
        || old.steam_notifications_enabled != new.steam_notifications_enabled;
    let resuming = !old.steam_notifications_enabled && new.steam_notifications_enabled;
    for source in SOURCES {
        if changed || (old.allows_source(source) && !new.allows_source(source)) {
            tx.execute(
                "DELETE FROM steam_package_retries WHERE source=?1",
                [source.storage_name()],
            )?;
            if !changed {
                // A notification remains eligible if any other enabled
                // source has independently confirmed the same campaign.
                let mut stmt = tx.prepare(
                    "SELECT campaign_id FROM steam_package_offers
                     WHERE campaign_id IN (SELECT campaign_id FROM campaign_members WHERE source=?1)
                       AND NOT EXISTS (SELECT 1 FROM campaign_members m
                           WHERE m.campaign_id=steam_package_offers.campaign_id AND (
                               (m.source='steamDb' AND ?2) OR (m.source='freeSteamKeys' AND ?3)
                               OR (m.source='gamerPower' AND ?4)))",
                )?;
                let ids = stmt
                    .query_map(
                        params![
                            source.storage_name(),
                            new.allows_source(GiveawaySource::SteamDb),
                            new.allows_source(GiveawaySource::FreeSteamKeys),
                            new.allows_source(GiveawaySource::GamerPower)
                        ],
                        |row| row.get::<_, String>(0),
                    )?
                    .collect::<Result<Vec<_>, _>>()?;
                for id in ids {
                    suppress(tx, &id)?;
                }
            }
            if initialized || resuming {
                set_metadata(tx, &baseline_key(source), "silent")?;
            }
        }
    }
    if changed {
        tx.execute("UPDATE steam_package_offers SET game_allowed=0", [])?;
        tx.execute(
            "UPDATE notification_history SET delivery_state='suppressed'
           WHERE delivery_state NOT IN ('delivered','suppressed') AND id IN (
             SELECT n.notification_id FROM notification_campaigns n
             JOIN steam_package_offers p ON n.campaign_id=p.campaign_id)",
            [],
        )?;
        if initialized || resuming {
            set_metadata(
                tx,
                &supplement_baseline_key(GiveawaySource::SteamDb),
                "silent",
            )?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Policy {
    game: bool,
    dlc: bool,
}

fn policy(
    tx: &Transaction<'_>,
    settings: &AppSettings,
    source: GiveawaySource,
) -> Result<Policy, StorageError> {
    let initial: Option<String> = tx
        .query_row(
            "SELECT mode FROM source_initial_policy WHERE source=?1",
            [source.storage_name()],
            |r| r.get(0),
        )
        .optional()?;
    let current = initial.as_deref().map_or_else(
        || settings.initial_sync_mode == Some(InitialSyncMode::NotifyCurrent),
        |mode| mode == "notifyCurrent",
    ) && metadata_value(tx, FORCE_SILENT_BASELINE_KEY)?.as_deref() != Some("true");
    let ready = |key: String| -> Result<bool, StorageError> {
        Ok(match metadata_value(tx, &key)?.as_deref() {
            Some("true") => true,
            None => current,
            _ => false,
        })
    };
    let game = ready(baseline_key(source))?;
    Ok(Policy {
        game,
        dlc: game && settings.dlc_notifications_enabled && ready(supplement_baseline_key(source))?,
    })
}

impl Database {
    pub fn next_steam_check(&self) -> Result<Option<i64>, StorageError> {
        Ok(self.connection.query_row(
            "SELECT MIN(retry_at) FROM steam_package_retries WHERE deadline>unixepoch() AND retry_at<deadline",
            [],|r|r.get(0))?)
    }

    pub fn due_steam_checks(&self) -> Result<Vec<GiveawayItem>, StorageError> {
        let mut stmt=self.connection.prepare(
            "SELECT item_json FROM steam_package_retries WHERE retry_at<=unixepoch() AND deadline>unixepoch()
             ORDER BY retry_at, rowid LIMIT 64")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|s| Ok(serde_json::from_str(&s?)?)).collect()
    }

    /// A complete feed initializes only its own discovery policy. A scheduled
    /// retry may complete an existing candidate, never start another one.
    pub fn apply_steam_offers(
        &self,
        source: GiveawaySource,
        country: &str,
        items: &[SteamCandidate],
        complete: bool,
    ) -> Result<Vec<GiveawayItem>, StorageError> {
        if !SOURCES.contains(&source)
            || items.iter().any(|c| {
                c.item.source != source
                    || c.item.store != GameStore::Steam
                    || c.item.kind != GiveawayKind::Giveaway
                    || !c.item.is_dlc
                    || c.item.mobile_platforms.is_mobile()
            })
        {
            return Err(StorageError::InvalidDiscoveryBatch);
        }
        let tx = self.connection.unchecked_transaction()?;
        let settings = self.settings()?;
        if !settings.allows_source(source)
            || !settings.steam_notifications_enabled
            || settings.steam_country.as_deref() != Some(country)
        {
            return Ok(vec![]);
        }
        let now = OffsetDateTime::now_utc();
        let initial = policy(&tx, &settings, source)?;
        let mut published = Vec::new();
        let batch: i64 = tx.query_row(
            "SELECT COALESCE(MAX(discovery_batch),0)+1 FROM notification_history",
            [],
            |r| r.get(0),
        )?;
        for (position, candidate) in items.iter().enumerate() {
            let item = &candidate.item;
            let key = item.tracking_key();
            let pending = tx
                .query_row(
                    "SELECT item_json,game_allowed,dlc_allowed,deadline FROM steam_package_retries
                 WHERE tracking_key=?1 AND country=?2",
                    params![key, country],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            Policy {
                                game: r.get(1)?,
                                dlc: r.get(2)?,
                            },
                            r.get::<_, i64>(3)?,
                        ))
                    },
                )
                .optional()?;
            let saved = serde_json::to_string(item)?;
            if !complete
                && !pending
                    .as_ref()
                    .is_some_and(|(json, _, end)| *json == saved && *end > now.unix_timestamp())
            {
                continue;
            }
            let (rights, until) = pending.map_or(
                (initial, now.unix_timestamp() + UNKNOWN_LIFETIME),
                |(_, rights, until)| {
                    if until <= now.unix_timestamp() && candidate.offer.is_some() {
                        (initial, until)
                    } else {
                        (rights, until)
                    }
                },
            );
            let offer = candidate
                .offer
                .as_ref()
                .filter(|o| o.deadline > now.unix_timestamp());
            if candidate.game == Some(true)
                && offer.is_some_and(|o| {
                    !candidate.package.as_ref().is_some_and(|p| {
                        candidate.start == Some(p.start)
                            && o.verify(p, now.unix_timestamp()) == Some(true)
                    })
                })
            {
                return Err(StorageError::InvalidDiscoveryBatch);
            }
            if crate::storage::cleanup::skip_package(&tx, candidate, now.unix_timestamp())? {
                continue;
            }
            if candidate.game.is_none() && (candidate.offer.is_none() || offer.is_some()) {
                let deadline = offer.map_or(until, |o| o.deadline);
                tx.execute(
                    "INSERT INTO steam_package_retries(tracking_key,source,country,item_json,game_allowed,dlc_allowed,retry_at,deadline)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                     ON CONFLICT(tracking_key) DO UPDATE SET item_json=excluded.item_json,deadline=excluded.deadline,
                         game_allowed=excluded.game_allowed,dlc_allowed=excluded.dlc_allowed,
                         retry_at=CASE WHEN retry_at>unixepoch() THEN MIN(retry_at,excluded.retry_at)
                                       ELSE excluded.retry_at END",
                    params![key,source.storage_name(),country,saved,rights.game,rights.dlc,now.unix_timestamp()+RETRY_SECONDS,deadline])?;
            } else {
                tx.execute(
                    "DELETE FROM steam_package_retries WHERE tracking_key=?1",
                    [&key],
                )?;
                if offer.is_none() {
                    let id=tx.query_row(
                        "SELECT p.campaign_id FROM steam_package_offers p JOIN campaign_members m USING(campaign_id)
                         WHERE m.tracking_key=?1 AND m.url=?2 AND p.country=?3",
                        params![key,item.url,country],|r|r.get::<_,String>(0)).optional()?;
                    if let Some(id) = id {
                        suppress(&tx, &id)?;
                    }
                }
            }
            if let Some(offer) = offer
                && let Some(notification) = apply_offer(
                    &tx,
                    candidate,
                    offer,
                    country,
                    rights,
                    now,
                    (batch, position),
                )?
            {
                published.push(notification);
            }
            if complete {
                crate::storage::cleanup::observe(&tx, [key.as_str()], now.unix_timestamp())?;
            }
        }
        if complete {
            // An unresolved URL still present in the feed retains its first
            // deadline across repeated polls. Drop expired, absent jobs.
            tx.execute(
                "DELETE FROM steam_package_retries WHERE source=?1 AND deadline<=?2 AND retry_at<=?2",
                params![source.storage_name(),now.unix_timestamp()],
            )?;
            set_metadata(&tx, &baseline_key(source), "true")?;
            if source == GiveawaySource::SteamDb && settings.dlc_notifications_enabled {
                set_metadata(&tx, &supplement_baseline_key(source), "true")?;
            }
        }
        tx.commit()?;
        Ok(published)
    }
}

// A definitive rejection invalidates undelivered toasts. Keep the existing
// history, including its read state and the result of a successful delivery.
fn suppress(tx: &Transaction<'_>, id: &str) -> Result<(), StorageError> {
    tx.execute(
        "UPDATE steam_package_offers SET game_allowed=0 WHERE campaign_id=?1",
        [id],
    )?;
    tx.execute(
        "UPDATE notification_history SET delivery_state='suppressed'
         WHERE delivery_state NOT IN ('delivered','suppressed') AND id IN (
             SELECT notification_id FROM notification_campaigns WHERE campaign_id=?1)",
        [id],
    )?;
    Ok(())
}

/// A game announcement may arrive independently of the DLC feed. Its normal
/// SteamDB metadata identifies a package and an end time, but no start time.
/// Only accept an exact match to the currently verified license.
pub(super) fn direct_match(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
) -> Result<Option<String>, StorageError> {
    if item.is_dlc || steam::identity(item).is_none() {
        return Ok(None);
    }
    let Some((parent, package)) = item.source_id.split_once(':') else {
        return Ok(None);
    };
    let id=tx.query_row(
        "SELECT c.id FROM steam_package_offers p JOIN campaigns c ON c.id=p.campaign_id
         JOIN settings s ON s.id=1
         WHERE p.country=s.steam_country AND p.parent_id=?1 AND p.package_id=?2
           AND p.claim_page_title IS NOT NULL AND c.expires_at_utc=?3 AND unixepoch(?3)>unixepoch()",
        params![parent,package,item.details], |r|r.get::<_,String>(0)).optional()?;
    if let Some(id) = &id {
        tx.execute(
            "UPDATE campaigns SET origin_source='steamDb',origin_name='SteamDB' WHERE id=?1",
            [id],
        )?;
    }
    Ok(id)
}

struct Previous {
    id: String,
    start: Option<i64>,
    game_allowed: bool,
    confirmed: bool,
}

fn observed_offer(
    tx: &Transaction<'_>,
    offer: &SteamOffer,
    start: Option<i64>,
    end: &str,
    tracking: &str,
) -> Result<Option<Previous>, StorageError> {
    // Missing PICS metadata permits a provisional same-package, same-deadline
    // match only. An explicit new start always represents another campaign.
    Ok(tx
        .query_row(
            "SELECT c.id,p.started_at,p.game_allowed,p.claim_page_title IS NOT NULL
         FROM steam_package_offers p JOIN campaigns c ON p.campaign_id=c.id
         WHERE p.package_id=?1 AND
              (p.started_at=?2 OR ((p.started_at IS NULL OR ?2 IS NULL) AND (
                  c.expires_at_utc=?3 OR (unixepoch(c.expires_at_utc)>unixepoch() AND
                  EXISTS (SELECT 1 FROM campaign_members m
                          WHERE m.tracking_key=?4 AND m.campaign_id=c.id)))))
         ORDER BY p.started_at IS NULL LIMIT 1",
            params![offer.package_id, start, end, tracking],
            |r| {
                Ok(Previous {
                    id: r.get(0)?,
                    start: r.get(1)?,
                    game_allowed: r.get(2)?,
                    confirmed: r.get(3)?,
                })
            },
        )
        .optional()?)
}

fn existing_listing(
    tx: &Transaction<'_>,
    candidate: &SteamCandidate,
    offer: &SteamOffer,
    now: i64,
) -> Result<Option<String>, StorageError> {
    let item = &candidate.item;
    let tracking = item.tracking_key();
    let previous = tx
        .query_row(
            "SELECT m.campaign_id,p.package_id,p.started_at,unixepoch(c.expires_at_utc)
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         LEFT JOIN steam_package_offers p ON p.campaign_id=m.campaign_id WHERE m.tracking_key=?1",
            [&tracking],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<u32>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((id, package, start, end)) = previous else {
        return Ok(None);
    };
    if package.is_some_and(|p| p != offer.package_id)
        || start
            .zip(candidate.start)
            .map_or_else(|| end.is_some_and(|at| at <= now), |(a, b)| a != b)
    {
        let (archived, source_id) = archive_member(tx, item, &id)?;
        tx.execute(
            "UPDATE tracked_giveaways SET tracking_key=?1,source_id=?2 WHERE tracking_key=?3",
            params![archived, source_id, tracking],
        )?;
        return Ok(None);
    }
    Ok(Some(id))
}

fn apply_offer(
    tx: &Transaction<'_>,
    candidate: &SteamCandidate,
    offer: &SteamOffer,
    country: &str,
    rights: Policy,
    now: OffsetDateTime,
    order: (i64, usize),
) -> Result<Option<GiveawayItem>, StorageError> {
    let item = &candidate.item;
    let tracking = item.tracking_key();
    if offer.package_id == 0
        || offer.app_id == 0
        || offer.parent_id == offer.app_id
        || offer.dlc_title.trim().is_empty()
        || candidate
            .start
            .is_some_and(|t| t <= 0 || t > now.unix_timestamp())
    {
        return Err(StorageError::InvalidDiscoveryBatch);
    }
    let end = OffsetDateTime::from_unix_timestamp(offer.deadline)
        .map_err(|_| StorageError::InvalidDiscoveryBatch)?
        .format(&Rfc3339)?;
    let previous = observed_offer(tx, offer, candidate.start, &end, &tracking)?;
    let known = existing_listing(tx, candidate, offer, now.unix_timestamp())?;
    let start = candidate
        .start
        .or_else(|| previous.as_ref().and_then(|p| p.start));
    let game = candidate.game == Some(true)
        && candidate.start.is_some()
        && offer.parent_id != 0
        && offer
            .parent_title
            .as_deref()
            .is_some_and(|name| !name.trim().is_empty());
    let direct = if game {
        tx.query_row(
            "SELECT id FROM campaigns WHERE identity=?1 AND expires_at_utc=?2",
            params![
                format!("steam:freeToKeep:{}:{}", offer.parent_id, offer.package_id),
                end
            ],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    } else {
        None
    };
    let fresh = previous.is_none() && known.is_none() && direct.is_none();
    let allowed = previous
        .as_ref()
        .map_or(fresh && rights.game, |p| p.game_allowed);
    if !game
        && let Some(previous) = &previous
        && previous.confirmed
    {
        // A temporary loss of evidence must not downgrade an existing game.
        if candidate.game == Some(false) {
            suppress(tx, &previous.id)?;
        }
        write_member(tx, item, &previous.id)?;
        track(tx, item, &now.format(&Rfc3339)?)?;
        return Ok(None);
    }
    let mut existing = previous.as_ref().map(|p| p.id.clone());
    for id in [known, direct].into_iter().flatten() {
        existing = Some(match existing {
            Some(old) if old != id => merge(tx, &old, &id)?,
            _ => id,
        });
    }
    let at = now.format(&Rfc3339)?;
    let url = format!("https://store.steampowered.com/app/{}/", offer.app_id);
    let id = if let Some(id) = existing {
        id
    } else {
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO campaigns(id,title,url,kind,store) VALUES(?1,?2,?3,'giveaway','steam')",
            params![id, offer.dlc_title, url],
        )?;
        id
    };
    write_member(tx, item, &id)?;
    track(tx, item, &at)?;
    if candidate.game.is_some() {
        // Another source can supply proof before this one's scheduled retry.
        tx.execute(
            "DELETE FROM steam_package_retries WHERE tracking_key IN (
                 SELECT tracking_key FROM campaign_members WHERE campaign_id=?1)",
            [&id],
        )?;
    }
    let title = if game {
        offer.parent_title.as_deref().unwrap_or(&offer.dlc_title)
    } else {
        &offer.dlc_title
    };
    let identity = format!(
        "steam:package:{}:{}",
        offer.package_id,
        start.map_or_else(|| format!("pending:{}", offer.deadline), |s| s.to_string())
    );
    let proof = candidate
        .package
        .as_ref()
        .filter(|p| Some(p.start) == start && offer.verify(p, now.unix_timestamp()).is_some());
    let appids = proof
        .map(|p| serde_json::to_string(&p.appids))
        .transpose()?;
    tx.execute(
        "INSERT INTO steam_package_offers(campaign_id,package_id,started_at,app_id,parent_id,country,claim_page_title,game_allowed,change_number,appids_json)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
         ON CONFLICT(campaign_id) DO UPDATE SET started_at=excluded.started_at,app_id=excluded.app_id,
             parent_id=excluded.parent_id,country=excluded.country,claim_page_title=excluded.claim_page_title,
             game_allowed=excluded.game_allowed,
             change_number=COALESCE(excluded.change_number,change_number),
             appids_json=COALESCE(excluded.appids_json,appids_json)",
        params![id,offer.package_id,start,offer.app_id,offer.parent_id,country,game.then_some(&offer.dlc_title),allowed,
                proof.map(|p|p.change_number),appids])?;
    let steam_db: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM campaign_members WHERE campaign_id=?1 AND source='steamDb')",
        [&id],
        |r| r.get(0),
    )?;
    let hidden:bool=tx.query_row(
        "UPDATE campaigns SET identity=?2,title=?3,url=?4,kind='giveaway',store='steam',expires_at_utc=?5,
            origin_source=CASE WHEN ?6 THEN 'steamDb' END,origin_name=CASE WHEN ?6 THEN 'SteamDB' END,
            direct_metadata=1 WHERE id=?1 RETURNING anchor_history_id IS NULL",
        params![id,identity,title,url,end,steam_db], |r|r.get(0))?;
    synchronize(tx, &id)?;
    let notify = if game { allowed } else { fresh && rights.dlc };
    if !hidden || !notify {
        return Ok(None);
    }
    let notification = Uuid::new_v4().to_string();
    tx.execute("INSERT INTO notification_history(id,tracking_key,source,kind,title,url,received_at_utc,delivery_state,delivery_attempts,store,discovery_batch,source_position)
        VALUES(?1,?2,?3,'giveaway',?4,?5,?6,'pending',0,'steam',?7,?8)",
        params![notification,tracking,item.source.storage_name(),title,url,at,order.0,i64::try_from(order.1).map_err(|_| StorageError::InvalidDiscoveryBatch)?])?;
    tx.execute(
        "INSERT INTO notification_campaigns(notification_id,campaign_id) VALUES(?1,?2)",
        params![notification, id],
    )?;
    tx.execute(
        "UPDATE campaigns SET anchor_history_id=?1 WHERE id=?2",
        params![notification, id],
    )?;
    let mut result = item.clone();
    if game {
        result.source_id.insert_str(0, "dlc:");
        result.is_dlc = false;
    }
    result.title = title.to_owned();
    result.url = url;
    result.details = Some(end);
    Ok(Some(result))
}

fn track(tx: &Transaction<'_>, item: &GiveawayItem, at: &str) -> Result<(), StorageError> {
    tx.execute("INSERT INTO tracked_giveaways(tracking_key,source,source_id,title,first_seen_utc)
                VALUES(?1,?2,?3,?4,?5) ON CONFLICT(tracking_key) DO UPDATE SET title=excluded.title",
        params![item.tracking_key(),item.source.storage_name(),item.source_id,item.title,at])?;
    Ok(())
}
