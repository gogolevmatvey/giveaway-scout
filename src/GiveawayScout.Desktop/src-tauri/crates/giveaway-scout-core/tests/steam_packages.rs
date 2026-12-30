use giveaway_scout_core::{
    AppSettings, Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    SteamCandidate,
    steam_offers::{PicsPackage, SteamOffer},
};
use rusqlite::Connection;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const FSK: GiveawaySource = GiveawaySource::FreeSteamKeys;
const GP: GiveawaySource = GiveawaySource::GamerPower;
const DB: GiveawaySource = GiveawaySource::SteamDb;

fn configure(db: &Database, dlc: bool, mode: InitialSyncMode) {
    let mut settings = db.settings().unwrap();
    settings.steam_country = Some("RU".into());
    settings.dlc_notifications_enabled = dlc;
    settings.initial_sync_mode = Some(mode);
    db.update_settings(&settings).unwrap();
}

fn candidate(source: GiveawaySource, game: Option<bool>) -> SteamCandidate {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let offer = SteamOffer {
        app_id: 222621,
        package_id: 1998885,
        parent_id: 24010,
        dlc_title: "The Holiday Express".into(),
        parent_title: Some("Train Simulator Classic".into()),
        deadline: now + 3600,
    };
    let item = GiveawayItem {
        source,
        source_id: "post-1".into(),
        title: offer.dlc_title.clone(),
        url: "https://store.steampowered.com/app/222621/".into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: true,
        details: None,
    };
    let package = game.map(|grants| PicsPackage {
        id: offer.package_id,
        change_number: 123,
        appids: if grants {
            vec![24010, 222621]
        } else {
            vec![222621]
        },
        start: now - 3600,
        expiry: offer.deadline,
        promotion: true,
    });
    SteamCandidate {
        item,
        offer: Some(offer),
        start: package.as_ref().map(|p| p.start),
        game,
        package,
    }
}

fn unknown(verified: &SteamCandidate) -> SteamCandidate {
    SteamCandidate {
        game: None,
        package: None,
        start: None,
        ..verified.clone()
    }
}

fn apply(db: &Database, c: &SteamCandidate) -> Vec<GiveawayItem> {
    db.apply_steam_offers(c.item.source, "RU", std::slice::from_ref(c), true)
        .unwrap()
}

#[test]
fn full_game_uses_dlc_page_and_is_deliverable_after_disabling_dlc() {
    for sources in [[GP, FSK, DB], [DB, GP, FSK], [FSK, GP, DB]] {
        let db = Database::open_in_memory().unwrap();
        configure(&db, false, InitialSyncMode::NotifyCurrent);
        let mut c = candidate(sources[0], Some(true));
        let published = apply(&db, &c);
        assert_eq!(published.len(), 1);
        assert!(!published[0].is_dlc);
        assert_eq!(published[0].tracking_key(), c.item.tracking_key());
        for source in &sources[1..] {
            c.item.source = *source;
            c.item.title = "Different post".into();
            assert!(apply(&db, &c).is_empty());
        }
        let id = db.notifications().unwrap().remove(0).id;
        configure(&db, true, InitialSyncMode::NotifyCurrent);
        configure(&db, false, InitialSyncMode::NotifyCurrent);
        let record = db.notification_for_delivery(&id).unwrap().unwrap();
        assert_eq!(
            record.claim_page_title.as_deref(),
            Some("The Holiday Express")
        );
        assert_eq!(record.url, c.item.url);
        assert_eq!(record.title, "Train Simulator Classic");
        assert!(!record.is_dlc);
        assert_eq!(record.detected_sources.len(), 3);
        assert_eq!(db.pending_notifications().unwrap().len(), 1);
        assert_eq!(db.notifications().unwrap().len(), 1);
        assert!(db.record_notification_delivered(&id).unwrap());
        assert!(apply(&db, &unknown(&c)).is_empty());
        assert_eq!(db.notification(&id).unwrap().unwrap().title, record.title);
        assert!(db.pending_notifications().unwrap().is_empty());
    }
}

