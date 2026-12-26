use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode, SourcePhase,
    StorageError, sources::fanatical_giveaway,
};
use rusqlite::Connection;
use time::OffsetDateTime;

const SOURCE: GiveawaySource = GiveawaySource::Fanatical;
const END: &str = "2099-12-15T14:00:00Z";

fn offer(slug: &str) -> GiveawayItem {
    fanatical_giveaway(slug, "Letter Quest", END, OffsetDateTime::now_utc())
        .unwrap()
        .unwrap()
}

#[test]
fn verified_steam_card_uses_a_canonical_product_and_utc_period() {
    let now = OffsetDateTime::UNIX_EPOCH;
    let item = fanatical_giveaway(
        "letter-quest",
        "  Letter\n Quest ",
        "2099-12-15T17:00:00+03:00",
        now,
    )
    .unwrap()
    .unwrap();
    assert_eq!(item.source, SOURCE);
    assert_eq!(item.store, GameStore::Steam);
    assert_eq!(item.kind, GiveawayKind::Giveaway);
    assert_eq!(item.title, "Letter Quest");
    assert_eq!(item.url, "https://www.fanatical.com/en/game/letter-quest");
    assert_eq!(item.details.as_deref(), Some(END));
    assert_eq!(item.tracking_key(), format!("Fanatical:letter-quest:{END}"));
    assert_eq!(serde_json::to_value(SOURCE).unwrap(), "fanatical");
    for (slug, title, end) in [
        ("../game/other", "Other", END),
        ("other?offer=1", "Other", END),
        ("other", "  ", END),
        ("other", "Other", "not a date"),
    ] {
        assert!(fanatical_giveaway(slug, title, end, now).is_err());
    }
    let ended = fanatical_giveaway("other", "Other", "1970-01-01T00:00:00Z", now).unwrap();
    assert!(ended.is_none());
}

#[test]
fn an_inconsistent_offer_cannot_establish_a_silent_baseline() {
    let mut db = Database::open_in_memory().unwrap();
    let mut bad = offer("another");
    bad.source_id = format!("letter-quest:{END}");
    assert!(matches!(
        db.process_discovered_items(&[offer("letter-quest"), bad], &[SOURCE]),
        Err(StorageError::InvalidDiscoveryBatch)
    ));
    assert!(!db.source_tracking_initialized(SOURCE).unwrap());
    assert_eq!(db.counts().unwrap().tracked_giveaways, 0);
}

#[test]
fn v24_upgrade_enables_fanatical_only_on_windows_and_keeps_intervals_and_history() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.source_check_intervals.gamer_power = 47;
    db.update_settings(&settings).unwrap();
    let old = GiveawayItem {
        source: GiveawaySource::FreeSteamKeys,
        source_id: "128".into(),
        url: "https://givee.club/event/128".into(),
        title: "Another game".into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    };
    db.process_discovered_items(&[old], &[GiveawaySource::FreeSteamKeys])
        .unwrap();
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    drop(db);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE settings DROP COLUMN fanatical_enabled;
             UPDATE settings SET source_check_intervals_json =
                json_remove(source_check_intervals_json, '$.fanatical');
             DELETE FROM schema_migrations WHERE version=25;",
        )
        .unwrap();

    let db = Database::open(&path).unwrap();
    assert_eq!(db.settings().unwrap(), settings);
    assert_eq!(db.notifications().unwrap(), history);
    assert!(!db.source_tracking_initialized(SOURCE).unwrap());
    assert_eq!(
        settings.fanatical_enabled,
        cfg!(any(windows, target_os = "linux"))
    );
    assert_eq!(
        settings.allows_source(SOURCE),
        cfg!(any(windows, target_os = "linux"))
    );
    assert_eq!(settings.check_interval_for(SOURCE), 60);
    for interval in [5, 1440] {
        settings.fanatical_enabled = true;
        settings.source_check_intervals.fanatical = interval;
        settings.source_display_order = Some(vec![SOURCE, GiveawaySource::GamerPower]);
        db.update_settings(&settings).unwrap();
        assert_eq!(db.settings().unwrap(), settings);
    }
    drop(db);
    let db = Database::open(&path).unwrap();
    assert_eq!(db.settings().unwrap(), settings);
    assert_eq!(
        settings.allows_source(SOURCE),
        cfg!(any(windows, target_os = "linux"))
    );
    let status = db
        .source_statuses()
        .unwrap()
        .into_iter()
        .find(|s| s.source == SOURCE)
        .unwrap();
    assert_eq!(
        status.phase == SourcePhase::Disabled,
        !cfg!(any(windows, target_os = "linux"))
    );
    assert_eq!(db.notifications().unwrap(), history);

    #[cfg(any(windows, target_os = "linux"))]
    {
        let mut db = db;
        // An invalid batch cannot consume the silent baseline on upgrade.
        let mut invalid = offer("invalid");
        invalid.source_id = format!("other:{END}");
        assert!(db.process_discovered_items(&[invalid], &[SOURCE]).is_err());
        assert!(!db.source_tracking_initialized(SOURCE).unwrap());
        let first = offer("already-active");
        let baseline = db
            .process_discovered_items(std::slice::from_ref(&first), &[SOURCE])
            .unwrap();
        assert!(baseline.new_items.is_empty());
        assert!(db.source_tracking_initialized(SOURCE).unwrap());
        assert_eq!(db.notifications().unwrap(), history);
        let next = offer("letter-quest");
        let result = db
            .process_discovered_items(&[first, next.clone()], &[SOURCE])
            .unwrap();
        assert_eq!(result.new_items, [next]);
    }
}

