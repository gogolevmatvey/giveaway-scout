use GiveawaySource::{GamerPower, GiveeClub};
use giveaway_scout_core::{
    AppSettings, Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    storage::GogOffer,
};
use rusqlite::Connection;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

const GP: &str = "https://www.gamerpower.com/open/memoria-gog-giveaway";
const GIVEE: &str = "https://givee.club/event/1555";
const ARTICLE: &str = "https://www.gamerpower.com/memoria-gog-giveaway";
const BANNER: &str = "https://www.gog.com/en#giveaway";

fn setup(db: &Database) {
    db.update_settings(&AppSettings {
        initial_sync_mode: Some(InitialSyncMode::NotifyCurrent),
        gamer_power_enabled: true,
        givee_club_enabled: true,
        gog_notifications_enabled: true,
        ..Default::default()
    })
    .unwrap();
}

fn post(source: GiveawaySource) -> GiveawayItem {
    let (id, title, url) = if source == GamerPower {
        ("3910", "Memoria (GOG) Giveaway", GP)
    } else {
        ("event/1555", "Memoria", GIVEE)
    };
    GiveawayItem {
        source,
        source_id: id.into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Gog,
        title: title.into(),
        url: url.into(),
        details: None,
        is_dlc: false,
        mobile_platforms: Default::default(),
    }
}

fn ingest(db: &mut Database, source: GiveawaySource) -> usize {
    db.process_discovered_items(&[post(source)], &[source])
        .unwrap()
        .new_items
        .len()
}

fn verify(db: &Database, active: Option<&GogOffer>) {
    db.record_gog_checks(
        &[
            (GP.into(), Some("memoria".into())),
            (GIVEE.into(), Some("memoria".into())),
        ],
        active,
    )
    .unwrap();
}

fn banner() -> GogOffer {
    GogOffer {
        slug: "memoria".into(),
        product_id: "1207659803".into(),
        expires_at_utc: (OffsetDateTime::now_utc() + Duration::days(2))
            .format(&Rfc3339)
            .unwrap(),
    }
}

#[test]
fn localized_givee_link_keeps_an_existing_gog_pair() {
    let mut db = Database::open_in_memory().unwrap();
    setup(&db);
    verify(&db, Some(&banner()));
    assert_eq!(ingest(&mut db, GamerPower), 1);
    assert_eq!(ingest(&mut db, GiveeClub), 0);
    let id = db.notifications().unwrap()[0].id.clone();
    db.mark_notification_read(&id).unwrap();
    let mut localized = post(GiveeClub);
    localized.url = "https://givee.club/ru/event/1555".into();
    let result = db
        .process_discovered_items(&[localized], &[GiveeClub])
        .unwrap();
    assert!(result.new_items.is_empty());
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, id);
    assert_eq!(history[0].detected_sources.len(), 2);
    assert!(history[0].read_at_utc.is_some());
}

#[test]
fn either_order_one_visible_notification_and_first_instructions_after_expiry() {
    for (first, second, article) in [
        (GamerPower, GiveeClub, ARTICLE),
        (GiveeClub, GamerPower, GIVEE),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let mut db = Database::open(&path).unwrap();
        setup(&db);
        let offer = banner();
        verify(&db, Some(&offer));
        assert_eq!(ingest(&mut db, first), 1);
        let id = db.notifications().unwrap()[0].id.clone();
        assert_eq!(ingest(&mut db, second), 0);
        assert_eq!(db.pending_notifications().unwrap().len(), 1);
        db.record_notification_delivered(&id).unwrap();
        for source in [first, second] {
            assert_eq!(ingest(&mut db, source), 0);
        }
        assert_eq!(db.notification(&id).unwrap().unwrap().url, BANNER);
        verify(&db, None);
        assert_eq!(db.notification(&id).unwrap().unwrap().url, article);
        verify(
            &db,
            Some(&GogOffer {
                product_id: "2".into(),
                ..offer.clone()
            }),
        );
        assert_eq!(db.notification(&id).unwrap().unwrap().url, article);
        verify(&db, Some(&offer));
        assert_eq!(db.notification(&id).unwrap().unwrap().url, BANNER);
        Connection::open(&path).unwrap().execute_batch(
            "UPDATE campaigns SET expires_at_utc='2020-01-01T00:00:00Z'; UPDATE gog_banner SET expires_at_utc='2020-01-01T00:00:00Z';"
        ).unwrap();
        assert_eq!(db.notification(&id).unwrap().unwrap().url, article);
        verify(&db, Some(&banner()));
        assert_eq!(ingest(&mut db, first), 1);
        assert_eq!(ingest(&mut db, second), 0);
        assert_eq!(db.notifications().unwrap().len(), 2);
        assert_eq!(db.pending_notifications().unwrap().len(), 1);
        assert_eq!(db.notification(&id).unwrap().unwrap().url, article);
    }
}

