use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, GiveawaySource::*,
    InitialSyncMode, MonitoringOutcome, SourceCheckResult, apply_source_check_in_batch,
};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

fn configure(db: &Database) {
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.epic_games_store_enabled = true;
    settings.epic_games_country = Some("US".into());
    db.update_settings(&settings).unwrap();
}

fn entry(source: GiveawaySource, id: &str, url: &str) -> GiveawayItem {
    GiveawayItem {
        source,
        source_id: id.into(),
        url: url.into(),
        title: "Game".into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn check(db: &mut Database, source: GiveawaySource, items: &[GiveawayItem]) -> MonitoringOutcome {
    apply_source_check_in_batch(
        db,
        SourceCheckResult {
            checked_sources: vec![source],
            items: items.to_vec(),
            failures: vec![],
        },
        Some(1),
    )
    .unwrap()
}

fn discover(db: &mut Database, item: &GiveawayItem) -> MonitoringOutcome {
    check(db, item.source, std::slice::from_ref(item))
}

fn event() -> GiveawayItem {
    entry(GiveeClub, "event/42", "https://givee.club/en/event/42")
}

#[test]
fn v29_upgrade_preserves_read_history_without_creating_requests() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db);
    let link = entry(FreeSteamKeys, "100", &event().url);
    db.process_discovered_items(std::slice::from_ref(&link), &[FreeSteamKeys])
        .unwrap();
    let id = db.notifications().unwrap()[0].id.clone();
    db.mark_notification_read(&id).unwrap();
    db.record_notification_delivered(&id).unwrap();
    let history = db.notifications().unwrap();
    drop(db);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE origin_waits; DELETE FROM schema_migrations WHERE version=30;")
        .unwrap();
    for _ in 0..2 {
        let mut db = Database::open(&path).unwrap();
        let outcome = discover(&mut db, &link);
        assert!(outcome.confirmation_checks.is_empty());
        assert!(outcome.new_items.is_empty());
        assert_eq!(db.notifications().unwrap(), history);
        assert!(db.pending_notifications().unwrap().is_empty());
    }
}

#[test]
fn wait_survives_empty_checks_and_restart_and_only_the_matching_event_confirms() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db);
    let link = entry(
        FreeSteamKeys,
        "100",
        "https://www.freesteamkeys.com/open/100/",
    );
    db.cache_redirect(&link.url, Some("https://givee.club/ru/event/42"), None)
        .unwrap();
    let first = discover(&mut db, &link);
    assert_eq!(first.confirmation_checks, [GiveeClub]);
    assert!(first.new_items.is_empty());
    assert!(discover(&mut db, &link).confirmation_checks.is_empty());
    assert!(check(&mut db, GiveeClub, &[]).new_items.is_empty());
    drop(db);
    let mut db = Database::open(&path).unwrap();
    assert!(db.notifications().unwrap().is_empty());
    assert!(db.pending_notifications().unwrap().is_empty());
    let other = entry(GiveeClub, "event/43", "https://givee.club/en/event/43");
    assert_eq!(discover(&mut db, &other).new_items.len(), 1);
    let mut direct = event();
    direct.title = "Original".into();
    let confirmed = discover(&mut db, &direct);
    assert_eq!(confirmed.new_items.len(), 1);
    assert_eq!(confirmed.new_items[0].title, direct.title);
    assert_eq!(confirmed.new_items[0].url, direct.url);
    assert!(discover(&mut db, &link).new_items.is_empty());
    assert!(discover(&mut db, &direct).new_items.is_empty());
    assert_eq!(db.pending_notifications().unwrap().len(), 2);
}

#[test]
fn disabled_destination_never_releases_the_backlog_and_new_links_are_immediate() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let link = entry(FreeSteamKeys, "122", &event().url);
    assert_eq!(discover(&mut db, &link).confirmation_checks, [GiveeClub]);
    let mut settings = db.settings().unwrap();
    settings.givee_club_enabled = false;
    db.update_settings(&settings).unwrap();
    assert!(discover(&mut db, &link).new_items.is_empty());
    let new = entry(FreeSteamKeys, "123", "https://givee.club/en/event/45");
    assert_eq!(discover(&mut db, &new).new_items.len(), 1);
    assert_eq!(
        db.notifications().unwrap()[0].origin_source,
        Some(GiveeClub)
    );
    settings.givee_club_enabled = true;
    db.update_settings(&settings).unwrap();
    assert!(discover(&mut db, &event()).new_items.is_empty());
    assert_eq!(db.notifications().unwrap().len(), 1);
}

