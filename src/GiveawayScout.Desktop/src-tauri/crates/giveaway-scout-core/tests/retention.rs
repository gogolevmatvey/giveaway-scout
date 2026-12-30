//! Exercise automatic cleanup through the same file-backed storage API as the
//! GUI and CLI. All profiles, including the migration fixture, are temporary.
use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
};
use rusqlite::Connection;
use tempfile::TempDir;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

fn open(dir: &TempDir) -> Database {
    Database::open(dir.path().join("profile.db")).unwrap()
}

fn profile() -> (TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let mut settings = db.settings().unwrap();
    assert!(settings.auto_cleanup_enabled);
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    db.update_settings(&settings).unwrap();
    (dir, db)
}

fn sql(dir: &TempDir) -> Connection {
    Connection::open(dir.path().join("profile.db")).unwrap()
}

fn due(dir: &TempDir) {
    sql(dir)
        .execute("UPDATE cleanup_schedule SET due_at=0", [])
        .unwrap();
}

fn expire(dir: &TempDir) {
    sql(dir)
        .execute_batch(
            "UPDATE campaigns SET expires_at_utc=strftime('%Y-%m-%dT%H:%M:%SZ','now','-91 days');
             UPDATE campaign_members SET last_seen=unixepoch('now','-100 days');",
        )
        .unwrap();
    due(dir);
}

