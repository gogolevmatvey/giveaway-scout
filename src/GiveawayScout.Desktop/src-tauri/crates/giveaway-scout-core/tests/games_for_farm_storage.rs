use std::collections::HashMap;

use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
};
use rusqlite::Connection;

const SOURCE: GiveawaySource = GiveawaySource::GamesForFarm;
const GAME: &str = "https://give.gamesforfarm.com/game?n=206";
const RAFFLE: &str = "https://give.gamesforfarm.com/raffle?n=206";

fn item(url: &str) -> GiveawayItem {
    GiveawayItem {
        source: SOURCE,
        source_id: url.into(),
        url: url.into(),
        title: "Catch the Turtle".into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Unknown,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

#[test]
fn v25_history_is_updated_in_place_only_after_confirmation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    db.update_settings(&settings).unwrap();

    let mut items = [
        item("https://freeanywhere.net/game?n=00206&from=scout"),
        item(RAFFLE),
    ];
    items[1].kind = GiveawayKind::Raffle;
    items[1].store = GameStore::Gog;
    db.process_discovered_items(&items, &[SOURCE]).unwrap();
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 2);
    db.record_notification_delivered(&history[0].id).unwrap();
    db.mark_notification_read(&history[0].id).unwrap();
    db.record_notification_delivery_failure(&history[1].id, "fixture")
        .unwrap();
    let mut expected = db.notifications().unwrap();
    drop(db);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP TABLE games_for_farm_pages;
             DELETE FROM schema_migrations WHERE version=26;",
        )
        .unwrap();

    let mut db = Database::open(&path).unwrap();
    assert_eq!(db.notifications().unwrap(), expected);
    assert!(db.games_for_farm_stores().unwrap().is_empty());
    assert_eq!(db.games_for_farm_history_pages().unwrap(), [GAME]);
    items[1].store = GameStore::Unknown;
    assert!(
        db.process_discovered_items(&items, &[SOURCE])
            .unwrap()
            .new_items
            .is_empty()
    );
    assert_eq!(db.notifications().unwrap(), expected);
    assert!(db.games_for_farm_stores().unwrap().is_empty());

    let confirmed = HashMap::from([
        (GAME.to_owned(), GameStore::Steam),
        (RAFFLE.to_owned(), GameStore::EpicGames),
    ]);
    db.apply_games_for_farm_stores(&confirmed).unwrap();
    expected[0].store = GameStore::Steam;
    expected[1].store = GameStore::EpicGames;
    assert_eq!(db.notifications().unwrap(), expected);
    assert!(db.games_for_farm_history_pages().unwrap().is_empty());
    assert_eq!(db.pending_notifications().unwrap(), [expected[1].clone()]);
    settings.epic_games_notifications_enabled = false;
    db.update_settings(&settings).unwrap();
    expected[1].delivery_state = "suppressed".into();
    assert!(db.pending_notifications().unwrap().is_empty());
    db.apply_games_for_farm_stores(&HashMap::from([(GAME.to_owned(), GameStore::Unknown)]))
        .unwrap();
    drop(db);

    let db = Database::open(&path).unwrap();
    assert_eq!(db.games_for_farm_stores().unwrap(), confirmed);
    assert_eq!(db.notifications().unwrap(), expected);
    let connection = Connection::open(&path).unwrap();
    for record in expected {
        let stores: (String, String) = connection
            .query_row(
                "SELECT m.store,c.store FROM campaign_members m
                 JOIN campaigns c ON c.id=m.campaign_id WHERE m.tracking_key=?1",
                [record.tracking_key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(stores.0, record.store.storage_name());
        assert_eq!(stores.1, record.store.storage_name());
    }
}

#[test]
fn history_retries_rotate_across_restarts_and_reset_with_giveaway_data() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    db.process_discovered_items(&[item("https://give.gamesforfarm.com/game?n=1")], &[SOURCE])
        .unwrap();
    let mut raffle = item(RAFFLE);
    raffle.kind = GiveawayKind::Raffle;
    let mut hidden = item("https://give.gamesforfarm.com/");
    hidden.source_id = "hidden18:giveaway:4335910".into();
    let untrusted = "https://example.org/game?n=206";
    db.process_discovered_items(&[item(GAME), raffle, hidden, item(untrusted)], &[SOURCE])
        .unwrap();
    assert_eq!(db.games_for_farm_history_pages().unwrap(), [RAFFLE, GAME]);
    db.apply_games_for_farm_stores(&HashMap::from([
        (RAFFLE.to_owned(), GameStore::Unknown),
        (untrusted.to_owned(), GameStore::Steam),
    ]))
    .unwrap();
    drop(db);

    let mut db = Database::open(&path).unwrap();
    assert!(db.games_for_farm_stores().unwrap().is_empty());
    assert_eq!(db.games_for_farm_history_pages().unwrap(), [GAME, RAFFLE]);
    db.apply_games_for_farm_stores(&HashMap::from([(GAME.to_owned(), GameStore::Unknown)]))
        .unwrap();
    assert_eq!(db.games_for_farm_history_pages().unwrap(), [RAFFLE, GAME]);
    db.apply_games_for_farm_stores(&HashMap::from([(GAME.to_owned(), GameStore::Gog)]))
        .unwrap();
    assert_eq!(db.games_for_farm_history_pages().unwrap(), [RAFFLE]);
    assert_eq!(db.games_for_farm_stores().unwrap()[GAME], GameStore::Gog);

    db.clear_giveaway_data().unwrap();
    assert!(db.games_for_farm_stores().unwrap().is_empty());
    assert!(db.games_for_farm_history_pages().unwrap().is_empty());
    let attempts: i64 = Connection::open(&path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM games_for_farm_pages", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(attempts, 0);
}