#[test]
fn steam_store_and_external_hosts_do_not_wait_for_steamdb() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let result = check(
        &mut db,
        FreeSteamKeys,
        &[
            entry(
                FreeSteamKeys,
                "1",
                "https://store.steampowered.com/app/1234/",
            ),
            entry(
                FreeSteamKeys,
                "2",
                "https://gleam.io/4cb3E/free-steam-keys-of-one-gun-guy",
            ),
        ],
    );
    assert!(result.confirmation_checks.is_empty());
    assert_eq!(result.new_items.len(), 2);
}

#[test]
fn each_source_gets_one_request_for_a_batch_of_identifiable_links() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let farm = entry(
        GamesForFarm,
        "game:91",
        "https://give.gamesforfarm.com/game?n=91",
    );
    let gp = entry(
        GamerPower,
        "195",
        "https://www.gamerpower.com/open/game-giveaway",
    );
    let links = [
        entry(FreeSteamKeys, "1", &farm.url),
        entry(
            FreeSteamKeys,
            "2",
            "https://give.gamesforfarm.com/game?n=92",
        ),
        entry(
            FreeSteamKeys,
            "3",
            "https://www.gamerpower.com/game-giveaway",
        ),
    ];
    let result = check(&mut db, FreeSteamKeys, &links);
    assert_eq!(result.confirmation_checks, [GamesForFarm, GamerPower]);
    assert!(result.new_items.is_empty());
    for item in [farm, gp] {
        assert_eq!(discover(&mut db, &item).new_items.len(), 1);
    }
    assert_eq!(db.counts().unwrap().unread_notifications, 2);
}

