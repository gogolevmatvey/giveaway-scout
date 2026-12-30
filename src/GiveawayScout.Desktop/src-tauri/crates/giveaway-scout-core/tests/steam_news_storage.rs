use giveaway_scout_core::{
    DataCounts, Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    SteamNewsDetails, SteamNewsStatus, SteamNewsUpdate, StorageError,
};
use rusqlite::Connection;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const NEWS: GiveawaySource = GiveawaySource::SteamNews;
const APP: u32 = 3_751_810;
const CURSOR: &str = r#"{"next":100,"pending":[1,2]}"#;

fn stamp(seconds: i64) -> String {
    OffsetDateTime::from_unix_timestamp(seconds)
        .unwrap()
        .format(&Rfc3339)
        .unwrap()
}

fn enable(db: &Database) -> i64 {
    let mut settings = db.settings().unwrap();
    settings.steam_country = Some("RU".into());
    settings.steam_news_enabled = true;
    settings.initial_sync_mode = Some(InitialSyncMode::Silent);
    db.update_settings(&settings).unwrap();
    let (activated, cursor, open) = db.steam_news_state().unwrap();
    assert!(activated > 0);
    assert_eq!(cursor, None);
    assert!(open.is_empty());
    activated
}

fn article(app: u32, gid: u64, published: i64) -> SteamNewsUpdate {
    SteamNewsUpdate {
        app_id: app,
        gid: gid.to_string(),
        title: format!("Steam game {app}"),
        published,
        details: SteamNewsDetails {
            date: "2099-12-29".into(),
            at_utc: None,
            tentative: true,
            status: SteamNewsStatus::Planned,
            announcement_url: format!(
                "https://store.steampowered.com/news/externalpost/steam_community_announcements/{gid}"
            ),
        },
    }
}

fn save(db: &mut Database, at: i64, changes: &[SteamNewsUpdate]) -> Vec<GiveawayItem> {
    let (activated, _, _) = db.steam_news_state().unwrap();
    db.apply_steam_news("RU", activated, CURSOR, changes, &stamp(at))
        .unwrap()
}

#[test]
fn upgrade_preserves_history_preferences_and_keeps_news_off_until_enabled() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("v34.db");
    let mut db = Database::open(&path).unwrap();
    let mut settings = db.settings().unwrap();
    assert!(!settings.steam_news_enabled);
    assert_eq!(settings.check_interval_for(NEWS), 60);
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.source_display_order = Some(vec![GiveawaySource::GiveeClub, GiveawaySource::SteamDb]);
    db.update_settings(&settings).unwrap();
    let ordinary = GiveawayItem {
        source: GiveawaySource::GiveeClub,
        source_id: "event/111".into(),
        title: "Ordinary game".into(),
        url: "https://givee.club/event/111".into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        is_dlc: false,
        mobile_platforms: Default::default(),
        details: None,
    };
    db.process_discovered_items(std::slice::from_ref(&ordinary), &[ordinary.source])
        .unwrap();
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    drop(db);
    Connection::open(&path).unwrap().execute_batch(
        "DROP TABLE steam_news_offers;
         DROP TABLE steam_news_monitor;
         ALTER TABLE settings DROP COLUMN steam_news_enabled;
         UPDATE settings SET source_check_intervals_json=json_remove(source_check_intervals_json,'$.steamNews');
         DELETE FROM schema_migrations WHERE version=35;",
    ).unwrap();
    for _ in 0..2 {
        let db = Database::open(&path).unwrap();
        assert_eq!(db.settings().unwrap(), settings);
        assert_eq!(db.notifications().unwrap(), history);
        assert_eq!(db.steam_news_state().unwrap(), (0, None, vec![]));
    }
}

#[test]
fn failed_scan_persists_retry_without_advancing_the_baseline() {
    let mut db = Database::open_in_memory().unwrap();
    let start = enable(&db);
    db.steam_news_checkpoint("RU", start, CURSOR).unwrap();
    db.steam_news_checkpoint("US", start, "{}").unwrap();
    db.steam_news_checkpoint("RU", start - 1, "{}").unwrap();
    assert_eq!(
        db.steam_news_state().unwrap(),
        (start, Some(CURSOR.into()), vec![])
    );
    assert!(!db.tracking_initialized().unwrap());
    assert!(!db.source_tracking_initialized(NEWS).unwrap());
    assert!(save(&mut db, start + 1, &[]).is_empty());
    assert!(db.source_tracking_initialized(NEWS).unwrap());
}

