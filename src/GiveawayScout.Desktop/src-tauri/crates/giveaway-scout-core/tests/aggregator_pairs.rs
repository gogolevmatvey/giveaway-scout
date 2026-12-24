use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    MobilePlatforms, NotificationRecord,
};
use rusqlite::Connection;

const STEAM: &str = "https://store.steampowered.com/app/5711280/";
const FANATICAL: &str = "https://www.fanatical.com/en/game/breathedge";

fn pair(destination: &str) -> [GiveawayItem; 2] {
    let (name, fsk, gp, suffix, fsk_id, gp_id) = match destination {
        STEAM => (
            "Vampire Party",
            "vampire-party",
            "vampire-party-steam-giveaway",
            "(Steam) Giveaway",
            "299",
            "3896",
        ),
        FANATICAL => (
            "Breathedge",
            "breathedge-steam-keys",
            "breathedge-steam-key-giveaway",
            "(Steam) Key Giveaway",
            "298",
            "2994",
        ),
        _ => unreachable!(),
    };
    let first = GiveawayItem {
        source: GiveawaySource::FreeSteamKeys,
        source_id: fsk_id.into(),
        url: format!("https://www.freesteamkeys.com/open/{fsk}"),
        title: name.into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: MobilePlatforms::None,
        is_dlc: false,
        details: None,
    };
    let second = GiveawayItem {
        source: GiveawaySource::GamerPower,
        source_id: gp_id.into(),
        url: format!("https://www.gamerpower.com/open/{gp}"),
        title: format!("{name} {suffix}"),
        ..first.clone()
    };
    [first, second]
}

fn configure(db: &Database, steam_db: bool) {
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.free_steam_keys_enabled = true;
    settings.gamer_power_enabled = true;
    settings.steam_db_enabled = steam_db;
    settings.mobile_games_notifications_enabled = true;
    db.update_settings(&settings).unwrap();
}

fn discover(db: &mut Database, listing: &GiveawayItem) -> Vec<GiveawayItem> {
    db.process_discovered_items(std::slice::from_ref(listing), &[listing.source])
        .unwrap()
        .new_items
}

fn assert_pair(db: &Database, destination: &str, first_id: &str) -> NotificationRecord {
    let mut cards = db.notifications().unwrap();
    assert_eq!(cards.len(), 1);
    let card = cards.remove(0);
    assert_eq!(card.id, first_id);
    assert_eq!(card.title, pair(destination)[0].title);
    assert_eq!(card.url, destination);
    assert_eq!(card.expires_at_utc, None);
    assert_ne!(card.origin_source, Some(GiveawaySource::SteamDb));
    assert_eq!(
        card.detected_sources,
        [GiveawaySource::FreeSteamKeys, GiveawaySource::GamerPower]
    );
    assert_eq!(card.delivery_state, "delivered");
    assert!(db.pending_notifications().unwrap().is_empty());
    assert!(db.next_fanatical_retry().unwrap().is_none());
    card
}

#[test]
fn vampire_party_needs_only_one_delivery_even_without_a_steamdb_offer() {
    let [fsk, gp] = pair(STEAM);
    for steam_db in [true, false] {
        for (first, second) in [(&fsk, &gp), (&gp, &fsk)] {
            let mut db = Database::open_in_memory().unwrap();
            configure(&db, steam_db);
            db.cache_redirect(&fsk.url, Some(STEAM), None).unwrap();
            let named_url = format!("{STEAM}Vampire_Party/");
            db.cache_redirect(&gp.url, Some(&named_url), None).unwrap();
            assert_eq!(discover(&mut db, first)[0].title, fsk.title);
            let original = db.pending_notifications().unwrap().remove(0);
            db.record_notification_delivered(&original.id).unwrap();
            for listing in [second, first, second] {
                assert!(discover(&mut db, listing).is_empty());
                let card = assert_pair(&db, STEAM, &original.id);
                assert_eq!(card.delivery_attempts, 1);
                assert_eq!(db.counts().unwrap().unread_notifications, 1);
            }
        }
    }
}