#[test]
fn fresh_profile_uses_the_platform_default_and_initial_sync_choice() {
    let mut db = Database::open_in_memory().unwrap();
    let mut settings = db.settings().unwrap();
    assert_eq!(
        settings.fanatical_enabled,
        cfg!(any(windows, target_os = "linux"))
    );
    settings.fanatical_enabled = false;
    db.update_settings(&settings).unwrap();
    settings.fanatical_enabled = cfg!(any(windows, target_os = "linux"));
    db.update_settings(&settings).unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    db.update_settings(&settings).unwrap();
    let result = db
        .process_discovered_items(&[offer("letter-quest")], &[SOURCE])
        .unwrap();
    assert_eq!(
        result.new_items.len(),
        usize::from(cfg!(any(windows, target_os = "linux")))
    );
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn v24_upgrade_before_initial_setup_keeps_the_first_fanatical_check_silent() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    drop(Database::open(&path).unwrap());
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE settings DROP COLUMN fanatical_enabled;
             DELETE FROM schema_migrations WHERE version=25;",
        )
        .unwrap();
    let mut db = Database::open(&path).unwrap();
    let mut settings = db.settings().unwrap();
    assert!(settings.fanatical_enabled);
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    db.update_settings(&settings).unwrap();
    let result = db
        .process_discovered_items(&[offer("letter-quest")], &[SOURCE])
        .unwrap();
    assert!(result.new_items.is_empty());
    assert!(db.source_tracking_initialized(SOURCE).unwrap());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn enabling_later_is_silent_and_delivery_obeys_both_switches() {
    let mut db = Database::open_in_memory().unwrap();
    let mut settings = db.settings().unwrap();
    settings.fanatical_enabled = false;
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    db.update_settings(&settings).unwrap();
    db.process_discovered_items(&[], &[GiveawaySource::FreeSteamKeys])
        .unwrap();
    settings.fanatical_enabled = true;
    db.update_settings(&settings).unwrap();
    let first = offer("already-active");
    let baseline = db
        .process_discovered_items(std::slice::from_ref(&first), &[SOURCE])
        .unwrap();
    assert!(baseline.new_items.is_empty());
    let new = offer("letter-quest");
    let result = db
        .process_discovered_items(&[first, new.clone()], &[SOURCE])
        .unwrap();
    assert_eq!(result.new_items, [new]);
    let card = db.pending_notifications().unwrap().remove(0);
    assert_eq!(card.detected_sources, [SOURCE]);
    assert_eq!(card.expires_at_utc.as_deref(), Some(END));
    // Pausing just Fanatical leaves the queued card eligible on return.
    // Disabling Steam cancels that delivery permanently.
    let mut expected = card.clone();
    for (enabled, steam, queued) in [
        (false, true, false),
        (true, true, true),
        (true, false, false),
        (true, true, false),
    ] {
        settings.fanatical_enabled = enabled;
        settings.steam_notifications_enabled = steam;
        db.update_settings(&settings).unwrap();
        assert_eq!(
            db.pending_notifications().unwrap().len(),
            usize::from(queued)
        );
        assert_eq!(
            db.notification_for_delivery(&card.id).unwrap().is_some(),
            queued
        );
        if !steam {
            expected.delivery_state = "suppressed".into();
        }
        assert_eq!(db.notifications().unwrap(), std::slice::from_ref(&expected));
    }
    let active = offer("already-active-on-resume");
    assert!(
        db.process_discovered_items(std::slice::from_ref(&active), &[SOURCE])
            .unwrap()
            .new_items
            .is_empty()
    );
    let next = offer("next-offer");
    assert_eq!(
        db.process_discovered_items(&[active, next.clone()], &[SOURCE])
            .unwrap()
            .new_items,
        [next]
    );
    assert_eq!(db.notifications().unwrap().len(), 2);
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
}