#[test]
fn activation_skips_archive_and_new_items_and_cursor_survive_restart() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("news.db");
    let mut db = Database::open(&path).unwrap();
    let start = enable(&db);
    let first = article(APP, 101, start + 1);
    let items = save(
        &mut db,
        start + 2,
        &[first.clone(), article(APP + 1, 100, start - 1)],
    );
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, GiveawayKind::GoingPaid);
    assert_eq!(
        items[0].url,
        format!("https://store.steampowered.com/app/{APP}/")
    );
    assert!(db.tracking_initialized().unwrap());
    assert!(db.source_tracking_initialized(NEWS).unwrap());
    drop(db);

    let mut db = Database::open(&path).unwrap();
    assert_eq!(
        db.steam_news_state().unwrap(),
        (start, Some(CURSOR.into()), vec![first.clone()])
    );
    assert!(save(&mut db, start + 3, std::slice::from_ref(&first)).is_empty());
    let card = db.pending_notifications().unwrap().remove(0);
    assert_eq!(card.origin_source, Some(NEWS));
    assert_eq!(card.kind, "goingPaid");
    assert_eq!(card.steam_news.as_ref(), Some(&first.details));
    assert_eq!(card.expires_at_utc, None);
    assert_eq!(
        db.notification_history_page(None).unwrap().items,
        vec![card.clone()]
    );
    assert_eq!(db.notification_for_delivery(&card.id).unwrap(), Some(card));
    let now = start + 7 * 86400 + 4;
    let items = save(
        &mut db,
        now,
        &[
            article(APP + 1, 102, start + 3),
            article(APP + 2, 103, start + 4),
        ],
    );
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, format!("Steam game {}", APP + 2));
}

#[test]
fn ordinary_steam_giveaway_and_price_transition_have_separate_history() {
    let mut db = Database::open_in_memory().unwrap();
    let start = enable(&db);
    let store_url = format!("https://store.steampowered.com/app/{APP}/");
    db.cache_redirect(&store_url, Some("https://givee.club/event/999"), None)
        .unwrap();
    let news = save(&mut db, start + 1, &[article(APP, 101, start)]);
    assert_eq!(db.notifications().unwrap()[0].url, store_url);
    let listing = GiveawayItem {
        source: GiveawaySource::SteamDb,
        kind: GiveawayKind::Giveaway,
        details: Some("2099-12-29T15:00:00Z".into()),
        ..news[0].clone()
    };
    assert!(matches!(
        db.process_discovered_items(&news, &[NEWS]),
        Err(StorageError::InvalidDiscoveryBatch)
    ));
    db.process_discovered_items(&[], &[listing.source]).unwrap();
    db.process_discovered_items(std::slice::from_ref(&listing), &[listing.source])
        .unwrap();
    let cards = db.notifications().unwrap();
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].url, cards[1].url);
    assert_ne!(cards[0].campaign_id, cards[1].campaign_id);
    assert_ne!(cards[0].steam_news.is_some(), cards[1].steam_news.is_some());
}

#[test]
fn edits_and_overdue_rechecks_keep_the_same_read_card_and_one_toast() {
    let mut db = Database::open_in_memory().unwrap();
    let start = enable(&db);
    let original = article(APP, 101, start + 1);
    let mut reminder = article(APP, 102, start + 2);
    reminder.details.announcement_url =
        format!("https://steamcommunity.com/ogg/{APP}/announcements/detail/205");
    reminder.details.date = "2099-12-30".into();
    reminder.details.at_utc = Some("2099-12-30T18:00:00Z".into());
    reminder.details.tentative = false;
    assert_eq!(
        save(&mut db, start + 3, &[original.clone(), reminder.clone()]).len(),
        1
    );
    let card = db.notifications().unwrap().remove(0);
    assert_eq!(card.steam_news.as_ref(), Some(&reminder.details));
    db.record_notification_delivered(&card.id).unwrap();
    db.mark_notification_read(&card.id).unwrap();
    let read = db.notification(&card.id).unwrap().unwrap().read_at_utc;
    for status in [
        SteamNewsStatus::Undated,
        SteamNewsStatus::Overdue,
        SteamNewsStatus::Cancelled,
    ] {
        reminder.details.status = status;
        assert!(save(&mut db, start + 4, std::slice::from_ref(&reminder)).is_empty());
        assert!(save(&mut db, start + 5, std::slice::from_ref(&original)).is_empty());
        let current = db.notification(&card.id).unwrap().unwrap();
        assert_eq!(current.steam_news.as_ref(), Some(&reminder.details));
        assert_eq!(current.read_at_utc, read);
        assert_eq!(current.delivery_state, "delivered");
        assert_eq!(current.expires_at_utc, None);
        assert!(db.pending_notifications().unwrap().is_empty());
        assert_eq!(db.counts().unwrap().notification_history, 1);
    }
    assert!(db.steam_news_state().unwrap().2.is_empty());
}