#[test]
fn breathedge_uses_matching_pages_only_after_one_unsuccessful_retry() {
    let [fsk, gp] = pair(FANATICAL);
    for (first, second) in [(&fsk, &gp), (&gp, &fsk)] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("profile.db");
        let mut db = Database::open(&path).unwrap();
        configure(&db, false);
        for item in [first, second] {
            db.cache_redirect(&item.url, Some(FANATICAL), None).unwrap();
        }
        db.record_fanatical_page("breathedge", None).unwrap();
        assert_eq!(discover(&mut db, first)[0].title, fsk.title);
        let original = db.pending_notifications().unwrap().remove(0);
        db.record_notification_delivered(&original.id).unwrap();
        assert!(discover(&mut db, second).is_empty());
        let due = db.next_fanatical_retry().unwrap().unwrap();
        drop(db);

        let mut db = Database::open(&path).unwrap();
        assert!(discover(&mut db, second).is_empty());
        assert_eq!(db.next_fanatical_retry().unwrap(), Some(due));
        assert_eq!(db.notifications().unwrap().len(), 1);
        assert!(db.pending_notifications().unwrap().is_empty());
        drop(db);
        Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE fanatical_waits SET due_utc='2000-01-01T00:00:00Z'",
                [],
            )
            .unwrap();
        let mut db = Database::open(&path).unwrap();
        let retry = db.due_fanatical_retries().unwrap().remove(0);
        db.record_fanatical_page("breathedge", None).unwrap();
        db.finish_fanatical_retry(&retry.id).unwrap();
        let card = assert_pair(&db, FANATICAL, &original.id);
        assert_eq!(card.origin_name.as_deref(), Some("Fanatical"));
        let alias = db.notification(&retry.id).unwrap().unwrap();
        assert_eq!(alias.campaign_id, card.campaign_id);
        assert_eq!(alias.delivery_attempts, 0);
        assert!(db.notification_for_delivery(&retry.id).unwrap().is_none());
        for item in [first, second] {
            assert!(discover(&mut db, item).is_empty());
        }
        assert_pair(&db, FANATICAL, &original.id);
    }
}

#[test]
fn a_new_pair_on_the_same_product_page_can_notify_again() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db, false);
    let [mut fsk, mut gp] = pair(STEAM);
    for item in [&fsk, &gp] {
        db.cache_redirect(&item.url, Some(STEAM), None).unwrap();
    }
    assert_eq!(discover(&mut db, &fsk).len(), 1);
    assert!(discover(&mut db, &gp).is_empty());
    let original = db.pending_notifications().unwrap().remove(0);
    db.record_notification_delivered(&original.id).unwrap();
    drop(db);

    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "UPDATE tracked_giveaways SET first_seen_utc='2020-01-01T00:00:00Z';
             UPDATE notification_history SET received_at_utc='2020-01-01T00:00:00Z';",
        )
        .unwrap();
    let mut db = Database::open(&path).unwrap();
    fsk.source_id = "500".into();
    gp.source_id = "4100".into();
    assert_eq!(discover(&mut db, &gp).len(), 1);
    assert!(discover(&mut db, &fsk).is_empty());
    assert_eq!(db.notifications().unwrap().len(), 2);
    let pending = db.pending_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_ne!(pending[0].id, original.id);
    assert_eq!(pending[0].detected_sources.len(), 2);
}

#[test]
fn same_app_cannot_hide_a_different_edition_raffle_or_mobile_offer() {
    let [fsk, gp] = pair(STEAM);
    for other in [
        GiveawayItem {
            title: "Vampire Party Deluxe (Steam) Giveaway".into(),
            ..gp.clone()
        },
        GiveawayItem {
            kind: GiveawayKind::Raffle,
            title: fsk.title.clone(),
            ..gp.clone()
        },
        GiveawayItem {
            mobile_platforms: MobilePlatforms::Android,
            is_dlc: false,
            title: fsk.title.clone(),
            ..gp.clone()
        },
    ] {
        let mut db = Database::open_in_memory().unwrap();
        configure(&db, true);
        for listing in [&fsk, &other] {
            db.cache_redirect(&listing.url, Some(STEAM), None).unwrap();
            assert_eq!(discover(&mut db, listing).len(), 1);
        }
        assert_eq!(db.notifications().unwrap().len(), 2);
    }
}

