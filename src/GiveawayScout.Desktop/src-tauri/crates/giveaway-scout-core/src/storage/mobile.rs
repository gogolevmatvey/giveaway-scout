use std::borrow::Cow;

use rusqlite::{OptionalExtension, Transaction, params};

use super::{StorageError, campaigns};
use crate::{GameStore, GiveawayItem, GiveawayKind, GiveawaySource, MobilePlatforms};

/// v26 stored the shop but not the devices. Only the exact Epic mobile
/// label is useful before the first fresh API response.
pub(super) fn migrate(tx: &Transaction<'_>) -> Result<(), StorageError> {
    let has_column = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('campaign_members') WHERE name='mobile_platforms')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if !has_column {
        tx.execute(
            "ALTER TABLE campaign_members ADD COLUMN mobile_platforms TEXT NOT NULL DEFAULT 'none'
             CHECK (mobile_platforms IN ('none','android','ios','both','mobile'))",
            [],
        )?;
    }
    tx.execute(
        "CREATE TABLE IF NOT EXISTS legacy_gamer_power_devices (
            source_id TEXT PRIMARY KEY,
            tracking_key TEXT NOT NULL UNIQUE REFERENCES campaign_members(tracking_key) ON DELETE CASCADE
        )",
        [],
    )?;
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=27)",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let labelled = {
        let mut stmt = tx.prepare(
            "SELECT tracking_key,source_id,title,url FROM campaign_members
             WHERE source='gamerPower' AND kind='giveaway' AND store='epicGames'
                AND tracking_key='GamerPower:' || source_id AND source_id NOT LIKE 'archived:%'
                AND title LIKE '% (Mobile) Giveaway'",
        )?;
        stmt.query_map([], |row| {
            let item = GiveawayItem {
                source: GiveawaySource::GamerPower,
                source_id: row.get(1)?,
                title: row.get(2)?,
                url: row.get(3)?,
                kind: GiveawayKind::Giveaway,
                store: GameStore::EpicGames,
                mobile_platforms: MobilePlatforms::Mobile,
                is_dlc: false,
                details: None,
            };
            Ok((row.get::<_, String>(0)?, item))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    for (previous, item) in labelled {
        if crate::sources::mobile_title(&item.title).is_some() {
            reclassify(tx, &previous, &item)?;
        }
    }
    // A legacy ID is a single offer of unknown device scope. Its first
    // authoritative refresh corrects that offer, preserving the original UUID.
    tx.execute(
        "INSERT INTO legacy_gamer_power_devices(source_id,tracking_key)
         SELECT source_id,tracking_key FROM campaign_members WHERE source='gamerPower'
            AND kind='giveaway' AND source_id NOT LIKE 'archived:%'",
        [],
    )?;
    suppress_pending(tx)
}

pub(super) fn resolve<'a>(
    tx: &Transaction<'_>,
    item: &'a GiveawayItem,
) -> Result<Cow<'a, GiveawayItem>, StorageError> {
    if item.source != GiveawaySource::GamerPower {
        return Ok(Cow::Borrowed(item));
    }
    if item.mobile_platforms == MobilePlatforms::StoreOnly {
        // A missing list of devices is not evidence that PC has been added.
        let mobile_key = GiveawayItem {
            mobile_platforms: MobilePlatforms::Mobile,
            ..item.clone()
        }
        .tracking_key();
        let known = tx
            .query_row(
                "SELECT mobile_platforms FROM campaign_members
                 WHERE tracking_key=?1 AND url=?2
                   AND NOT EXISTS (SELECT 1 FROM campaign_members WHERE tracking_key=?3)",
                params![mobile_key, item.url, item.tracking_key()],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let mobile_platforms = match known {
            Some(platform) => MobilePlatforms::from_storage_name(&platform),
            None if super::cleanup::retired_mobile_only(tx, &mobile_key, &item.tracking_key())? => {
                MobilePlatforms::Mobile
            }
            None => MobilePlatforms::None,
        };
        return Ok(Cow::Owned(GiveawayItem {
            mobile_platforms,
            ..item.clone()
        }));
    }
    // Legacy profiles could only have game notifications.
    if item.is_dlc {
        return Ok(Cow::Borrowed(item));
    }
    let previous = tx
        .query_row(
            "SELECT tracking_key FROM legacy_gamer_power_devices WHERE source_id=?1",
            [&item.source_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(previous) = previous
        && previous != item.tracking_key()
    {
        reclassify(tx, &previous, item)?;
    }
    Ok(Cow::Borrowed(item))
}

fn reclassify(
    tx: &Transaction<'_>,
    previous: &str,
    item: &GiveawayItem,
) -> Result<(), StorageError> {
    let (campaign, shared) = tx.query_row(
        "SELECT campaign_id,EXISTS(SELECT 1 FROM campaign_members other
             WHERE other.campaign_id=m.campaign_id AND other.tracking_key!=m.tracking_key)
         FROM campaign_members m WHERE tracking_key=?1",
        [previous],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
    )?;
    let tracking = item.tracking_key();
    tx.execute(
        "UPDATE tracked_giveaways SET tracking_key=?1 WHERE tracking_key=?2",
        params![tracking, previous],
    )?;
    // Remove obsolete PC wrapper links. Keep a verified shared PC card and
    // all its activation IDs in place instead of transferring them to mobile.
    tx.execute(
        "DELETE FROM campaign_members WHERE tracking_key=?1",
        [previous],
    )?;
    if !shared {
        campaigns::write_member(tx, item, &campaign)?;
        tx.execute(
            "UPDATE notification_history SET tracking_key=?1,
                delivery_state=CASE WHEN ?3 AND delivery_state!='delivered' AND read_at_utc IS NULL
                    THEN 'suppressed' ELSE delivery_state END
             WHERE tracking_key=?2",
            params![tracking, previous, item.mobile_platforms.is_mobile()],
        )?;
    }
    campaigns::upsert_member(tx, item)?;
    Ok(())
}

/// Turning the filter back on must not deliver old pending or failed alerts.
/// Keep receipts, timestamps and the user's read state intact.
pub(super) fn suppress_pending(tx: &Transaction<'_>) -> Result<(), StorageError> {
    tx.execute(
        "UPDATE notification_history SET delivery_state='suppressed'
         WHERE delivery_state NOT IN ('delivered','suppressed') AND read_at_utc IS NULL AND id IN (
             SELECT n.notification_id FROM notification_campaigns n
             JOIN campaign_members m ON m.campaign_id=n.campaign_id
             WHERE m.mobile_platforms!='none')",
        [],
    )?;
    Ok(())
}
