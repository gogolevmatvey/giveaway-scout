use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    NotificationRecord, parse_givee_club,
};
use rusqlite::{Connection, params};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

fn configure(database: &Database) {
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.givee_club_enabled = true;
    settings.gamer_power_enabled = true;
    settings.epic_games_store_enabled = true;
    settings.epic_games_country = Some("US".into());
    database.update_settings(&settings).unwrap();
}

fn givee(id: u32, title: &str, store: GameStore, kind: GiveawayKind) -> GiveawayItem {
    GiveawayItem {
        source: GiveawaySource::GiveeClub,
        source_id: format!("event/{id}"),
        title: title.into(),
        url: format!("https://givee.club/event/{id}"),
        store,
        kind,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn gamer_power(id: u32, title: &str) -> GiveawayItem {
    GiveawayItem {
        source: GiveawaySource::GamerPower,
        source_id: id.to_string(),
        title: title.into(),
        url: format!("https://www.gamerpower.com/open/game-{id}"),
        store: GameStore::Steam,
        kind: GiveawayKind::Giveaway,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn discover(database: &mut Database, item: &GiveawayItem) -> Vec<GiveawayItem> {
    database
        .process_discovered_items(std::slice::from_ref(item), &[item.source])
        .unwrap()
        .new_items
}

fn record_for(database: &Database, item: &GiveawayItem) -> NotificationRecord {
    let key = item.tracking_key();
    database
        .notifications()
        .unwrap()
        .into_iter()
        .find(|record| record.tracking_key.as_deref() == Some(key.as_str()))
        .unwrap_or_else(|| panic!("missing history record for {key}"))
}

#[test]
fn dlc_labels_are_removed_only_from_addons_and_keep_real_title_words() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database);
    let mut settings = database.settings().unwrap();
    settings.dlc_notifications_enabled = true;
    settings.free_steam_keys_enabled = true;
    database.update_settings(&settings).unwrap();
    for (id, raw, expected) in [
        (
            1,
            "Exoprimal: Alienware Decal Steam Key Giveaway",
            "Exoprimal: Alienware Decal",
        ),
        (2, "Gears - The Key (Steam) DLC Giveaway", "Gears: The Key"),
        (
            3,
            "DLC Quest – AW-51 Pack Steam DLC Key Giveaway",
            "DLC Quest: AW-51 Pack",
        ),
        (4, "The Key Giveaway", "The Key"),
        (5, "Outfit DLC (Steam) Giveaway", "Outfit"),
    ] {
        let mut item = gamer_power(id, raw);
        item.is_dlc = true;
        assert_eq!(discover(&mut database, &item)[0].title, expected);
        assert_eq!(record_for(&database, &item).title, expected);
    }
    let mut item = gamer_power(6, "The Messenger – Picnic Panic (DLC)");
    item.source = GiveawaySource::FreeSteamKeys;
    item.url = "https://www.freesteamkeys.com/open/picnic-panic".into();
    item.is_dlc = true;
    assert_eq!(
        discover(&mut database, &item)[0].title,
        "The Messenger: Picnic Panic"
    );
    let game = gamer_power(7, "Drive - The Key");
    assert_eq!(discover(&mut database, &game)[0].title, game.title);
}

#[test]
fn givee_suffixes_are_cleaned_for_discovery_history_and_pending_delivery() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database);
    let items = parse_givee_club(
        r#"
        <a class="event-card" href="/event/1">
          <span class="event-title">Melstorm game Steam cdkeys raffle</span>
          <i class="event-type-icon raffle"></i>
          <i class="event-platform-steam"></i>
        </a>
        <a class="event-card" href="/event/2">
          <span class="event-title">Drunken Goddess Reflux Steam cdkeys raffle</span>
          <i class="event-type-icon raffle"></i>
          <i class="event-platform-steam"></i>
        </a>
        <a class="event-card" href="/event/3">
          <span class="event-title">Skull and Bones Deluxe Edition Epic Games giveaway</span>
          <i class="event-platform-epicgames"></i>
        </a>
        <a class="event-card" href="/event/4">
          <span class="event-title">Call of Juarez: Gunslinger Steam giveaway</span>
          <i class="event-platform-steam"></i>
        </a>
        "#,
    )
    .unwrap();
    let titles = [
        "Melstorm game",
        "Drunken Goddess Reflux",
        "Skull and Bones Deluxe Edition",
        "Call of Juarez: Gunslinger",
    ];
    assert_eq!(items.len(), titles.len());

    let outcome = database
        .process_discovered_items(&items, &[GiveawaySource::GiveeClub])
        .unwrap();
    assert_eq!(outcome.new_items.len(), titles.len());
    assert_eq!(
        database.pending_notifications().unwrap().len(),
        titles.len()
    );
    for (item, expected) in items.iter().zip(titles) {
        let new_item = outcome
            .new_items
            .iter()
            .find(|new_item| new_item.tracking_key() == item.tracking_key())
            .unwrap();
        assert_eq!(new_item.title, expected);
        let record = record_for(&database, item);
        assert_eq!(record.title, expected);
        assert_eq!(record.store, item.store);
        assert_eq!(record.kind, item.kind.storage_name());
        assert_eq!(
            database
                .notification_for_delivery(&record.id)
                .unwrap()
                .unwrap()
                .title,
            expected
        );
    }

    assert!(
        database
            .process_discovered_items(&items, &[GiveawaySource::GiveeClub])
            .unwrap()
            .new_items
            .is_empty()
    );
}