fn markers(dir: &TempDir) -> i64 {
    sql(dir)
        .query_row("SELECT COUNT(*) FROM retired_publications", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn event(id: u32) -> GiveawayItem {
    GiveawayItem {
        source: GiveawaySource::GiveeClub,
        source_id: format!("event/{id}"),
        url: format!("https://givee.club/en/event/{id}"),
        title: format!("Game {id}"),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn discover(db: &mut Database, item: &GiveawayItem) -> usize {
    db.process_discovered_items(std::slice::from_ref(item), &[item.source])
        .unwrap()
        .new_items
        .len()
}

#[test]
fn upgrading_an_existing_profile_grants_one_grace_period_without_resetting_history() {
    let (dir, mut db) = profile();
    assert_eq!(discover(&mut db, &event(15)), 1);
    let id = db.notifications().unwrap().remove(0).id;
    db.record_notification_delivered(&id).unwrap();
    db.mark_notification_read(&id).unwrap();
    let settings = db.settings().unwrap();
    drop(db);
    // Reconstruct the v33 profile. This offer was already expired for a year
    // at upgrade, but users must still have time to opt out after upgrading.
    sql(&dir).execute_batch(
        "DROP TABLE retired_publications;
         DROP TABLE cleanup_schedule;
         ALTER TABLE settings DROP COLUMN auto_cleanup_enabled;
         ALTER TABLE campaign_members DROP COLUMN last_seen;
         ALTER TABLE campaign_members DROP COLUMN missing_since;
         ALTER TABLE campaign_members DROP COLUMN absent_at;
         DELETE FROM schema_migrations WHERE version=34;
         UPDATE campaigns SET expires_at_utc=strftime('%Y-%m-%dT%H:%M:%SZ','now','-366 days');
         UPDATE tracked_giveaways SET first_seen_utc=strftime('%Y-%m-%dT%H:%M:%SZ','now','-370 days');",
    ).unwrap();

    let mut db = open(&dir);
    assert_eq!(db.settings().unwrap(), settings);
    assert!(db.cleanup_due().unwrap().is_none());
    assert!(db.notification(&id).unwrap().unwrap().read_at_utc.is_some());
    let grace: i64 = sql(&dir)
        .query_row(
            "SELECT due_at-started_at FROM cleanup_schedule",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(grace, 90 * 86_400);
    drop(db);
    due(&dir);
    let mut db = open(&dir);
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 1);
    assert!(db.notification(&id).unwrap().is_none());
}

#[test]
fn merged_history_is_retired_as_a_unit_only_after_read_and_delivery() {
    let (dir, mut db) = profile();
    let direct = event(42);
    let listing = GiveawayItem {
        source: GiveawaySource::FreeSteamKeys,
        source_id: "100".into(),
        url: "https://www.freesteamkeys.com/open/100/".into(),
        ..direct.clone()
    };
    assert_eq!(discover(&mut db, &listing), 1);
    let first = db.notifications().unwrap().remove(0).id;
    assert_eq!(discover(&mut db, &direct), 1);
    let second = db
        .notifications()
        .unwrap()
        .into_iter()
        .find(|r| r.id != first)
        .unwrap()
        .id;
    db.apply_resolved_url(&listing.url, &direct.url).unwrap();
    assert_eq!(db.counts().unwrap().notification_history, 1);
    assert!(db.record_notification_delivered(&second).unwrap());
    expire(&dir);
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 0);
    assert_eq!(db.counts().unwrap().unread_notifications, 1);
    assert_eq!(markers(&dir), 0);

    assert!(db.mark_notification_read(&first).unwrap());
    let other = event(43);
    assert_eq!(discover(&mut db, &other), 1);
    let remaining = db.pending_notifications().unwrap().remove(0).id;
    due(&dir);
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 1);
    for id in [&first, &second] {
        assert!(db.notification(id).unwrap().is_none());
    }
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    assert_eq!(db.counts().unwrap().unread_notifications, 1);
    let page = db.notification_history_page(None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, remaining);
    assert!(page.next_cursor.is_none());
    assert!(markers(&dir) >= 2);
    assert!(db.cleanup_due().unwrap().is_none());
    drop(db);

    let mut db = open(&dir);
    assert_eq!(discover(&mut db, &direct), 0);
    assert_eq!(discover(&mut db, &listing), 0);
    // A publisher can repost the same event at a previously unseen URL.
    let repost = GiveawayItem {
        source_id: "101".into(),
        url: "https://www.freesteamkeys.com/open/101/".into(),
        ..listing
    };
    db.cache_redirect(&repost.url, Some(&direct.url), None)
        .unwrap();
    assert_eq!(discover(&mut db, &repost), 0);
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    assert_eq!(db.pending_notifications().unwrap()[0].id, remaining);
    assert_eq!(db.notifications().unwrap().len(), 1);
    let violations: i64 = sql(&dir)
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(violations, 0);
}

#[test]
fn a_failed_delivery_is_kept_even_if_the_card_was_read() {
    let (dir, mut db) = profile();
    assert_eq!(discover(&mut db, &event(17)), 1);
    let id = db.notifications().unwrap().remove(0).id;
    assert!(
        db.record_notification_delivery_failure(&id, "retry")
            .unwrap()
    );
    assert!(db.mark_notification_read(&id).unwrap());
    expire(&dir);
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 0);
    let retained = db.notification(&id).unwrap().unwrap();
    assert_eq!(retained.delivery_state, "pending");
    assert_eq!(retained.last_delivery_error.as_deref(), Some("retry"));
    assert!(db.record_notification_delivered(&id).unwrap());
    due(&dir);
    assert_eq!(db.cleanup_due().unwrap().unwrap().notifications, 1);
    assert!(db.notification(&id).unwrap().is_none());
}

#[test]
fn disabled_cleanup_survives_restart_and_manual_reset_removes_the_markers() {
    let (dir, mut db) = profile();
    let mut settings = db.settings().unwrap();
    settings.auto_cleanup_enabled = false;
    db.update_settings(&settings).unwrap();
    let item = event(7);
    assert_eq!(discover(&mut db, &item), 1);
    let id = db.notifications().unwrap().remove(0).id;
    db.record_notification_delivered(&id).unwrap();
    db.mark_notification_read(&id).unwrap();
    expire(&dir);
    drop(db);

    let mut db = open(&dir);
    assert!(!db.settings().unwrap().auto_cleanup_enabled);
    assert!(db.cleanup_due().unwrap().is_none());
    assert!(db.notification(&id).unwrap().is_some());
    assert_eq!(markers(&dir), 0);
    settings.auto_cleanup_enabled = true;
    db.update_settings(&settings).unwrap();
    due(&dir);
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 1);
    assert!(markers(&dir) > 0);
    assert!(db.tracking_initialized().unwrap());
    db.clear_giveaway_data().unwrap();
    assert_eq!(markers(&dir), 0);
    assert!(!db.tracking_initialized().unwrap());
    assert_eq!(discover(&mut db, &item), 0);
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    assert!(db.notifications().unwrap().is_empty());
}