#[test]
fn steam_resume_cancels_retries_and_waits_for_a_complete_package_check() {
    let db = Database::open_in_memory().unwrap();
    configure(&db, false, InitialSyncMode::NotifyCurrent);
    let confirmed = candidate(GP, Some(true));
    let unresolved = unknown(&confirmed);
    assert!(apply(&db, &unresolved).is_empty());
    assert!(db.next_steam_check().unwrap().is_some());
    let mut settings = db.settings().unwrap();
    settings.steam_notifications_enabled = false;
    db.update_settings(&settings).unwrap();
    assert!(db.next_steam_check().unwrap().is_none());
    assert!(apply(&db, &confirmed).is_empty());

    settings.steam_notifications_enabled = true;
    db.update_settings(&settings).unwrap();
    assert!(
        db.apply_steam_offers(GP, "RU", &[], false)
            .unwrap()
            .is_empty()
    );
    assert!(apply(&db, &confirmed).is_empty());
    assert!(apply(&db, &confirmed).is_empty());
    assert!(db.notifications().unwrap().is_empty());
}

#[test]
fn retry_preserves_initial_rights_and_existing_card_through_restart() {
    for dlc in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("retry.db");
        let db = Database::open(&path).unwrap();
        configure(&db, dlc, InitialSyncMode::NotifyCurrent);
        let yes = candidate(GP, Some(true));
        assert_eq!(apply(&db, &unknown(&yes)).len(), usize::from(dlc));
        let first = db.notifications().unwrap().pop();
        if let Some(first) = &first {
            assert!(first.is_dlc);
            assert!(db.record_notification_delivered(&first.id).unwrap());
            assert!(db.mark_notification_read(&first.id).unwrap());
        }
        let now = OffsetDateTime::now_utc().unix_timestamp();
        assert!((now + 895..=now + 900).contains(&db.next_steam_check().unwrap().unwrap()));
        assert!(db.due_steam_checks().unwrap().is_empty());
        drop(db);
        let sql = Connection::open(&path).unwrap();
        sql.execute(
            "UPDATE steam_package_retries SET retry_at=unixepoch()-1",
            [],
        )
        .unwrap();
        let db = Database::open(&path).unwrap();
        assert_eq!(
            db.due_steam_checks().unwrap(),
            std::slice::from_ref(&yes.item)
        );
        assert_eq!(
            db.apply_steam_offers(GP, "RU", std::slice::from_ref(&yes), false)
                .unwrap()
                .len(),
            usize::from(!dlc)
        );
        assert_eq!(db.next_steam_check().unwrap(), None);
        assert_eq!(db.pending_notifications().unwrap().len(), usize::from(!dlc));
        assert_eq!(db.notifications().unwrap().len(), 1);
        let card = db.notifications().unwrap().remove(0);
        assert!(!card.is_dlc);
        if let Some(first) = first {
            assert_eq!(card.id, first.id);
            assert!(card.read_at_utc.is_some());
            assert_eq!(card.delivery_state, "delivered");
        }
        let evidence = sql
            .query_row(
                "SELECT change_number,appids_json FROM steam_package_offers",
                [],
                |row| Ok((row.get::<_, u32>(0)?, row.get::<_, String>(1)?)),
            )
            .unwrap();
        assert_eq!(evidence, (123, "[24010,222621]".into()));
    }
}

