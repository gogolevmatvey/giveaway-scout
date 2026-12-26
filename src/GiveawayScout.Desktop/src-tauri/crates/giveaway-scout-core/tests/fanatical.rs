use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    NotificationRecord,
};
use rusqlite::{Connection, params};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

const TITLE: &str = "Letter Quest: Grimm's Journey Remastered";
const SLUG: &str = "letter-quest-grimms-journey-remastered";
const PRODUCT: &str = "https://www.fanatical.com/en/game/letter-quest-grimms-journey-remastered";
const FSK: &str = "https://www.freesteamkeys.com/open/letter-quest-grimm-s-journey-remastered";
const GP: &str =
    "https://www.gamerpower.com/open/letter-quest-grimm-s-journey-remastered-steam-key-giveaway";

fn configure(db: &Database) {
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.steam_db_enabled = false;
    settings.free_steam_keys_enabled = true;
    settings.gamer_power_enabled = true;
    db.update_settings(&settings).unwrap();
}

fn discover(db: &mut Database, url: &str) -> Vec<GiveawayItem> {
    let (source, id, title) = match url {
        FSK => (GiveawaySource::FreeSteamKeys, "256", TITLE.to_owned()),
        GP => (
            GiveawaySource::GamerPower,
            "3843",
            format!("{TITLE} Steam Key Giveaway"),
        ),
        _ => panic!("missing test listing: {url}"),
    };
    let item = GiveawayItem {
        source,
        source_id: id.to_owned(),
        url: url.to_owned(),
        title,
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    };
    db.process_discovered_items(&[item], &[source])
        .unwrap()
        .new_items
}

fn confirm(db: &mut Database, days: i64) -> String {
    let end = (OffsetDateTime::now_utc() + Duration::days(days))
        .format(&Rfc3339)
        .unwrap();
    db.record_fanatical_page(SLUG, Some(&end)).unwrap();
    end
}

fn merged_card(db: &Database, first_id: &str, end: &str) -> NotificationRecord {
    let cards = db.notifications().unwrap();
    assert_eq!(cards.len(), 1);
    let card = cards.into_iter().next().unwrap();
    assert_eq!(card.id, first_id);
    assert_eq!(card.url, PRODUCT);
    assert_eq!(card.title, TITLE);
    assert_eq!(card.origin_source, None);
    assert_eq!(card.origin_name.as_deref(), Some("Fanatical"));
    assert_eq!(card.expires_at_utc.as_deref(), Some(end));
    assert_eq!(
        card.detected_sources,
        [GiveawaySource::FreeSteamKeys, GiveawaySource::GamerPower]
    );
    assert!(db.pending_notifications().unwrap().is_empty());
    assert!(db.next_fanatical_retry().unwrap().is_none());
    card
}