#[test]
fn old_pairs_use_first_discovery_times_and_survive_late_redirects_and_restart() {
    for (version, destination, delay_link) in [
        (23, STEAM, false),
        (23, FANATICAL, true),
        (28, STEAM, true),
        (28, FANATICAL, false),
    ] {
        for (second_at, matches) in [
            ("2020-01-01T01:00:00Z", true),
            ("2020-01-01T01:00:00.000001Z", false),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("profile.db");
            let mut db = Database::open(&path).unwrap();
            configure(&db, false);
            let [fsk, gp] = pair(destination);
            assert_eq!(discover(&mut db, &fsk).len(), 1);
            let first = db.pending_notifications().unwrap().remove(0);
            db.record_notification_delivered(&first.id).unwrap();
            assert_eq!(discover(&mut db, &gp).len(), 1);
            let second = db.pending_notifications().unwrap().remove(0);
            db.record_notification_delivered(&second.id).unwrap();
            db.mark_notification_read(&second.id).unwrap();
            let read = db.notification(&second.id).unwrap().unwrap().read_at_utc;
            db.cache_redirect(&fsk.url, Some(destination), None)
                .unwrap();
            if !delay_link {
                db.cache_redirect(&gp.url, Some(destination), None).unwrap();
            } else if version == 23 {
                db.cache_redirect(&gp.url, Some(&gp.url), None).unwrap();
            }
            drop(db);

            // Model two already delivered cards, absent from both current feeds.
            let sql = Connection::open(&path).unwrap();
            sql.execute("DELETE FROM schema_migrations WHERE version>?1", [version])
                .unwrap();
            sql.execute(
                "UPDATE tracked_giveaways SET first_seen_utc=CASE source
                 WHEN 'freeSteamKeys' THEN '2020-01-01T00:00:00Z' ELSE ?1 END",
                [second_at],
            )
            .unwrap();
            sql.execute_batch(
                "DELETE FROM steam_campaign_observations;
                 UPDATE campaigns SET title=(SELECT title FROM campaign_members
                    WHERE campaign_id=campaigns.id);
                 UPDATE notification_history SET
                    title=(SELECT title FROM campaigns WHERE anchor_history_id=notification_history.id),
                    received_at_utc=(SELECT first_seen_utc FROM tracked_giveaways
                        WHERE tracking_key=notification_history.tracking_key);",
            )
            .unwrap();
            drop(sql);

            let mut db = Database::open(&path).unwrap();
            if delay_link {
                assert_eq!(db.notifications().unwrap().len(), 2);
                assert!(db.pending_notifications().unwrap().is_empty());
                db.apply_resolved_url(&gp.url, destination).unwrap();
            }
            drop(db);
            let db = Database::open(&path).unwrap();
            assert!(db.pending_notifications().unwrap().is_empty());
            assert!(db.next_fanatical_retry().unwrap().is_none());
            let cards = db.notifications().unwrap();
            assert!(cards.iter().all(|card| card.title == fsk.title));
            if !matches {
                assert_eq!(cards.len(), 2);
                assert_eq!(db.counts().unwrap().unread_notifications, 1);
                continue;
            }
            let card = assert_pair(&db, destination, &first.id);
            assert_eq!(card.received_at_utc, "2020-01-01T00:00:00Z");
            assert_eq!(db.counts().unwrap().unread_notifications, 0);
            for id in [&first.id, &second.id] {
                let alias = db.notification(id).unwrap().unwrap();
                assert_eq!(alias.campaign_id, card.campaign_id);
                assert_eq!(alias.read_at_utc, read);
                assert!(db.notification_for_delivery(id).unwrap().is_none());
            }
        }
    }
}