#[test]
fn first_silent_check_missing_store_and_disabled_settings_cannot_replay() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, false, InitialSyncMode::Silent);
    let mut c = candidate(FSK, Some(true));
    let mut waiting = unknown(&c);
    waiting.offer = None;
    assert!(apply(&db, &waiting).is_empty());
    assert!(db.next_steam_check().unwrap().is_some());
    assert!(
        db.apply_steam_offers(FSK, "RU", std::slice::from_ref(&c), false)
            .unwrap()
            .is_empty()
    );
    assert!(db.notifications().unwrap().is_empty());
    c.item.source = GP;
    assert!(apply(&db, &c).is_empty());
    db.process_discovered_items(&[], &[GP]).unwrap();
    configure(&db, true, InitialSyncMode::NotifyCurrent);
    c.item.source_id = "new-post".into();
    c.offer.as_mut().unwrap().package_id += 1;
    c.package.as_mut().unwrap().id += 1;
    assert_eq!(apply(&db, &c).len(), 1);
    db.clear_giveaway_data().unwrap();
    assert!(
        db.apply_steam_offers(GP, "RU", std::slice::from_ref(&c), false)
            .unwrap()
            .is_empty()
    );
    assert!(apply(&db, &c).is_empty());
    assert!(db.notifications().unwrap().is_empty());
}

#[test]
fn confirmed_dlc_requires_filter_and_unavailable_store_cancels_wait() {
    for enabled in [false, true] {
        let db = Database::open_in_memory().unwrap();
        configure(&db, enabled, InitialSyncMode::NotifyCurrent);
        let mut c = candidate(GP, Some(false));
        c.offer.as_mut().unwrap().parent_title = None;
        let mut waiting = unknown(&c);
        waiting.offer = None;
        assert!(apply(&db, &waiting).is_empty());
        assert!(db.next_steam_check().unwrap().is_some());
        waiting.game = Some(false);
        assert!(apply(&db, &waiting).is_empty());
        assert!(db.next_steam_check().unwrap().is_none());
        c.item.source_id = "available".into();
        assert_eq!(apply(&db, &c).len(), usize::from(enabled));
        if enabled {
            let record = db.notification_history_page(None).unwrap().items.remove(0);
            assert!(record.is_dlc);
            assert!(record.claim_page_title.is_none());
        }
    }
}

#[test]
fn retired_package_ignores_the_same_period_but_allows_a_new_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("retired-package.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db, false, InitialSyncMode::NotifyCurrent);
    let mut offer = candidate(GP, Some(true));
    assert_eq!(apply(&db, &offer).len(), 1);
    let id = db.notifications().unwrap().remove(0).id;
    db.record_notification_delivered(&id).unwrap();
    db.mark_notification_read(&id).unwrap();
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "UPDATE campaigns SET expires_at_utc=strftime('%Y-%m-%dT%H:%M:%SZ','now','-91 days');
         UPDATE cleanup_schedule SET due_at=0;",
        )
        .unwrap();
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 1);
    assert!(apply(&db, &offer).is_empty());
    assert!(db.notifications().unwrap().is_empty());
    offer.package.as_mut().unwrap().start += 600;
    offer.start = Some(offer.package.as_ref().unwrap().start);
    assert_eq!(apply(&db, &offer).len(), 1);
    assert!(apply(&db, &offer).is_empty());
    assert_eq!(db.notifications().unwrap().len(), 1);
}

#[test]
fn extensions_keep_identity_and_a_new_period_can_use_the_same_post_and_package() {
    let db = Database::open_in_memory().unwrap();
    configure(&db, false, InitialSyncMode::NotifyCurrent);
    let mut c = candidate(GP, Some(true));
    assert_eq!(apply(&db, &c).len(), 1);
    let first = db.notifications().unwrap().remove(0);
    c.offer.as_mut().unwrap().deadline += 3600;
    c.package.as_mut().unwrap().expiry += 3600;
    assert!(apply(&db, &c).is_empty());
    let latest = db.notification(&first.id).unwrap().unwrap();
    assert_ne!(first.expires_at_utc, latest.expires_at_utc);
    c.package.as_mut().unwrap().start += 600;
    c.start = Some(c.package.as_ref().unwrap().start);
    assert_eq!(apply(&db, &c).len(), 1);
    assert_eq!(db.notifications().unwrap().len(), 2);
    assert_eq!(
        db.notification(&first.id).unwrap().unwrap().expires_at_utc,
        latest.expires_at_utc
    );
}