#[test]
fn clear_and_store_filter_cancel_waits_without_replaying_old_discoveries() {
    for clear in [true, false] {
        let mut db = Database::open_in_memory().unwrap();
        configure(&db);
        let link = entry(FreeSteamKeys, "100", &event().url);
        assert_eq!(discover(&mut db, &link).confirmation_checks, [GiveeClub]);
        if clear {
            db.clear_giveaway_data().unwrap();
        } else {
            let mut settings = db.settings().unwrap();
            settings.steam_notifications_enabled = false;
            db.update_settings(&settings).unwrap();
            settings.steam_notifications_enabled = true;
            db.update_settings(&settings).unwrap();
        }
        assert!(discover(&mut db, &link).confirmation_checks.is_empty());
        assert!(discover(&mut db, &event()).new_items.is_empty());
        assert!(db.notifications().unwrap().is_empty());
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_partial_first_sync_does_not_make_old_offers_new_on_recovery() {
    check_partial_sync(false);
    check_partial_sync(true);
}

#[cfg(any(windows, target_os = "linux"))]
fn check_partial_sync(resume: bool) {
    let mut db = Database::open_in_memory().unwrap();
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(if resume {
        InitialSyncMode::NotifyCurrent
    } else {
        InitialSyncMode::Silent
    });
    db.update_settings(&settings).unwrap();
    if resume {
        check(&mut db, Fanatical, &[]);
        assert!(db.source_tracking_initialized(Fanatical).unwrap());
        settings.steam_notifications_enabled = false;
        db.update_settings(&settings).unwrap();
        settings.steam_notifications_enabled = true;
        db.update_settings(&settings).unwrap();
    }
    let offer = |slug| {
        giveaway_scout_core::sources::fanatical_giveaway(
            slug,
            slug,
            "2099-12-15T14:00:00Z",
            OffsetDateTime::now_utc(),
        )
        .unwrap()
        .unwrap()
    };
    let result = apply_source_check_in_batch(
        &mut db,
        SourceCheckResult {
            checked_sources: vec![Fanatical],
            items: vec![offer("first")],
            failures: vec![giveaway_scout_core::SourceFailure {
                source: Fanatical,
                reason: giveaway_scout_core::SourceFailureReason::Timeout,
                message: "Second sort timed out".into(),
            }],
        },
        Some(1),
    )
    .unwrap();
    assert!(result.baseline_deferred);
    assert!(result.new_items.is_empty());
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    assert!(!db.source_tracking_initialized(Fanatical).unwrap());
    assert!(
        check(&mut db, Fanatical, &[offer("first"), offer("second")])
            .new_items
            .is_empty()
    );
    assert!(db.source_tracking_initialized(Fanatical).unwrap());
    assert_eq!(discover(&mut db, &offer("third")).new_items.len(), 1);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_second_unresolved_link_waits_even_when_the_first_has_no_history_yet() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let first = entry(
        FreeSteamKeys,
        "100",
        "https://www.fanatical.com/en/game/game",
    );
    let second = entry(
        GamerPower,
        "101",
        "https://www.gamerpower.com/open/game-giveaway",
    );
    assert_eq!(discover(&mut db, &first).confirmation_checks, [Fanatical]);
    assert!(discover(&mut db, &second).new_items.is_empty());
    assert!(db.notifications().unwrap().is_empty());
    assert!(db.next_fanatical_retry().unwrap().is_some());
    let direct = giveaway_scout_core::sources::fanatical_giveaway(
        "game",
        "Game",
        "2099-12-15T14:00:00Z",
        OffsetDateTime::now_utc(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(discover(&mut db, &direct).new_items.len(), 1);
    db.apply_resolved_url(&second.url, &direct.url).unwrap();
    assert_eq!(db.notifications().unwrap().len(), 1);
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
    assert!(db.next_fanatical_retry().unwrap().is_none());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_redirect_resolved_on_retry_still_requires_the_enabled_catalogue() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db);
    let first = entry(
        FreeSteamKeys,
        "100",
        "https://www.fanatical.com/en/game/other",
    );
    let second = entry(
        GamerPower,
        "101",
        "https://www.gamerpower.com/open/game-giveaway",
    );
    let mut settings = db.settings().unwrap();
    settings.fanatical_enabled = false;
    db.update_settings(&settings).unwrap();
    assert_eq!(discover(&mut db, &first).new_items.len(), 1);
    settings.fanatical_enabled = true;
    db.update_settings(&settings).unwrap();
    assert!(discover(&mut db, &second).new_items.is_empty());
    assert!(db.next_fanatical_retry().unwrap().is_some());
    drop(db);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE fanatical_waits SET due_utc='2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    let mut db = Database::open(&path).unwrap();
    let retry = db.due_fanatical_retries().unwrap().remove(0);
    let direct = giveaway_scout_core::sources::fanatical_giveaway(
        "different",
        "Another",
        "2099-12-15T14:00:00Z",
        OffsetDateTime::now_utc(),
    )
    .unwrap()
    .unwrap();
    db.apply_resolved_url(&second.url, &direct.url).unwrap();
    assert_eq!(
        db.finish_fanatical_retry(&retry.id).unwrap(),
        Some(Fanatical)
    );
    assert!(db.next_fanatical_retry().unwrap().is_none());
    assert_eq!(db.notifications().unwrap().len(), 1);
    assert_eq!(discover(&mut db, &direct).new_items.len(), 1);
    assert_eq!(db.notifications().unwrap().len(), 2);
}

fn epic_post(source: GiveawaySource, id: &str, url: &str) -> GiveawayItem {
    let mut listing = entry(source, id, url);
    listing.store = GameStore::EpicGames;
    listing
}

#[test]
fn migrated_wait_requires_a_fresh_post_and_survives_restart_and_country_change() {
    use giveaway_scout_core::storage::EpicProductStatus::{Rejected, Unavailable};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v35.db");
    let url = "https://store.epicgames.com/p/old";
    let post = epic_post(GamerPower, "120", url);
    {
        let mut db = Database::open(&path).unwrap();
        configure(&db);
        discover(&mut db, &post);
    }
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP TABLE epic_link_checks; DELETE FROM schema_migrations WHERE version=36;",
        )
        .unwrap();
    let unavailable = [(url.to_owned(), Unavailable)];
    let mut db = Database::open(&path).unwrap();
    assert!(
        db.settle_epic_products("US", &unavailable)
            .unwrap()
            .is_empty()
    );
    assert!(discover(&mut db, &post).new_items.is_empty());
    assert_eq!(
        db.settle_epic_products("US", &unavailable).unwrap().len(),
        1
    );
    let id = db.pending_notifications().unwrap()[0].id.clone();
    drop(db);

    let mut db = Database::open(&path).unwrap();
    assert_eq!(db.pending_epic_products("US").unwrap(), [url]);
    assert!(
        db.settle_epic_products("US", &unavailable)
            .unwrap()
            .is_empty()
    );
    let mut settings = db.settings().unwrap();
    settings.epic_games_country = Some("RU".into());
    db.update_settings(&settings).unwrap();
    let rejected = [(url.to_owned(), Rejected)];
    db.settle_epic_products("US", &rejected).unwrap();
    assert_eq!(db.notifications().unwrap()[0].id, id);
    assert_eq!(db.pending_epic_products("RU").unwrap(), [url]);
    db.settle_epic_products("RU", &rejected).unwrap();
    assert!(db.notification(&id).unwrap().is_none());
    assert!(db.pending_notifications().unwrap().is_empty());
    assert_eq!(db.counts().unwrap().unread_notifications, 0);
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    db.clear_giveaway_data().unwrap();
}

#[test]
fn late_epic_redirects_merge_visible_aliases_and_preserve_read_receipts() {
    use giveaway_scout_core::storage::EpicProductStatus::{Rejected, Unavailable};
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let posts = [
        epic_post(GiveeClub, "event/65", "https://givee.club/en/event/65"),
        epic_post(
            GamerPower,
            "130",
            "https://www.gamerpower.com/open/game-giveaway",
        ),
    ];
    let url = "https://store.epicgames.com/p/actual-game";
    let mut ids = Vec::new();
    for post in &posts {
        db.postpone_epic_link(&post.url).unwrap();
        discover(&mut db, post);
        assert_eq!(
            db.publish_unresolved_epic_links("US", post.source)
                .unwrap()
                .len(),
            1
        );
        let row = db.notifications().unwrap().remove(0);
        db.record_notification_delivered(&row.id).unwrap();
        ids.push(row.id);
    }
    assert_eq!(db.notifications().unwrap().len(), 2);
    db.mark_notification_read(&ids[1]).unwrap();
    for post in &posts {
        db.resolve_epic_link(&post.url, url).unwrap();
    }
    for post in &posts {
        discover(&mut db, post);
    }
    assert!(
        db.settle_epic_products("US", &[(url.to_owned(), Unavailable)])
            .unwrap()
            .is_empty()
    );
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, ids[0]);
    assert_eq!(history[0].url, url);
    assert!(history[0].read_at_utc.is_some());
    assert_eq!(db.notification(&ids[1]).unwrap().unwrap().url, url);
    assert_eq!(db.counts().unwrap().unread_notifications, 0);
    assert!(db.pending_notifications().unwrap().is_empty());
    db.settle_epic_products("US", &[(url.to_owned(), Rejected)])
        .unwrap();
    assert!(db.notifications().unwrap().is_empty());
    for id in &ids {
        assert!(db.notification(id).unwrap().is_none());
    }
    for post in &posts {
        assert!(discover(&mut db, post).new_items.is_empty());
    }
    assert!(db.pending_epic_products("US").unwrap().is_empty());
}

#[test]
fn epic_unavailable_does_not_release_unattempted_or_missing_posts() {
    use giveaway_scout_core::storage::EpicProductStatus::Unavailable;
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let a = epic_post(GamerPower, "100", "https://store.epicgames.com/p/one");
    let b = epic_post(GamerPower, "200", "https://store.epicgames.com/p/two");
    let c = epic_post(GiveeClub, "event/3", "https://store.epicgames.com/p/three");
    check(&mut db, GamerPower, &[a.clone(), b.clone()]);
    discover(&mut db, &c);
    check(&mut db, GiveeClub, &[]);
    let released = db
        .settle_epic_products("US", &[(a.url.clone(), Unavailable), (c.url, Unavailable)])
        .unwrap();
    assert_eq!(released.len(), 1);
    assert_eq!(released[0].url, a.url);
    assert_eq!(db.notifications().unwrap().len(), 1);
    assert_eq!(
        db.settle_epic_products("US", &[(b.url, Unavailable)])
            .unwrap()
            .len(),
        1
    );
    assert_eq!(db.notifications().unwrap().len(), 2);
}

#[test]
fn paused_epic_fallback_keeps_the_link_and_resumes_without_a_second_notification() {
    use giveaway_scout_core::storage::EpicProductStatus::{Rejected, Unavailable};
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let wrapper = "https://givee.club/en/event/95";
    let url = "https://store.epicgames.com/p/game";
    let other = "https://store.epicgames.com/p/other";
    let post = epic_post(GiveeClub, "event/95", wrapper);
    let direct = epic_post(GamerPower, "99", url);
    db.resolve_epic_link(wrapper, url).unwrap();
    discover(&mut db, &post);
    discover(&mut db, &direct);
    db.settle_epic_products("US", &[(url.into(), Unavailable)])
        .unwrap();
    let id = db.notifications().unwrap()[0].id.clone();
    let mut settings = db.settings().unwrap();
    settings.epic_games_store_enabled = false;
    db.update_settings(&settings).unwrap();
    assert!(db.pending_epic_products("US").unwrap().is_empty());
    assert_eq!(db.notification(&id).unwrap().unwrap().url, url);
    settings.epic_games_store_enabled = true;
    db.update_settings(&settings).unwrap();
    assert_eq!(db.pending_epic_products("US").unwrap(), [url]);
    assert!(db.resolve_epic_link(wrapper, other).unwrap());
    discover(&mut db, &post);
    assert_eq!(db.pending_epic_products("US").unwrap().len(), 2);
    db.settle_epic_products("US", &[(other.into(), Rejected)])
        .unwrap();
    assert_eq!(db.notifications().unwrap().len(), 1);
    assert_eq!(db.notification(&id).unwrap().unwrap().url, url);
    assert_eq!(db.pending_epic_products("US").unwrap(), [url]);
}

#[test]
fn epic_confirmation_uses_the_active_pc_promotion() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let mut link = entry(
        GamerPower,
        "803",
        "https://www.gamerpower.com/open/game-giveaway",
    );
    link.store = GameStore::EpicGames;
    let url = "https://store.epicgames.com/p/game";
    db.cache_redirect(&link.url, Some(url), None).unwrap();
    assert_eq!(
        discover(&mut db, &link).confirmation_checks,
        [EpicGamesStore]
    );
    assert_eq!(db.pending_epic_products("US").unwrap(), [url]);
    assert!(db.pending_epic_products("RU").unwrap().is_empty());
    assert!(db.notifications().unwrap().is_empty());
    let now = OffsetDateTime::now_utc();
    let mut direct = entry(
        EpicGamesStore,
        &format!(
            "namespace:offer:{}",
            (now - Duration::days(1)).unix_timestamp()
        ),
        url,
    );
    direct.store = GameStore::EpicGames;
    direct.details = Some((now + Duration::days(1)).format(&Rfc3339).unwrap());
    assert_eq!(discover(&mut db, &direct).new_items.len(), 1);
    assert!(db.pending_epic_products("US").unwrap().is_empty());
    assert_eq!(
        db.notifications().unwrap()[0].origin_source,
        Some(EpicGamesStore)
    );
    assert_eq!(db.notifications().unwrap()[0].detected_sources.len(), 2);
}