#[test]
fn one_delivery_across_independent_checks_in_either_order_without_steamdb() {
    for (first, second) in [(FSK, GP), (GP, FSK)] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("profile.db");
        let mut db = Database::open(&path).unwrap();
        configure(&db);
        db.cache_redirect(first, Some(PRODUCT), None).unwrap();
        let end = confirm(&mut db, 1);
        let new = discover(&mut db, first);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].title, TITLE);
        assert_eq!(new[0].url, PRODUCT);
        let card = db.pending_notifications().unwrap().remove(0);
        assert!(db.record_notification_delivered(&card.id).unwrap());
        drop(db);

        // Model checks 28 seconds apart without sleeping or sharing a runtime batch.
        Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE steam_campaign_observations SET
                 observed_at_utc=strftime('%Y-%m-%dT%H:%M:%fZ',observed_at_utc,'-28 seconds'),
                 observed_since_utc=strftime('%Y-%m-%dT%H:%M:%fZ',observed_since_utc,'-28 seconds')",
                [],
            )
            .unwrap();
        let mut db = Database::open(&path).unwrap();
        db.cache_redirect(second, Some(PRODUCT), None).unwrap();
        for listing in [second, first, second] {
            assert!(discover(&mut db, listing).is_empty());
        }
        let merged = merged_card(&db, &card.id, &end);
        assert_eq!(merged.received_at_utc, card.received_at_utc);
        assert_eq!(merged.delivery_attempts, 1);
        assert_eq!(db.counts().unwrap().unread_notifications, 1);
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn direct_fanatical_can_lead_or_confirm_the_two_aggregators() {
    for direct_first in [true, false] {
        let mut db = Database::open_in_memory().unwrap();
        let mut settings = db.settings().unwrap();
        settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
        settings.free_steam_keys_enabled = true;
        settings.gamer_power_enabled = true;
        settings.fanatical_enabled = true;
        db.update_settings(&settings).unwrap();
        let now = OffsetDateTime::now_utc();
        let end = (now + Duration::days(1)).format(&Rfc3339).unwrap();
        let offer = giveaway_scout_core::sources::fanatical_giveaway(SLUG, TITLE, &end, now)
            .unwrap()
            .unwrap();
        let check = |db: &mut Database| {
            db.process_discovered_items(std::slice::from_ref(&offer), &[GiveawaySource::Fanatical])
                .unwrap()
                .new_items
        };
        if direct_first {
            assert_eq!(check(&mut db).len(), 1);
        }
        db.cache_redirect(FSK, Some(PRODUCT), None).unwrap();
        db.cache_redirect(GP, Some(PRODUCT), None).unwrap();
        assert_eq!(discover(&mut db, FSK).len(), usize::from(!direct_first));
        let first = db.pending_notifications().unwrap().remove(0);
        db.record_notification_delivered(&first.id).unwrap();
        assert!(discover(&mut db, GP).is_empty());
        assert!(check(&mut db).is_empty());
        assert!(check(&mut db).is_empty());
        assert!(discover(&mut db, GP).is_empty());
        let cards = db.notifications().unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, first.id);
        assert_eq!(cards[0].origin_source, Some(GiveawaySource::Fanatical));
        assert_eq!(cards[0].expires_at_utc.as_deref(), Some(end.as_str()));
        assert_eq!(cards[0].detected_sources.len(), 3);
        assert!(db.pending_notifications().unwrap().is_empty());
        assert!(db.next_fanatical_retry().unwrap().is_none());
    }
}

#[test]
fn links_to_the_same_gamerpower_article_survive_store_confirmation() {
    for (first, second) in [(FSK, GP), (GP, FSK)] {
        let mut db = Database::open_in_memory().unwrap();
        configure(&db);
        db.cache_redirect(FSK, Some(&GP.replace("/open/", "/")), None)
            .unwrap();
        db.cache_redirect(GP, Some(PRODUCT), None).unwrap();
        let end = confirm(&mut db, 1);
        assert_eq!(discover(&mut db, first).len(), 1);
        let card = db.pending_notifications().unwrap().remove(0);
        db.record_notification_delivered(&card.id).unwrap();
        for listing in [second, first, second] {
            assert!(discover(&mut db, listing).is_empty());
        }
        merged_card(&db, &card.id, &end);
    }
}

#[test]
fn distinct_destinations_never_merge_or_delay_on_title_alone() {
    for destination in [
        "https://www.fanatical.com/en/game/letter-quest-deluxe",
        "https://givee.club/event/1506",
    ] {
        let mut db = Database::open_in_memory().unwrap();
        configure(&db);
        db.cache_redirect(GP, Some(PRODUCT), None).unwrap();
        db.cache_redirect(FSK, Some(destination), None).unwrap();
        assert_eq!(discover(&mut db, GP).len(), 1);
        assert_eq!(discover(&mut db, FSK).len(), 1);
        assert_eq!(db.pending_notifications().unwrap().len(), 2);
        assert!(db.next_fanatical_retry().unwrap().is_none());
    }
}

#[test]
fn sold_out_stops_pending_delivery_and_next_period_gets_its_own_card() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    db.cache_redirect(FSK, Some(PRODUCT), None).unwrap();
    db.cache_redirect(GP, Some(PRODUCT), None).unwrap();
    confirm(&mut db, 1);
    assert_eq!(discover(&mut db, FSK).len(), 1);
    assert!(discover(&mut db, GP).is_empty());
    let old = db.pending_notifications().unwrap().remove(0);
    db.record_fanatical_page(SLUG, Some("sold_out")).unwrap();
    assert!(db.notification_for_delivery(&old.id).unwrap().is_none());
    assert!(discover(&mut db, GP).is_empty());
    assert_eq!(db.notifications().unwrap().len(), 1);
    let end = confirm(&mut db, 2);
    assert_eq!(discover(&mut db, FSK).len(), 1);
    assert!(discover(&mut db, GP).is_empty());
    let pending = db.pending_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_ne!(pending[0].id, old.id);
    assert_eq!(pending[0].expires_at_utc, Some(end));
    assert_eq!(db.notifications().unwrap().len(), 2);
}