#[test]
fn one_card_with_a_direct_steamdb_announcement_in_either_order() {
    for direct_first in [false, true] {
        let mut db = Database::open_in_memory().unwrap();
        configure(&db, false, InitialSyncMode::NotifyCurrent);
        let c = candidate(FSK, Some(true));
        let end = OffsetDateTime::from_unix_timestamp(c.offer.as_ref().unwrap().deadline)
            .unwrap()
            .format(&Rfc3339)
            .unwrap();
        let direct = GiveawayItem {
            source: DB,
            source_id: "24010:1998885".into(),
            is_dlc: false,
            title: "Train Simulator Classic".into(),
            url: "https://store.steampowered.com/app/24010/".into(),
            details: Some(end),
            ..c.item.clone()
        };
        if direct_first {
            db.process_discovered_items(std::slice::from_ref(&direct), &[DB])
                .unwrap();
        }
        assert_eq!(apply(&db, &c).len(), usize::from(!direct_first));
        assert!(
            db.process_discovered_items(&[direct], &[DB])
                .unwrap()
                .new_items
                .is_empty()
        );
        assert_eq!(db.notifications().unwrap().len(), 1);
        let card = db.pending_notifications().unwrap().remove(0);
        assert_eq!(card.url, c.item.url);
        assert_eq!(card.detected_sources.len(), 2);
        assert_eq!(
            card.claim_page_title.as_deref(),
            Some("The Holiday Express")
        );
    }
}

#[test]
fn migration_32_sets_country_once_and_only_baselines_package_discovery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db, true, InitialSyncMode::NotifyCurrent);
    db.process_discovered_items(&[], &[GP]).unwrap();
    drop(db);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE settings DROP COLUMN steam_country;
         DROP TABLE steam_package_retries;
         DROP TABLE steam_package_offers;
         DELETE FROM schema_migrations WHERE version=32;",
        )
        .unwrap();
    let defaults = AppSettings {
        steam_country: Some("RU".into()),
        ..AppSettings::default()
    };
    let (db, _) = Database::open_with_profile_defaults(&path, &defaults, false).unwrap();
    assert_eq!(db.settings().unwrap().steam_country.as_deref(), Some("RU"));
    let c = candidate(GP, Some(true));
    assert!(apply(&db, &c).is_empty());
    let mut settings = db.settings().unwrap();
    settings.steam_country = Some("ru".into());
    assert!(db.update_settings(&settings).is_err());
    settings.steam_country = Some("DE".into());
    db.update_settings(&settings).unwrap();
    drop(db);
    let (db, _) = Database::open_with_profile_defaults(&path, &defaults, false).unwrap();
    assert_eq!(db.settings().unwrap().steam_country.as_deref(), Some("DE"));
    assert!(apply(&db, &c).is_empty());
    assert!(db.notifications().unwrap().is_empty());
}

#[test]
fn repeated_checks_keep_the_retry_time_and_a_second_feed_can_confirm() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("retry.db");
    let db = Database::open(&path).unwrap();
    configure(&db, false, InitialSyncMode::NotifyCurrent);
    let mut yes = candidate(GP, Some(true));
    let waiting = unknown(&yes);
    assert!(apply(&db, &waiting).is_empty());
    let sql = Connection::open(&path).unwrap();
    sql.execute(
        "UPDATE steam_package_retries SET retry_at=unixepoch()+60",
        [],
    )
    .unwrap();
    let due = db.next_steam_check().unwrap();
    assert!(apply(&db, &waiting).is_empty());
    assert_eq!(db.next_steam_check().unwrap(), due);
    yes.item.source = FSK;
    assert_eq!(apply(&db, &yes).len(), 1);
    assert!(db.next_steam_check().unwrap().is_none());
    assert!(
        db.apply_steam_offers(GP, "RU", &[waiting], false)
            .unwrap()
            .is_empty()
    );
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
}