#[test]
fn pending_epic_products_keep_the_newest_64_distinct_current_links() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db);
    let listings = (1..=68)
        .map(|id| {
            let mut item = entry(
                GamerPower,
                &id.to_string(),
                &format!("https://www.gamerpower.com/open/game-{id}"),
            );
            item.store = GameStore::EpicGames;
            db.cache_epic_product_link(
                &item.url,
                &format!("https://store.epicgames.com/fr-FR/p/GAME-{id}/?ref=feed"),
            )
            .unwrap();
            item
        })
        .collect::<Vec<_>>();
    assert!(check(&mut db, GamerPower, &listings).new_items.is_empty());
    // One wrapper changed destination and another campaign has expired.
    db.cache_epic_product_link(&listings[67].url, "https://store.epicgames.com/p/other")
        .unwrap();
    drop(db);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE campaigns SET expires_at_utc='2000-01-01T00:00:00Z'
             WHERE id=(SELECT campaign_id FROM campaign_members WHERE source_id='67')",
            [],
        )
        .unwrap();
    let db = Database::open(&path).unwrap();
    let expected = (3..=66)
        .rev()
        .map(|id| format!("https://store.epicgames.com/p/game-{id}"))
        .collect::<Vec<_>>();
    assert_eq!(db.pending_epic_products("US").unwrap(), expected);
    let mut settings = db.settings().unwrap();
    settings.gamer_power_enabled = false;
    db.update_settings(&settings).unwrap();
    assert!(db.pending_epic_products("US").unwrap().is_empty());
}

