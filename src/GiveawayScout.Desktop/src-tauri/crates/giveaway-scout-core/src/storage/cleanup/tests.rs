use super::*;
use crate::{GameStore, GiveawayItem, GiveawayKind, InitialSyncMode};
use GiveawaySource::*;

fn db() -> Database {
    let db = Database::open_in_memory().unwrap();
    db.update_settings(&AppSettings {
        initial_sync_mode: Some(InitialSyncMode::Silent),
        dlc_notifications_enabled: true,
        ..AppSettings::default()
    })
    .unwrap();
    db
}

fn item(source: GiveawaySource) -> GiveawayItem {
    GiveawayItem {
        source,
        source_id: "event/114".into(),
        url: "https://givee.club/en/event/114".into(),
        title: "Retirement fixture".into(),
        store: GameStore::Steam,
        kind: GiveawayKind::Giveaway,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn first(db: &mut Database, source: GiveawaySource) -> i64 {
    db.process_discovered_items(&[item(source)], &[source])
        .unwrap();
    db.connection
        .query_row("SELECT last_seen FROM campaign_members", [], |r| r.get(0))
        .unwrap()
}

fn missing(db: &mut Database, source: GiveawaySource, coverage: FeedCoverage, at: i64) {
    let settings = db.settings().unwrap();
    let tx = db.connection.transaction().unwrap();
    finish_feed(&tx, &settings, source, coverage, at).unwrap();
    tx.commit().unwrap();
}

fn force(db: &mut Database, now: i64) -> CleanupReport {
    db.connection
        .execute("UPDATE cleanup_schedule SET due_at=0", [])
        .unwrap();
    db.cleanup_at(now).unwrap().unwrap()
}

fn count(db: &Database, table: &str) -> i64 {
    db.connection
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn two_full_checks_a_day_apart_then_ninety_days_from_first_absence() {
    let mut db = db();
    let start = first(&mut db, GiveeClub) + 10;
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start);
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start + DAY - 1);
    missing(&mut db, GiveeClub, FeedCoverage::Partial, start + DAY);
    assert_eq!(force(&mut db, start + RETENTION).campaigns, 0);
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start + DAY);
    assert_eq!(force(&mut db, start + RETENTION - 1).campaigns, 0);
    let r = force(&mut db, start + RETENTION);
    assert_eq!((r.campaigns, r.notifications), (1, 0));
    assert_eq!(count(&db, "retired_publications"), 1);
    assert_eq!(count(&db, "campaign_members"), 0);
    assert_eq!(count(&db, "tracked_giveaways"), 0);
    assert!(
        db.cleanup_at(start + RETENTION + INTERVAL - 1)
            .unwrap()
            .is_none()
    );
    assert!(
        db.cleanup_at(start + RETENTION + INTERVAL)
            .unwrap()
            .is_some()
    );
    assert_eq!(force(&mut db, start + DAY + YEAR - 1).markers_removed, 0);
    assert_eq!(force(&mut db, start + DAY + YEAR).markers_removed, 1);
}

#[test]
fn reappearing_post_cancels_both_countdowns_and_an_alias_does_not_notify() {
    let mut db = db();
    let start = first(&mut db, GiveeClub) + 1;
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start);
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start + DAY);
    let reappeared = first(&mut db, GiveeClub);
    let cleared: bool = db
        .connection
        .query_row(
            "SELECT missing_since IS NULL AND absent_at IS NULL FROM campaign_members",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(cleared);
    assert_eq!(force(&mut db, start + RETENTION).campaigns, 0);
    // The second absence must start after both the cleanup and the new observation.
    let start = (start + RETENTION).max(reappeared) + 1;
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start);
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start + DAY);
    assert_eq!(force(&mut db, start + RETENTION - 1).campaigns, 0);
    assert_eq!(force(&mut db, start + RETENTION).campaigns, 1);
    db.process_discovered_items(&[], &[FreeSteamKeys]).unwrap();
    for source in [GiveeClub, FreeSteamKeys] {
        let result = db
            .process_discovered_items(&[item(source)], &[source])
            .unwrap();
        assert!(result.new_items.is_empty());
    }
    assert_eq!(force(&mut db, start + YEAR + DAY).markers_removed, 0);
    assert_eq!(count(&db, "retired_publications"), 2);
    assert_eq!(count(&db, "campaigns"), 0);
}

#[test]
fn a_partial_window_cannot_prove_absence_and_first_discovery_is_not_last_seen() {
    let mut db = db();
    let start = first(&mut db, SteamDb);
    db.connection
        .execute(
            "UPDATE tracked_giveaways SET first_seen_utc='2018-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    missing(&mut db, SteamDb, FeedCoverage::Primary, start + 1);
    missing(&mut db, SteamDb, FeedCoverage::Primary, start + DAY + 1);
    assert_eq!(force(&mut db, start + YEAR - 1).campaigns, 0);
    assert_eq!(force(&mut db, start + YEAR).campaigns, 1);
    assert_eq!(force(&mut db, start + YEAR * 3).markers_removed, 0);
}

#[test]
fn confirmed_absence_gets_ninety_days_even_after_a_long_gap_in_checks() {
    let mut db = db();
    let start = first(&mut db, GiveeClub) + YEAR - DAY * 3;
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start);
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start + DAY);
    assert_eq!(force(&mut db, start + RETENTION - 1).campaigns, 0);
    assert_eq!(force(&mut db, start + RETENTION).campaigns, 1);
}