#[test]
fn first_observation_after_sellout_does_not_hide_the_next_period() {
    for url in [FSK, GP] {
        let mut db = Database::open_in_memory().unwrap();
        configure(&db);
        db.cache_redirect(url, Some(PRODUCT), None).unwrap();
        db.record_fanatical_page(SLUG, Some("sold_out")).unwrap();
        assert!(discover(&mut db, url).is_empty());
        assert!(db.notifications().unwrap().is_empty());
        confirm(&mut db, 1);
        assert_eq!(discover(&mut db, url).len(), 1);
        assert_eq!(db.pending_notifications().unwrap().len(), 1);
    }
}

#[test]
fn unresolved_first_wrapper_holds_the_second_even_with_a_verified_deadline() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    assert_eq!(discover(&mut db, GP).len(), 1);
    let first = db.notifications().unwrap().remove(0);
    db.record_notification_delivered(&first.id).unwrap();
    db.cache_redirect(FSK, Some(PRODUCT), None).unwrap();
    let end = confirm(&mut db, 1);
    assert!(discover(&mut db, FSK).is_empty());
    assert!(db.next_fanatical_retry().unwrap().is_some());
    db.process_discovered_items(&[], &[GiveawaySource::GamerPower])
        .unwrap();
    db.apply_resolved_url(GP, PRODUCT).unwrap();
    merged_card(&db, &first.id, &end);
}

#[test]
fn steam_switch_cancels_the_hidden_fanatical_retry_without_replaying_the_pair() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    db.cache_redirect(FSK, Some(PRODUCT), None).unwrap();
    db.record_fanatical_page(SLUG, None).unwrap();
    assert_eq!(discover(&mut db, FSK).len(), 1);
    let first = db.pending_notifications().unwrap().remove(0);
    db.record_notification_delivered(&first.id).unwrap();
    assert!(discover(&mut db, GP).is_empty());
    assert!(db.next_fanatical_retry().unwrap().is_some());

    let mut settings = db.settings().unwrap();
    settings.steam_notifications_enabled = false;
    db.update_settings(&settings).unwrap();
    assert!(db.next_fanatical_retry().unwrap().is_none());
    assert!(db.pending_redirects(10).unwrap().is_empty());
    settings.steam_notifications_enabled = true;
    db.update_settings(&settings).unwrap();
    assert!(discover(&mut db, GP).is_empty());
    assert!(discover(&mut db, GP).is_empty());
    assert!(db.next_fanatical_retry().unwrap().is_none());
    assert!(db.pending_notifications().unwrap().is_empty());
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, first.id);
    assert_eq!(history[0].delivery_state, "delivered");
}

#[test]
fn second_message_waits_once_across_restart_then_merges_or_becomes_deliverable() {
    for confirmed in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("profile.db");
        let mut db = Database::open(&path).unwrap();
        configure(&db);
        db.cache_redirect(FSK, Some(PRODUCT), None).unwrap();
        db.record_fanatical_page(SLUG, None).unwrap();
        assert_eq!(discover(&mut db, FSK).len(), 1);
        let first = db.pending_notifications().unwrap().remove(0);
        db.record_notification_delivered(&first.id).unwrap();
        // A matching title cannot replace an unresolved destination.
        assert!(discover(&mut db, GP).is_empty());
        let due = db.next_fanatical_retry().unwrap().unwrap();
        drop(db);
        let mut db = Database::open(&path).unwrap();
        assert!(discover(&mut db, GP).is_empty());
        assert_eq!(db.next_fanatical_retry().unwrap(), Some(due));
        assert!(db.due_fanatical_retries().unwrap().is_empty());
        assert_eq!(db.notifications().unwrap().len(), 1);
        assert_eq!(db.counts().unwrap().unread_notifications, 1);
        assert!(db.pending_notifications().unwrap().is_empty());
        drop(db);

        let sqlite = Connection::open(&path).unwrap();
        let wait: i64 = sqlite
            .query_row(
                "SELECT CAST(round((julianday(w.due_utc)-julianday(h.received_at_utc))*86400) AS INTEGER)
                 FROM fanatical_waits w JOIN notification_history h ON h.id=w.notification_id",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(wait, 900);
        sqlite
            .execute(
                "UPDATE fanatical_waits SET due_utc='2000-01-01T00:00:00Z'",
                [],
            )
            .unwrap();
        drop(sqlite);
        let mut db = Database::open(&path).unwrap();
        let mut retries = db.due_fanatical_retries().unwrap();
        assert_eq!(retries.len(), 1);
        let retry = retries.remove(0);
        assert!(retry.urls.iter().any(|url| url == FSK));
        assert!(retry.urls.iter().any(|url| url == GP));
        assert!(db.notification_for_delivery(&retry.id).unwrap().is_none());
        if confirmed {
            db.apply_resolved_url(GP, PRODUCT).unwrap();
            let end = confirm(&mut db, 1);
            db.finish_fanatical_retry(&retry.id).unwrap();
            let merged = merged_card(&db, &first.id, &end);
            let alias = db.notification(&retry.id).unwrap().unwrap();
            assert_eq!(alias.campaign_id, merged.campaign_id);
            assert_eq!(alias.delivery_state, "delivered");
        } else {
            db.record_fanatical_page(SLUG, None).unwrap();
            db.finish_fanatical_retry(&retry.id).unwrap();
            assert_eq!(db.notifications().unwrap().len(), 2);
            let pending = db.pending_notifications().unwrap();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].id, retry.id);
            assert_eq!(pending[0].title, TITLE);
            db.record_notification_delivered(&retry.id).unwrap();
        }
        db.finish_fanatical_retry(&retry.id).unwrap();
        assert!(discover(&mut db, GP).is_empty());
        assert!(db.next_fanatical_retry().unwrap().is_none());
        assert!(db.pending_notifications().unwrap().is_empty());
    }
}