#[test]
fn definitive_loss_of_access_suppresses_only_undelivered_cards() {
    for delivered in [true, false] {
        let db = Database::open_in_memory().unwrap();
        configure(&db, true, InitialSyncMode::NotifyCurrent);
        let mut c = candidate(DB, Some(true));
        assert_eq!(apply(&db, &c).len(), 1);
        let id = db.notifications().unwrap().remove(0).id;
        if delivered {
            assert!(db.record_notification_delivered(&id).unwrap());
        }
        c.offer = None;
        c.package = None;
        c.game = Some(false);
        c.start = None;
        assert!(apply(&db, &c).is_empty());
        assert!(db.pending_notifications().unwrap().is_empty());
        let record = db.notification(&id).unwrap().unwrap();
        assert_eq!(
            record.delivery_state,
            if delivered { "delivered" } else { "suppressed" }
        );
        assert_eq!(record.title, "Train Simulator Classic");
    }
}

#[test]
fn disabling_source_or_changing_country_cancels_pending_without_replaying() {
    for change_country in [true, false] {
        let mut db = Database::open_in_memory().unwrap();
        configure(&db, false, InitialSyncMode::NotifyCurrent);
        db.process_discovered_items(&[], &[GP]).unwrap();
        let yes = candidate(GP, Some(true));
        assert!(apply(&db, &unknown(&yes)).is_empty());
        let old = db.settings().unwrap();
        let mut changed = old.clone();
        if change_country {
            changed.steam_country = Some("DE".into());
        } else {
            changed.gamer_power_enabled = false;
        }
        db.update_settings(&changed).unwrap();
        assert!(db.next_steam_check().unwrap().is_none());
        assert!(
            db.apply_steam_offers(GP, "RU", std::slice::from_ref(&yes), false)
                .unwrap()
                .is_empty()
        );
        db.update_settings(&old).unwrap();
        assert!(apply(&db, &yes).is_empty());
        assert!(db.notifications().unwrap().is_empty());
    }
}

#[test]
fn disabling_the_only_source_suppresses_undelivered_cards_on_reenable() {
    for paired in [false, true] {
        let mut db = Database::open_in_memory().unwrap();
        configure(&db, false, InitialSyncMode::NotifyCurrent);
        db.process_discovered_items(&[], &[GP]).unwrap();
        let mut offer = candidate(GP, Some(true));
        assert_eq!(apply(&db, &offer).len(), 1);
        if paired {
            offer.item.source = FSK;
            assert!(apply(&db, &offer).is_empty());
        }
        let id = db.notifications().unwrap().remove(0).id;
        let old = db.settings().unwrap();
        let mut changed = old.clone();
        changed.gamer_power_enabled = false;
        db.update_settings(&changed).unwrap();
        assert_eq!(db.notification_for_delivery(&id).unwrap().is_some(), paired);
        db.update_settings(&old).unwrap();
        assert_eq!(db.notification_for_delivery(&id).unwrap().is_some(), paired);
        assert_eq!(db.notifications().unwrap().len(), 1);
    }
}

#[test]
fn enabling_dlc_baselines_steamdb_addons_but_does_not_hide_new_games() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, false, InitialSyncMode::NotifyCurrent);
    db.process_discovered_items(&[], &[DB]).unwrap();
    db.apply_steam_offers(DB, "RU", &[], true).unwrap();
    configure(&db, true, InitialSyncMode::NotifyCurrent);
    let old = candidate(DB, Some(false));
    let mut game = candidate(DB, Some(true));
    game.item.source_id = "another".into();
    game.offer.as_mut().unwrap().package_id += 1;
    game.package.as_mut().unwrap().id += 1;
    let first = db
        .apply_steam_offers(DB, "RU", &[old.clone(), game], true)
        .unwrap();
    assert_eq!(first.len(), 1);
    assert!(!first[0].is_dlc);
    assert!(apply(&db, &old).is_empty());
    let mut new = old;
    new.item.source_id = "fresh".into();
    new.offer.as_mut().unwrap().package_id += 2;
    new.package.as_mut().unwrap().id += 2;
    assert_eq!(apply(&db, &new).len(), 1);
    assert_eq!(db.notifications().unwrap().len(), 2);
}