#[test]
fn a_new_steam_period_can_reuse_a_retired_app_and_package() {
    let (dir, mut db) = profile();
    let offer = GiveawayItem {
        source: GiveawaySource::SteamDb,
        source_id: "204450:1929633".into(),
        url: "https://store.steampowered.com/app/204450/".into(),
        details: Some(
            (OffsetDateTime::now_utc() + Duration::days(1))
                .format(&Rfc3339)
                .unwrap(),
        ),
        ..event(1)
    };
    assert_eq!(discover(&mut db, &offer), 1);
    let id = db.notifications().unwrap().remove(0).id;
    db.record_notification_delivered(&id).unwrap();
    db.mark_notification_read(&id).unwrap();
    expire(&dir);
    // A successful post-expiry absence distinguishes a new promotion from an extension.
    sql(&dir)
        .execute(
            "UPDATE steam_campaign_observations SET
               observed_at_utc=strftime('%Y-%m-%dT%H:%M:%SZ','now','-100 days'),
               observed_since_utc=strftime('%Y-%m-%dT%H:%M:%SZ','now','-100 days')",
            [],
        )
        .unwrap();
    db.process_discovered_items(&[], &[GiveawaySource::SteamDb])
        .unwrap();
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 1);
    assert!(markers(&dir) > 0);
    drop(db);

    let mut db = open(&dir);
    assert_eq!(discover(&mut db, &offer), 1);
    assert_eq!(discover(&mut db, &offer), 0);
    let queued = db.pending_notifications().unwrap();
    assert_eq!(queued.len(), 1);
    assert_ne!(queued[0].id, id);
}

#[test]
fn large_cleanup_reclaims_disk_space_without_forgetting_old_publications() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = open(&dir);
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::Silent);
    db.update_settings(&settings).unwrap();
    let items = (1..=500)
        .map(|id| GiveawayItem {
            title: format!("{} {id}", "Old campaign ".repeat(20)),
            ..event(id)
        })
        .collect::<Vec<_>>();
    let found = db
        .process_discovered_items(&items, &[GiveawaySource::GiveeClub])
        .unwrap();
    assert!(found.new_items.is_empty());
    expire(&dir);
    sql(&dir)
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    let before = db.data_size_bytes().unwrap();
    let report = db.cleanup_due().unwrap().unwrap();
    let after = db.data_size_bytes().unwrap();
    println!(
        "Retention fixture: {before} -> {after} bytes, released {} bytes",
        report.freed_bytes
    );
    assert_eq!(report.campaigns, 500);
    assert_eq!(markers(&dir), 500);
    assert!(after < before);
    assert_eq!(report.freed_bytes, before - after);
    assert!(
        db.process_discovered_items(&items, &[GiveawaySource::GiveeClub])
            .unwrap()
            .new_items
            .is_empty()
    );
    assert_eq!(db.counts().unwrap().tracked_giveaways, 0);
}

#[test]
fn failure_during_retirement_rolls_back_history_markers_and_schedule() {
    let (dir, mut db) = profile();
    assert_eq!(discover(&mut db, &event(77)), 1);
    let id = db.notifications().unwrap().remove(0).id;
    db.record_notification_delivered(&id).unwrap();
    db.mark_notification_read(&id).unwrap();
    expire(&dir);
    sql(&dir)
        .execute_batch(
            "CREATE TRIGGER reject_cleanup BEFORE DELETE ON campaigns
             BEGIN SELECT RAISE(ABORT, 'fixture cleanup failure'); END;",
        )
        .unwrap();
    assert!(db.cleanup_due().is_err());
    assert!(db.notification(&id).unwrap().is_some());
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    assert_eq!(markers(&dir), 0);
    sql(&dir)
        .execute_batch("DROP TRIGGER reject_cleanup;")
        .unwrap();
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 1);
    assert!(db.notification(&id).unwrap().is_none());
}
