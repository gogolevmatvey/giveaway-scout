//! Store switches stop single-store sources but leave mixed feeds running.
//! Keep their resume baselines separate so one store never silences another.

use super::{
    AppSettings, Connection, Database, FeedCoverage, GameStore, GiveawaySource, HashSet,
    StorageError, Transaction, metadata_value, origin_waits, set_metadata,
};

const STORES: [GameStore; 2] = [GameStore::Steam, GameStore::EpicGames];

fn cancel_pending(tx: &Transaction<'_>, store: GameStore) -> Result<(), StorageError> {
    tx.execute(
        "UPDATE notification_history SET delivery_state='suppressed'
         WHERE delivery_state NOT IN ('delivered','suppressed')
           AND (store=?1 OR (store='unknown' AND (
                (?1='steam' AND source IN ('steamDb','steamNews','freeSteamKeys','zeros','fanatical'))
                OR (?1='epicGames' AND source='epicGamesStore'))))",
        [store.storage_name()],
    )?;
    if store == GameStore::Steam {
        // A deferred Fanatical match has no visible history entry yet. Keep
        // its tracked member but discard the hidden alias and its retry.
        tx.execute(
            "DELETE FROM notification_history WHERE id IN (SELECT notification_id FROM fanatical_waits)
             AND NOT EXISTS (SELECT 1 FROM campaigns WHERE anchor_history_id=notification_history.id)",
            [],
        )?;
        tx.execute("DELETE FROM fanatical_waits", [])?;
    }
    Ok(())
}

/// Older clients only paused delivery while a store was off. Apply the same
/// cancellation on upgrade, before any background work can be scheduled.
pub(super) fn cancel_legacy_pending(database: &Database) -> Result<(), StorageError> {
    let settings = database.settings()?;
    if STORES.into_iter().all(|store| settings.allows_store(store)) {
        return Ok(());
    }
    let tx = database.connection.unchecked_transaction()?;
    for store in STORES {
        if !settings.allows_store(store) {
            cancel_pending(&tx, store)?;
        }
    }
    if !settings.steam_notifications_enabled {
        tx.execute("DELETE FROM steam_package_retries", [])?;
    }
    origin_waits::cancel_disabled(&tx, &settings)?;
    tx.commit()?;
    Ok(())
}

fn key(source: GiveawaySource, store: GameStore, coverage: FeedCoverage) -> String {
    let feed = match coverage {
        FeedCoverage::Primary | FeedCoverage::Partial => "primary",
        FeedCoverage::Supplement(_) | FeedCoverage::PartialSupplement(_) => "supplement",
    };
    format!(
        "store.resume.{}.{}.{feed}",
        store.storage_name(),
        source.storage_name()
    )
}

pub(super) fn settings_changed(
    tx: &Transaction<'_>,
    old: &AppSettings,
    new: &AppSettings,
) -> Result<(), StorageError> {
    for store in STORES {
        if old.allows_store(store) == new.allows_store(store) {
            continue;
        }
        // Also cover any formerly unknown records classified while paused.
        cancel_pending(tx, store)?;
        if !new.allows_store(store) {
            continue;
        }
        for source in GiveawaySource::ALL {
            // Steam News starts at the resume timestamp, not with a complete snapshot.
            if source == GiveawaySource::SteamNews
                || !new.allows_source(source)
                || source.exclusive_store().is_some_and(|s| s != store)
            {
                continue;
            }
            set_metadata(tx, &key(source, store, FeedCoverage::Primary), "silent")?;
            if matches!(
                source,
                GiveawaySource::FreeSteamKeys
                    | GiveawaySource::GamerPower
                    | GiveawaySource::EpicGamesStore
            ) {
                set_metadata(
                    tx,
                    &key(source, store, FeedCoverage::Supplement(source)),
                    "silent",
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn pending(
    connection: &Connection,
    source: GiveawaySource,
    store: GameStore,
    coverage: FeedCoverage,
) -> Result<bool, StorageError> {
    Ok(metadata_value(connection, &key(source, store, coverage))?.is_some())
}

/// Consume each marker in the same transaction that records the entire
/// successful feed, even if it is empty. A partial catalogue stays silent.
pub(super) fn resume_baselines(
    tx: &Transaction<'_>,
    settings: &AppSettings,
    successful: &HashSet<GiveawaySource>,
    coverage: FeedCoverage,
) -> Result<Vec<(GiveawaySource, GameStore)>, StorageError> {
    let mut silent = Vec::new();
    for &source in successful {
        if !settings.allows_source(source) {
            continue;
        }
        for store in STORES {
            if settings.allows_store(store) && pending(tx, source, store, coverage)? {
                silent.push((source, store));
                if !matches!(
                    coverage,
                    FeedCoverage::Partial | FeedCoverage::PartialSupplement(_)
                ) {
                    tx.execute(
                        "DELETE FROM app_metadata WHERE key=?1",
                        [key(source, store, coverage)],
                    )?;
                }
            }
        }
    }
    Ok(silent)
}