#[test]
fn cleanup_requires_an_eligible_suffix_and_keeps_real_title_text() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database);
    use GameStore::{EpicGames, Steam};
    use GiveawayKind::{Giveaway, Raffle};
    for (id, title, store, kind, expected) in [
        (
            1,
            "SteamWorld Dig sTeAm cDkEyS rAfFlE",
            Steam,
            Raffle,
            "SteamWorld Dig",
        ),
        (2, "Steam Engine", Steam, Giveaway, "Steam Engine"),
        (
            3,
            "Giveaway at Midnight",
            Steam,
            Giveaway,
            "Giveaway at Midnight",
        ),
        (
            4,
            "Game Epic Games giveaway",
            Steam,
            Giveaway,
            "Game Epic Games giveaway",
        ),
        (
            5,
            "Game Steam cdkeys raffle",
            Steam,
            Giveaway,
            "Game Steam cdkeys raffle",
        ),
        (
            6,
            "Steam cdkeys raffle",
            Steam,
            Raffle,
            "Steam cdkeys raffle",
        ),
        (
            7,
            "Game (Epic Games) Giveaway Edition",
            EpicGames,
            Giveaway,
            "Game (Epic Games) Giveaway Edition",
        ),
        (
            8,
            "Game\tEPIC  Games Store Giveaway ",
            EpicGames,
            Giveaway,
            "Game",
        ),
    ] {
        let item = givee(id, title, store, kind);
        let found = discover(&mut database, &item);
        assert_eq!(found.len(), 1, "{title}");
        assert_eq!(found[0].title, expected, "{title}");
    }

    let gamer_power = GiveawayItem {
        source: GiveawaySource::GamerPower,
        source_id: "8".into(),
        title: "GamerPower Game (Epic Games) Giveaway".into(),
        url: "https://www.gamerpower.com/open/sample-epic-giveaway".into(),
        kind: Giveaway,
        store: EpicGames,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    };
    assert_eq!(
        discover(&mut database, &gamer_power)[0].title,
        "GamerPower Game"
    );
}