#[test]
fn only_a_successful_dlc_listing_can_confirm_a_missing_dlc() {
    let mut db = db();
    let mut dlc = item(FreeSteamKeys);
    dlc.is_dlc = true;
    db.process_discovered_items(&[dlc], &[FreeSteamKeys])
        .unwrap();
    let start = OffsetDateTime::now_utc().unix_timestamp() + 10;
    for day in [0, 1] {
        missing(
            &mut db,
            FreeSteamKeys,
            FeedCoverage::Primary,
            start + DAY * day,
        );
    }
    assert_eq!(force(&mut db, start + RETENTION + DAY).campaigns, 0);
    for day in [2, 3] {
        missing(
            &mut db,
            FreeSteamKeys,
            FeedCoverage::Supplement(FreeSteamKeys),
            start + DAY * day,
        );
    }
    assert_eq!(force(&mut db, start + RETENTION + DAY * 2).campaigns, 1);
}

#[test]
fn filtering_by_country_is_not_evidence_of_disappearance() {
    let mut db = db();
    let mut offer = item(GiveeClub);
    offer.store = GameStore::EpicGames;
    db.process_discovered_items(std::slice::from_ref(&offer), &[GiveeClub])
        .unwrap();
    let start = OffsetDateTime::now_utc().unix_timestamp() + 10;
    for day in [0, 1] {
        missing(&mut db, GiveeClub, FeedCoverage::Primary, start + DAY * day);
        db.observe_filtered_publications(std::slice::from_ref(&offer))
            .unwrap();
    }
    assert_eq!(force(&mut db, start + RETENTION + DAY).campaigns, 0);
    assert_eq!(force(&mut db, start + YEAR).campaigns, 1);
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start + YEAR + 1);
    missing(
        &mut db,
        GiveeClub,
        FeedCoverage::Primary,
        start + YEAR + 1 + DAY,
    );
    db.observe_filtered_publications(&[offer]).unwrap();
    assert_eq!(force(&mut db, start + YEAR * 3).markers_removed, 0);
    assert_eq!(count(&db, "campaigns"), 0);
}

#[test]
fn a_retired_mobile_post_does_not_turn_into_a_pc_offer_when_devices_are_omitted() {
    use crate::MobilePlatforms;
    let mut db = db();
    let mut offer = item(GamerPower);
    offer.store = GameStore::EpicGames;
    offer.url = "https://www.gamerpower.com/open/test".into();
    offer.mobile_platforms = MobilePlatforms::Android;
    db.process_discovered_items(std::slice::from_ref(&offer), &[GamerPower])
        .unwrap();
    let start = OffsetDateTime::now_utc().unix_timestamp() + 1;
    assert_eq!(force(&mut db, start + YEAR).campaigns, 1);
    offer.mobile_platforms = MobilePlatforms::StoreOnly;
    db.process_discovered_items(std::slice::from_ref(&offer), &[GamerPower])
        .unwrap();
    assert_eq!(count(&db, "campaigns"), 0);
    offer.mobile_platforms = MobilePlatforms::None;
    db.process_discovered_items(&[offer], &[GamerPower])
        .unwrap();
    assert_eq!(count(&db, "campaigns"), 1);
}

#[test]
fn a_disabled_source_and_dlc_feed_cannot_end_a_game() {
    let mut db = db();
    let start = first(&mut db, FreeSteamKeys);
    for day in [1, 2] {
        missing(
            &mut db,
            FreeSteamKeys,
            FeedCoverage::Supplement(FreeSteamKeys),
            start + DAY * day,
        );
    }
    let mut settings = db.settings().unwrap();
    settings.free_steam_keys_enabled = false;
    db.update_settings(&settings).unwrap();
    for day in [3, 4] {
        missing(
            &mut db,
            FreeSteamKeys,
            FeedCoverage::Primary,
            start + DAY * day,
        );
    }
    assert_eq!(force(&mut db, start + RETENTION + 5 * DAY).campaigns, 0);
}

#[test]
fn outstanding_jobs_and_second_member_keep_undated_campaign() {
    let mut db = db();
    let start = first(&mut db, GiveeClub);
    first(&mut db, FreeSteamKeys);
    assert_eq!(count(&db, "campaigns"), 1);
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start + 1);
    missing(&mut db, GiveeClub, FeedCoverage::Primary, start + DAY + 1);
    let now = start + RETENTION + DAY;
    assert_eq!(force(&mut db, now).campaigns, 0);
    db.connection.execute("INSERT INTO origin_waits(tracking_key,target_source,target_key)
        SELECT tracking_key,'giveeClub','event/114' FROM campaign_members WHERE source='freeSteamKeys'",[]).unwrap();
    assert_eq!(force(&mut db, start + YEAR + DAY).campaigns, 0);
    db.connection
        .execute("DELETE FROM origin_waits", [])
        .unwrap();
    assert_eq!(force(&mut db, start + YEAR + DAY).campaigns, 1);
}
