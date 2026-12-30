use rusqlite::{Transaction, params};
use uuid::Uuid;

use crate::models::{
    GAMES_FOR_FARM_GIVEAWAYS_URL, GameStore, GiveawayItem, GiveawayKind, GiveawaySource,
    HIDDEN_GAMES_FOR_FARM_ID_PREFIX,
};

use super::{StorageError, metadata_value, set_metadata};

const BASELINE_KEY: &str = "games_for_farm_adult_initialized";

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS games_for_farm_adult_seen (
    card_key TEXT PRIMARY KEY,
    missed_checks INTEGER NOT NULL DEFAULT 0 CHECK (missed_checks BETWEEN 0 AND 2)
);
";

pub(super) fn reset(transaction: &Transaction<'_>) -> Result<(), StorageError> {
    transaction.execute("DELETE FROM games_for_farm_adult_seen", [])?;
    transaction.execute("DELETE FROM app_metadata WHERE key=?1", [BASELINE_KEY])?;
    Ok(())
}

pub(super) fn begin_check(transaction: &Transaction<'_>) -> Result<bool, StorageError> {
    let known_baseline = metadata_value(transaction, BASELINE_KEY)?.as_deref() == Some("true");
    transaction.execute(
        "UPDATE games_for_farm_adult_seen SET missed_checks=missed_checks+1",
        [],
    )?;
    Ok(known_baseline)
}

pub(super) fn observe(
    transaction: &Transaction<'_>,
    item: &GiveawayItem,
    notify: bool,
    russian: bool,
) -> Result<Option<GiveawayItem>, StorageError> {
    let Some((kind, app_id)) = item
        .source_id
        .strip_prefix(HIDDEN_GAMES_FOR_FARM_ID_PREFIX)
        .and_then(|id| id.split_once(':'))
    else {
        return Ok(None);
    };
    let Ok(app_id) = app_id.parse::<u32>() else {
        return Ok(None);
    };
    if app_id == 0 || kind != item.kind.storage_name() {
        return Ok(None);
    }
    let card_key = format!("{kind}:{app_id}");
    let new_appearance = transaction.execute(
        "INSERT INTO games_for_farm_adult_seen(card_key) VALUES(?1)
         ON CONFLICT(card_key) DO NOTHING",
        [&card_key],
    )? > 0;
    if !new_appearance {
        transaction.execute(
            "UPDATE games_for_farm_adult_seen SET missed_checks=0 WHERE card_key=?1",
            [&card_key],
        )?;
    }
    Ok((notify && new_appearance).then(|| GiveawayItem {
        source: item.source,
        source_id: format!("{HIDDEN_GAMES_FOR_FARM_ID_PREFIX}{}", Uuid::new_v4()),
        title: item.kind.hidden_games_for_farm_title(russian).to_owned(),
        url: GAMES_FOR_FARM_GIVEAWAYS_URL.to_owned(),
        kind: item.kind,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }))
}

/// Anonymous history IDs deliberately have no link to Steam app IDs. While
/// any hidden card of a kind is present, we cannot prove which ones vanished.
/// A confirmed absence ends that group, so later appearances start afresh.
pub(super) fn refresh_presence(
    transaction: &Transaction<'_>,
    items: &[GiveawayItem],
    observed_at: i64,
) -> Result<(), StorageError> {
    for kind in [GiveawayKind::Giveaway, GiveawayKind::Raffle] {
        if items
            .iter()
            .any(|item| item.kind == kind && item.is_hidden_games_for_farm_adult())
        {
            transaction.execute(
                "UPDATE campaign_members SET last_seen=?1,missing_since=NULL
                 WHERE source=?2 AND kind=?3 AND source_id GLOB ?4 AND absent_at IS NULL",
                params![
                    observed_at,
                    GiveawaySource::GamesForFarm.storage_name(),
                    kind.storage_name(),
                    format!("{HIDDEN_GAMES_FOR_FARM_ID_PREFIX}*"),
                ],
            )?;
        }
    }
    Ok(())
}

pub(super) fn finish_check(transaction: &Transaction<'_>) -> Result<(), StorageError> {
    transaction.execute(
        "DELETE FROM games_for_farm_adult_seen WHERE missed_checks=2",
        [],
    )?;
    set_metadata(transaction, BASELINE_KEY, "true")?;
    Ok(())
}