#[test]
fn confirmed_external_link_releases_only_its_own_wait_once() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let mut external = event();
    let mut product = entry(
        GamerPower,
        "803",
        "https://www.gamerpower.com/open/game-giveaway",
    );
    for item in [&mut external, &mut product] {
        item.store = GameStore::EpicGames;
        db.postpone_epic_link(&item.url).unwrap();
        assert!(discover(&mut db, item).new_items.is_empty());
    }
    let ids = db.finish_external_epic_link(&external.url).unwrap();
    assert_eq!(ids.len(), 1);
    assert!(db.cached_redirect(&external.url).unwrap().is_none());
    assert!(db.next_epic_link_retry().unwrap().is_some());
    let pending = db.pending_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, ids[0]);
    assert_eq!(pending[0].url, external.url);
    assert_eq!(pending[0].delivery_state, "pending");
    assert!(
        db.finish_external_epic_link(&external.url)
            .unwrap()
            .is_empty()
    );
    assert!(discover(&mut db, &external).new_items.is_empty());
    let url = "https://store.epicgames.com/p/game";
    assert!(db.resolve_epic_link(&product.url, url).unwrap());
    assert!(
        db.finish_external_epic_link(&product.url)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.cached_redirect(&product.url)
            .unwrap()
            .unwrap()
            .url
            .as_deref(),
        Some(url)
    );
    assert_eq!(db.notifications().unwrap().len(), 1);
}