#[test]
fn gamer_power_steam_key_suffix_is_removed_only_from_steam_giveaway_titles() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database);
    let letter_quest = "Letter Quest: Grimm's Journey Remastered";
    let item = gamer_power(3843, &format!("{letter_quest} Steam Key Giveaway"));
    assert_eq!(discover(&mut database, &item)[0].title, letter_quest);
    let record = record_for(&database, &item);
    assert_eq!(record.title, letter_quest);
    assert_eq!(
        database
            .notification_for_delivery(&record.id)
            .unwrap()
            .unwrap()
            .title,
        letter_quest
    );
    assert!(discover(&mut database, &item).is_empty());

    for (id, title, expected) in [
        (1, "遊戲\tStEaM   KEY  giveaway ", "遊戲"),
        (2, "Steam Key Giveaway", "Steam Key Giveaway"),
        (3, "Steam Key Giveaway II", "Steam Key Giveaway II"),
        (4, "MySteam Key Giveaway", "MySteam Key Giveaway"),
        (5, "Game (Steam) Giveaway", "Game"),
        (6, "Game Steam Key", "Game Steam Key"),
        (10, "Breathedge (Steam) Key Giveaway", "Breathedge"),
        (11, "遊戲\t(sTeAm)   KEY\tgiveAway ", "遊戲"),
        (12, "Vampire Party  (steam)  GIVEAWAY ", "Vampire Party"),
        (13, "(Steam) Key Giveaway", "(Steam) Key Giveaway"),
        (14, "Game(Steam) Key Giveaway", "Game(Steam) Key Giveaway"),
        (15, "(Steam) Key Giveaway II", "(Steam) Key Giveaway II"),
    ] {
        let item = gamer_power(id, title);
        assert_eq!(discover(&mut database, &item)[0].title, expected, "{title}");
        let record = record_for(&database, &item);
        assert_eq!(record.title, expected);
        assert_eq!(
            database
                .notification_for_delivery(&record.id)
                .unwrap()
                .unwrap()
                .title,
            expected
        );
    }
    let unchanged = "Game Steam Key Giveaway";
    for item in [
        GiveawayItem {
            store: GameStore::Gog,
            ..gamer_power(7, unchanged)
        },
        GiveawayItem {
            kind: GiveawayKind::Raffle,
            ..gamer_power(8, unchanged)
        },
        givee(9, unchanged, GameStore::Steam, GiveawayKind::Giveaway),
        GiveawayItem {
            store: GameStore::Gog,
            ..gamer_power(16, "Game (Steam) Key Giveaway")
        },
        GiveawayItem {
            kind: GiveawayKind::Raffle,
            ..gamer_power(17, "Game (Steam) Key Giveaway")
        },
    ] {
        assert_eq!(discover(&mut database, &item)[0].title, item.title);
    }
}

#[test]
fn migrating_v23_cleans_gamer_power_history_without_losing_delivery_or_raw_titles() {
    check_gamer_power_title_migration(24, "Steam Key Giveaway", "steamDb");
}

#[test]
fn migrating_v28_cleans_parenthesized_steam_keys_and_preserves_fanatical_titles() {
    check_gamer_power_title_migration(29, "(Steam) Key Giveaway", "fanatical");
}