#[test]
fn stale_or_invalid_results_cannot_commit_a_cursor_or_part_of_a_batch() {
    let mut db = Database::open_in_memory().unwrap();
    let start = enable(&db);
    let now = stamp(start + 5);
    let first = article(APP, 102, start + 3);
    let mut bad = article(APP + 1, 101, start + 1);
    bad.details.announcement_url =
        format!("https://steamcommunity.com/ogg/{APP}/announcements/detail/42");
    assert!(matches!(
        db.apply_steam_news("RU", start, CURSOR, &[first.clone(), bad], &now),
        Err(StorageError::InvalidDiscoveryBatch)
    ));
    assert!(!db.tracking_initialized().unwrap());
    assert_eq!(db.steam_news_state().unwrap(), (start, None, vec![]));
    for (country, token) in [("US", start), ("RU", start - 1)] {
        assert!(
            db.apply_steam_news(country, token, CURSOR, std::slice::from_ref(&first), &now)
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(db.steam_news_state().unwrap(), (start, None, vec![]));
    assert_eq!(db.counts().unwrap(), DataCounts::default());
}

#[test]
fn pause_country_and_clear_cancel_old_work_without_replaying_notifications() {
    let mut db = Database::open_in_memory().unwrap();
    let start = enable(&db);
    let first = article(APP, 101, start);
    save(&mut db, start + 1, std::slice::from_ref(&first));
    let id = db.pending_notifications().unwrap()[0].id.clone();
    let mut s = db.settings().unwrap();
    s.steam_notifications_enabled = false;
    db.update_settings(&s).unwrap();
    assert!(db.settings().unwrap().steam_news_enabled);
    assert!(db.steam_news_state().unwrap().1.is_none());
    assert!(db.notification_for_delivery(&id).unwrap().is_none());
    assert!(
        db.apply_steam_news(
            "RU",
            start,
            CURSOR,
            &[article(APP + 1, 102, start)],
            &stamp(start + 3)
        )
        .unwrap()
        .is_empty()
    );

    s.steam_notifications_enabled = true;
    db.update_settings(&s).unwrap();
    let (resumed, cursor, open) = db.steam_news_state().unwrap();
    assert!(resumed >= start);
    assert_eq!(cursor, None);
    assert_eq!(open, vec![first.clone()]);
    assert!(save(&mut db, resumed + 1, &[first]).is_empty());
    assert!(db.pending_notifications().unwrap().is_empty());
    assert_eq!(
        save(&mut db, resumed + 2, &[article(APP + 1, 102, resumed)]).len(),
        1
    );
    s.steam_country = Some("US".into());
    db.update_settings(&s).unwrap();
    assert!(db.pending_notifications().unwrap().is_empty());
    assert!(
        db.apply_steam_news("RU", resumed, CURSOR, &[], &stamp(resumed + 5))
            .unwrap()
            .is_empty()
    );
    assert!(db.steam_news_state().unwrap().1.is_none());
    db.clear_giveaway_data().unwrap();
    assert!(db.settings().unwrap().steam_news_enabled);
    assert_eq!(db.counts().unwrap(), DataCounts::default());
    let (reset, cursor, open) = db.steam_news_state().unwrap();
    assert!(reset >= resumed);
    assert_eq!(cursor, None);
    assert!(open.is_empty());
}

#[test]
fn only_confirmed_price_change_permits_a_new_period_and_pending_toasts_are_stopped() {
    let mut db = Database::open_in_memory().unwrap();
    let start = enable(&db);
    let mut change = article(APP, 101, start);
    change.details.status = SteamNewsStatus::Overdue;
    assert_eq!(
        save(&mut db, start + 1, std::slice::from_ref(&change)).len(),
        1
    );
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
    change.details.status = SteamNewsStatus::Paid;
    assert!(save(&mut db, start + 2, &[change]).is_empty());
    assert!(db.pending_notifications().unwrap().is_empty());
    assert!(save(&mut db, start + 3, &[article(APP, 102, start + 1)]).is_empty());
    assert_eq!(
        save(&mut db, start + 4, &[article(APP, 103, start + 3)]).len(),
        1
    );
    assert_eq!(db.counts().unwrap().notification_history, 2);
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
}

#[test]
fn automatic_retention_protects_unread_cards_and_compacts_replay_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("retention.db");
    let mut db = Database::open(&path).unwrap();
    let start = enable(&db);
    let mut change = article(APP, 101, start);
    save(&mut db, start + 1, std::slice::from_ref(&change));
    change.details.status = SteamNewsStatus::Cancelled;
    save(&mut db, start + 2, &[change]);
    let sql = Connection::open(&path).unwrap();
    sql.execute_batch(
        "UPDATE campaigns SET expires_at_utc=datetime('now','-100 days');
                       UPDATE cleanup_schedule SET due_at=0;",
    )
    .unwrap();
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 0);
    db.mark_all_notifications_read().unwrap();
    sql.execute("UPDATE cleanup_schedule SET due_at=0", [])
        .unwrap();
    assert_eq!(db.cleanup_due().unwrap().unwrap().campaigns, 1);
    assert_eq!(db.counts().unwrap(), DataCounts::default());
    assert_eq!(
        sql.query_row("SELECT COUNT(*) FROM steam_news_offers", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(save(&mut db, start + 4, &[article(APP, 102, start + 3)]).is_empty());
    assert_eq!(
        sql.query_row(
            "SELECT absent_at FROM retired_publications WHERE source='steamNews'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        start + 4
    );
    sql.execute_batch(
        "UPDATE retired_publications SET absent_at=absent_at-366*86400;
         UPDATE cleanup_schedule SET due_at=0;",
    )
    .unwrap();
    assert_eq!(db.cleanup_due().unwrap().unwrap().markers_removed, 1);
    assert_eq!(
        save(&mut db, start + 6, &[article(APP, 103, start + 5)]).len(),
        1
    );
}