#[test]
fn v23_self_redirect_is_rechecked_and_both_activations_survive_late_confirmation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db);
    let settings = db.settings().unwrap();
    db.cache_redirect(FSK, Some(PRODUCT), None).unwrap();
    db.cache_redirect(GP, Some(GP), None).unwrap();
    assert_eq!(discover(&mut db, FSK).len(), 1);
    let first = db.notifications().unwrap().remove(0);
    db.mark_notification_read(&first.id).unwrap();
    let read_at = db.notification(&first.id).unwrap().unwrap().read_at_utc;
    assert_eq!(discover(&mut db, GP).len(), 1);
    let second = db.pending_notifications().unwrap().remove(0);
    db.record_notification_delivered(&second.id).unwrap();
    drop(db);

    let sqlite = Connection::open(&path).unwrap();
    sqlite
        .execute_batch(
            "DROP TABLE fanatical_waits;
             DROP TABLE fanatical_pages;
             DELETE FROM schema_migrations WHERE version>=24;
             UPDATE campaigns SET origin_name=NULL WHERE origin_name='Fanatical';",
        )
        .unwrap();
    let raw = format!("{TITLE} Steam Key Giveaway");
    sqlite
        .execute(
            "UPDATE campaigns SET title=?1 WHERE anchor_history_id=?2",
            params![raw, second.id],
        )
        .unwrap();
    sqlite
        .execute(
            "UPDATE notification_history SET title=?1 WHERE id=?2",
            params![raw, second.id],
        )
        .unwrap();
    drop(sqlite);

    let mut db = Database::open(&path).unwrap();
    assert_eq!(db.pending_redirects(10).unwrap(), [GP]);
    assert_eq!(db.fanatical_slug(FSK).unwrap().as_deref(), Some(SLUG));
    assert_eq!(db.notification(&second.id).unwrap().unwrap().title, TITLE);
    db.apply_resolved_url(GP, PRODUCT).unwrap();
    let cards = db.notifications().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, first.id);
    assert_eq!(cards[0].expires_at_utc, None);
    assert!(db.pending_notifications().unwrap().is_empty());
    let end = confirm(&mut db, 1);
    drop(db);

    let db = Database::open(&path).unwrap();
    assert_eq!(db.settings().unwrap(), settings);
    assert_eq!(db.counts().unwrap().unread_notifications, 0);
    assert!(db.pending_redirects(10).unwrap().is_empty());
    let merged = merged_card(&db, &first.id, &end);
    assert_eq!(merged.received_at_utc, first.received_at_utc);
    for id in [&first.id, &second.id] {
        let alias = db.notification(id).unwrap().unwrap();
        assert_eq!(alias.campaign_id, merged.campaign_id);
        assert_eq!(alias.url, PRODUCT);
        assert_eq!(alias.read_at_utc, read_at);
        assert_eq!(alias.delivery_state, "delivered");
        assert!(db.notification_for_delivery(id).unwrap().is_none());
    }
}