#[test]
fn external_resolution_never_replays_baselines_history_or_cancelled_waits() {
    let mut item = event();
    item.store = GameStore::EpicGames;
    for reason in ["baseline", "history", "country", "source", "store"] {
        let mut db = Database::open_in_memory().unwrap();
        if reason == "baseline" {
            let mut settings = db.settings().unwrap();
            settings.initial_sync_mode = Some(InitialSyncMode::Silent);
            settings.epic_games_store_enabled = true;
            settings.epic_games_country = Some("US".into());
            db.update_settings(&settings).unwrap();
        } else {
            configure(&db);
        }
        let mut settings = db.settings().unwrap();
        if reason == "history" {
            assert_eq!(discover(&mut db, &item).new_items.len(), 1);
            let id = db.notifications().unwrap()[0].id.clone();
            db.record_notification_delivered(&id).unwrap();
        }
        db.postpone_epic_link(&item.url).unwrap();
        assert!(discover(&mut db, &item).new_items.is_empty());
        match reason {
            "country" => settings.epic_games_country = Some("RU".into()),
            "source" => settings.givee_club_enabled = false,
            "store" => settings.epic_games_notifications_enabled = false,
            _ => {}
        }
        db.update_settings(&settings).unwrap();
        let history = db.notifications().unwrap();
        assert!(
            db.finish_external_epic_link(&item.url).unwrap().is_empty(),
            "{reason}"
        );
        assert!(db.cached_redirect(&item.url).unwrap().is_none());
        assert_eq!(db.notifications().unwrap(), history);
        assert!(db.pending_notifications().unwrap().is_empty());
    }
}