#[test]
fn exact_day_counts_but_longer_requires_shared_verified_period() {
    for (seen, with_end, count) in [
        ("2026-12-26T15:12:17Z", false, 1),
        ("2026-12-26T15:12:17.000001Z", false, 2),
        ("2026-12-27T15:12:17Z", true, 1),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let mut db = Database::open(&path).unwrap();
        setup(&db);
        let sql = Connection::open(&path).unwrap();
        ingest(&mut db, GamerPower);
        // Keep both delivered listings separate until simulated verification.
        sql.execute(
            "UPDATE tracked_giveaways SET first_seen_utc='2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
        ingest(&mut db, GiveeClub);
        sql.execute(
            "UPDATE tracked_giveaways SET first_seen_utc=CASE source WHEN 'gamerPower'
            THEN '2026-12-25T15:12:17Z' ELSE ?1 END",
            [seen],
        )
        .unwrap();
        if with_end {
            sql.execute("INSERT INTO gog_offers SELECT tracking_key,'memoria','1207659803','2026-12-28T14:00:59Z'
                FROM tracked_giveaways",[]).unwrap();
        }
        verify(&db, None);
        db.reconcile_gog_history().unwrap();
        assert_eq!(db.notifications().unwrap().len(), count);
        assert_eq!(db.reconcile_gog_history().unwrap(), 0);
    }
}

#[test]
fn different_deadlines_ids_products_or_redemptions_stay_separate() {
    for conflict in [
        "period", "product", "redirect", "edition", "key", "raffle", "dlc",
    ] {
        let mut db = Database::open_in_memory().unwrap();
        setup(&db);
        let mut active = banner();
        db.record_gog_checks(&[(GP.into(), Some("memoria".into()))], Some(&active))
            .unwrap();
        ingest(&mut db, GamerPower);
        let mut item = post(GiveeClub);
        let mut slug = "memoria";
        match conflict {
            "period" => {
                active.expires_at_utc = (OffsetDateTime::now_utc() + Duration::days(5))
                    .format(&Rfc3339)
                    .unwrap()
            }
            "product" => active.product_id = "99".into(),
            "redirect" => slug = "memoria_deluxe",
            "edition" => item.title = "Memoria Deluxe Edition".into(),
            "key" => slug = "",
            "raffle" => item.kind = GiveawayKind::Raffle,
            "dlc" => {
                item.is_dlc = true;
                let mut s = db.settings().unwrap();
                s.dlc_notifications_enabled = true;
                db.update_settings(&s).unwrap();
            }
            _ => unreachable!(),
        }
        db.record_gog_checks(&[(GIVEE.into(), Some(slug.into()))], Some(&active))
            .unwrap();
        db.process_discovered_items(&[item], &[GiveeClub]).unwrap();
        assert_eq!(db.notifications().unwrap().len(), 2, "{conflict}");
        assert!(db.next_gog_retry().unwrap().is_none());
    }
}

#[test]
fn wait_survives_refresh_but_is_cancelled_by_disabling_or_clearing() {
    for clear in [true, false] {
        let mut db = Database::open_in_memory().unwrap();
        setup(&db);
        ingest(&mut db, GamerPower);
        ingest(&mut db, GiveeClub);
        let due = db.next_gog_retry().unwrap().unwrap();
        assert_eq!(db.mark_all_notifications_read().unwrap(), 1);
        ingest(&mut db, GiveeClub);
        assert_eq!(db.next_gog_retry().unwrap(), Some(due));
        if clear {
            db.clear_giveaway_data().unwrap();
        } else {
            let mut s = db.settings().unwrap();
            s.gog_notifications_enabled = false;
            db.update_settings(&s).unwrap();
            s.gog_notifications_enabled = true;
            db.update_settings(&s).unwrap();
            ingest(&mut db, GiveeClub);
            assert_eq!(db.notifications().unwrap().len(), 1);
        }
        assert!(db.next_gog_retry().unwrap().is_none());
        assert!(db.pending_notifications().unwrap().is_empty());
    }
}

#[test]
fn repair_upgraded_history_and_export_optional_gui_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.db");
    let mut db = Database::open(&path).unwrap();
    setup(&db);
    ingest(&mut db, GamerPower);
    ingest(&mut db, GiveeClub);
    drop(db);
    let sql = Connection::open(&path).unwrap();
    sql.execute_batch("DROP TABLE gog_waits; DROP TABLE gog_links; DROP TABLE gog_banner; DROP TABLE gog_offers;
      DELETE FROM schema_migrations WHERE version=33;
      UPDATE campaigns SET anchor_history_id=(SELECT notification_id FROM notification_campaigns WHERE campaign_id=campaigns.id);
      UPDATE tracked_giveaways SET first_seen_utc=CASE source WHEN 'gamerPower' THEN '2026-12-25T15:12:17.26628Z' ELSE '2026-12-25T17:12:11.3430355Z' END;
      UPDATE notification_history SET delivery_state='delivered',received_at_utc=(SELECT first_seen_utc FROM tracked_giveaways t WHERE t.tracking_key=notification_history.tracking_key),
        read_at_utc=CASE source WHEN 'gamerPower' THEN '2026-12-25T17:04:44.337787Z' END;").unwrap();
    drop(sql);
    let db = Database::open(&path).unwrap();
    let before = db.notifications().unwrap();
    assert_eq!(before.len(), 2);
    verify(&db, None);
    assert_eq!(db.reconcile_gog_history().unwrap(), 1);
    let cards = db.notifications().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].url, ARTICLE);
    assert_eq!(cards[0].received_at_utc, "2026-12-25T15:12:17.26628Z");
    assert_eq!(
        cards[0].read_at_utc.as_deref(),
        Some("2026-12-25T17:04:44.337787Z")
    );
    assert_eq!(db.counts().unwrap().unread_notifications, 0);
    assert!(db.pending_notifications().unwrap().is_empty());
    if let Some(output) = std::env::var_os("SCOUT_GOG_DEMO_DB") {
        db.update_settings(&AppSettings {
            initial_sync_mode: Some(InitialSyncMode::Silent),
            givee_club_enabled: false,
            gamer_power_enabled: false,
            steam_db_enabled: false,
            free_steam_keys_enabled: false,
            fanatical_enabled: false,
            zeros_enabled: false,
            games_for_farm_enabled: false,
            epic_games_store_enabled: false,
            start_at_login: false,
            automatic_update_checks: false,
            keep_running_in_tray: false,
            ..Default::default()
        })
        .unwrap();
        db.record_startup_setup_choice().unwrap();
        drop(db);
        let mut output = std::fs::File::create_new(output).unwrap();
        std::io::copy(&mut std::fs::File::open(path).unwrap(), &mut output).unwrap();
    }
}