fn check_gamer_power_title_migration(version: i64, suffix: &str, origin: &str) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    configure(&database);
    let read = gamer_power(1, &format!("Letter Quest {suffix}"));
    let pending = gamer_power(2, &format!("Breathedge {suffix}"));
    let official = gamer_power(3, &format!("Official Game {suffix}"));
    for item in [&read, &pending, &official] {
        assert_eq!(discover(&mut database, item).len(), 1);
    }
    let id = record_for(&database, &read).id;
    assert!(database.mark_notification_read(&id).unwrap());
    assert!(database.record_notification_delivered(&id).unwrap());
    let counts = database.counts().unwrap();
    let read_record = record_for(&database, &read);
    let pending_record = record_for(&database, &pending);
    assert_eq!(read_record.title, "Letter Quest");
    assert_eq!(pending_record.title, "Breathedge");
    let official_id = record_for(&database, &official).id;
    drop(database);

    // Recreate a profile saved before GamerPower's suffix was recognized.
    let sqlite = Connection::open(&path).unwrap();
    sqlite
        .execute_batch(
            "UPDATE campaigns SET title=(SELECT title FROM campaign_members WHERE campaign_id=campaigns.id);
             UPDATE notification_history SET title=(SELECT title FROM campaigns WHERE anchor_history_id=notification_history.id);",
        )
        .unwrap();
    sqlite
        .execute("DELETE FROM schema_migrations WHERE version=?1", [version])
        .unwrap();
    sqlite
        .execute(
            "UPDATE campaigns SET origin_source=?1 WHERE anchor_history_id=?2",
            params![origin, official_id],
        )
        .unwrap();
    drop(sqlite);

    for _ in 0..2 {
        let database = Database::open(&path).unwrap();
        assert_eq!(database.counts().unwrap(), counts);
        assert_eq!(record_for(&database, &read), read_record);
        assert_eq!(record_for(&database, &pending), pending_record);
        assert_eq!(record_for(&database, &official).title, official.title);
        assert!(database.notification_for_delivery(&id).unwrap().is_none());
        assert_eq!(
            database
                .notification_for_delivery(&pending_record.id)
                .unwrap(),
            Some(pending_record.clone())
        );
    }
    let sqlite = Connection::open(&path).unwrap();
    for item in [&read, &pending] {
        let (member, tracked): (String, String) = sqlite
            .query_row(
                "SELECT m.title,t.title FROM campaign_members m JOIN tracked_giveaways t
                 ON m.tracking_key=t.tracking_key WHERE m.tracking_key=?1",
                [item.tracking_key()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(member, item.title);
        assert_eq!(tracked, item.title);
    }
}

#[test]
fn migrating_a_v22_profile_updates_titles_without_recreating_notifications() {
    const OFFICIAL_TITLE: &str = "Official Game Epic Games giveaway";
    const OFFICIAL_URL: &str = "https://store.epicgames.com/p/official-game";
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    configure(&database);

    let read = givee(
        1,
        "Melstorm game Steam cdkeys raffle",
        GameStore::Steam,
        GiveawayKind::Raffle,
    );
    let pending = givee(
        2,
        "Another Game Epic Games giveaway",
        GameStore::EpicGames,
        GiveawayKind::Giveaway,
    );
    for item in [&read, &pending] {
        assert_eq!(discover(&mut database, item).len(), 1);
    }
    let read_id = record_for(&database, &read).id;
    assert!(database.mark_notification_read(&read_id).unwrap());
    assert!(database.record_notification_delivered(&read_id).unwrap());

    let now = OffsetDateTime::now_utc();
    let official = GiveawayItem {
        source: GiveawaySource::EpicGamesStore,
        source_id: format!(
            "namespace:offer:{}",
            (now - Duration::days(1)).unix_timestamp()
        ),
        title: OFFICIAL_TITLE.into(),
        url: OFFICIAL_URL.into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::EpicGames,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: Some((now + Duration::days(1)).format(&Rfc3339).unwrap()),
    };
    assert_eq!(discover(&mut database, &official)[0].title, OFFICIAL_TITLE);
    let alias = givee(
        3,
        OFFICIAL_TITLE,
        GameStore::EpicGames,
        GiveawayKind::Giveaway,
    );
    database
        .cache_redirect(&alias.url, Some(OFFICIAL_URL), None)
        .unwrap();
    assert!(discover(&mut database, &alias).is_empty());
    assert!(
        record_for(&database, &official)
            .detected_sources
            .contains(&GiveawaySource::GiveeClub)
    );

    let original_counts = database.counts().unwrap();
    let mut expected_read = record_for(&database, &read);
    expected_read.title = "Melstorm game".into();
    let mut expected_pending = record_for(&database, &pending);
    expected_pending.title = "Another Game".into();
    let expected_official = record_for(&database, &official);
    assert_eq!(expected_official.title, OFFICIAL_TITLE);
    drop(database);

    let sqlite = Connection::open(&path).unwrap();
    for (item, record) in [(&read, &expected_read), (&pending, &expected_pending)] {
        sqlite
            .execute(
                "UPDATE campaigns SET title=?1 WHERE anchor_history_id=?2",
                params![item.title, record.id],
            )
            .unwrap();
        sqlite
            .execute(
                "UPDATE notification_history SET title=?1 WHERE id=?2",
                params![item.title, record.id],
            )
            .unwrap();
    }
    sqlite
        .execute("DELETE FROM schema_migrations WHERE version=23", [])
        .unwrap();
    drop(sqlite);

    for _ in 0..2 {
        let database = Database::open(&path).unwrap();
        assert_eq!(database.counts().unwrap(), original_counts);
        for expected in [&expected_read, &expected_pending, &expected_official] {
            assert_eq!(
                database.notification(&expected.id).unwrap().as_ref(),
                Some(expected)
            );
        }
        assert!(
            database
                .notification_for_delivery(&expected_read.id)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            database
                .notification_for_delivery(&expected_pending.id)
                .unwrap(),
            Some(expected_pending.clone())
        );
    }

    let sqlite = Connection::open(&path).unwrap();
    for item in [&read, &pending, &alias] {
        let raw_title: String = sqlite
            .query_row(
                "SELECT title FROM campaign_members WHERE tracking_key=?1",
                [item.tracking_key()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(raw_title, item.title);
    }
}