#[test]
fn unresolved_epic_links_keep_the_first_deadline_and_request_one_check_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db);
    let givee = event();
    let gp = entry(
        GamerPower,
        "803",
        "https://www.gamerpower.com/open/game-giveaway",
    );
    let start = OffsetDateTime::now_utc().unix_timestamp();
    for mut item in [givee.clone(), gp.clone()] {
        item.store = GameStore::EpicGames;
        db.postpone_epic_link(&item.url).unwrap();
        let result = discover(&mut db, &item);
        assert!(result.confirmation_checks.is_empty());
        assert!(result.new_items.is_empty());
        let previous = db
            .cached_redirect(&item.url)
            .unwrap()
            .unwrap()
            .retry_after_utc;
        db.postpone_epic_link(&item.url).unwrap();
        assert_eq!(
            previous,
            db.cached_redirect(&item.url)
                .unwrap()
                .unwrap()
                .retry_after_utc
        );
    }
    let due = db.next_epic_link_retry().unwrap().unwrap();
    assert!((start + 900..=OffsetDateTime::now_utc().unix_timestamp() + 900).contains(&due));
    drop(db);
    let mut db = Database::open(&path).unwrap();
    assert_eq!(db.next_epic_link_retry().unwrap(), Some(due));
    assert!(db.pending_epic_products("US").unwrap().is_empty());
    assert!(db.due_epic_links().unwrap().is_empty());
    let url = "https://store.epicgames.com/p/game";
    assert!(db.resolve_epic_link(&givee.url, url).unwrap());
    assert!(!db.resolve_epic_link(&gp.url, url).unwrap());
    assert_eq!(db.pending_epic_products("US").unwrap(), [url]);
    assert!(db.next_epic_link_retry().unwrap().is_none());
    assert!(check(&mut db, EpicGamesStore, &[]).new_items.is_empty());
    assert!(db.notifications().unwrap().is_empty());
    let mut direct = entry(
        EpicGamesStore,
        &format!("namespace:offer:{}", start - 3600),
        url,
    );
    direct.store = GameStore::EpicGames;
    direct.details = Some(
        (OffsetDateTime::now_utc() + Duration::hours(1))
            .format(&Rfc3339)
            .unwrap(),
    );
    assert_eq!(discover(&mut db, &direct).new_items.len(), 1);
    assert!(discover(&mut db, &direct).new_items.is_empty());
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].detected_sources.len(), 3);
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
    assert!(db.pending_epic_products("US").unwrap().is_empty());
}

#[test]
fn an_unresolved_epic_wait_cannot_attach_by_title_and_is_cancelled_on_region_change() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let mut item = event();
    item.store = GameStore::EpicGames;
    db.postpone_epic_link(&item.url).unwrap();
    assert!(discover(&mut db, &item).new_items.is_empty());
    let now = OffsetDateTime::now_utc();
    let mut direct = entry(
        EpicGamesStore,
        &format!("namespace:other:{}", now.unix_timestamp() - 3600),
        "https://store.epicgames.com/p/different-game",
    );
    direct.store = GameStore::EpicGames;
    direct.details = Some((now + Duration::hours(1)).format(&Rfc3339).unwrap());
    assert_eq!(discover(&mut db, &direct).new_items.len(), 1);
    assert_eq!(db.notifications().unwrap()[0].detected_sources.len(), 1);
    assert!(db.next_epic_link_retry().unwrap().is_some());
    let mut settings = db.settings().unwrap();
    settings.epic_games_country = Some("RU".into());
    db.update_settings(&settings).unwrap();
    assert!(db.next_epic_link_retry().unwrap().is_none());
    assert!(discover(&mut db, &item).new_items.is_empty());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn fanatical_must_report_the_product_itself_even_after_the_old_retry_window() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db);
    let direct = giveaway_scout_core::sources::fanatical_giveaway(
        "breathedge",
        "Breathedge",
        "2099-12-15T14:00:00Z",
        OffsetDateTime::now_utc(),
    )
    .unwrap()
    .unwrap();
    let link = entry(
        FreeSteamKeys,
        "100",
        "https://www.freesteamkeys.com/open/100/",
    );
    let second = entry(
        GamerPower,
        "101",
        "https://www.gamerpower.com/open/game-giveaway",
    );
    for item in [&link, &second] {
        db.cache_redirect(&item.url, Some(&direct.url), None)
            .unwrap();
    }
    assert_eq!(discover(&mut db, &link).confirmation_checks, [Fanatical]);
    assert!(discover(&mut db, &second).confirmation_checks.is_empty());
    assert!(check(&mut db, Fanatical, &[]).new_items.is_empty());
    assert!(db.notifications().unwrap().is_empty());
    drop(db);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE steam_campaign_observations SET observed_at_utc=datetime('now', '-1 hour')",
            [],
        )
        .unwrap();
    let mut db = Database::open(&path).unwrap();
    let result = discover(&mut db, &direct);
    assert_eq!(result.new_items.len(), 1);
    assert_eq!(result.new_items[0].title, direct.title);
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].origin_source, Some(Fanatical));
    assert_eq!(history[0].detected_sources.len(), 3);
    assert_eq!(history[0].expires_at_utc, direct.details);
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
    assert!(discover(&mut db, &direct).new_items.is_empty());
}
