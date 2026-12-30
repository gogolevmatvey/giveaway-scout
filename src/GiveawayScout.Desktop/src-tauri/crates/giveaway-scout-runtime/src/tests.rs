use std::sync::atomic::{AtomicUsize, Ordering};

use giveaway_scout_core::{GameStore, GiveawayItem, GiveawayKind, InitialSyncMode, SourcePhase};
use tokio::sync::Semaphore;

use super::*;
use crate::epic_regions::{EpicRegionLookup, Restrictions};

mod cleanup;
mod epic_products;
mod epic_repairs;
mod games_for_farm;
mod gog;

#[tokio::test]
#[ignore = "Read the four public lists using the production transport and an in-memory profile"]
async fn live_feed_revalidation_through_runtime() {
    let db = database(Some(InitialSyncMode::Silent));
    let mut settings = db.lock().unwrap().settings().unwrap();
    settings.givee_club_enabled = false;
    settings.free_steam_keys_enabled = true;
    settings.gamer_power_enabled = true;
    settings.dlc_notifications_enabled = true;
    // Keep only the list downloads live, without any regional store or browser checks.
    settings.steam_country = None;
    db.lock().unwrap().update_settings(&settings).unwrap();
    let mut deps = RuntimeDependencies::production(Arc::new(|_, _| Ok(())), Arc::new(|_| {}));
    deps.disable_epic_region_lookup_for_fixtures();
    deps.resolver = Arc::new(NoResolver);
    deps.set_fanatical_lookup(|_| Box::pin(async { None }));
    let runtime = Runtime::new(db, deps).unwrap();
    let fetcher = runtime.fetcher.lock().unwrap().clone();
    let mut waiting = DeliveryWait::new();
    for (phase, manual) in [("first", false), ("scheduled", false), ("manual", true)] {
        // Move only the scheduler past the next due time. Cache age is real.
        let (_, launches) = runtime
            .coordinator
            .lock()
            .unwrap()
            .start(manual, Instant::now() + Duration::from_secs(3_601));
        assert_eq!(launches.len(), 2);
        let requests = RequestBatch {
            manual,
            ..Default::default()
        };
        for launch in launches {
            let completed = runtime
                .fetch_check(fetcher.as_ref(), launch.token, None, &settings, &requests)
                .await;
            let full = completed.feeds.iter().filter(|feed| feed.full()).count();
            let reused = completed
                .feeds
                .iter()
                .filter(|feed| !feed.full() && feed.not_modified == 1)
                .count();
            let bytes: usize = completed.feeds.iter().map(|feed| feed.bytes).sum();
            let report = runtime
                .apply_completed_check(completed, &mut waiting, [None; 2])
                .unwrap()
                .unwrap();
            let outcome = report.outcome.unwrap();
            println!(
                "{phase} {:?}: full={full} reused={reused} bytes={bytes} new={} delivered={}",
                report.source,
                outcome.new_items.len(),
                report.delivery.delivered
            );
            assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
            assert_eq!(full + reused, 2);
            if phase != "scheduled" {
                assert_eq!(full, 2);
            }
            if phase == "first" || reused == 2 {
                assert!(outcome.new_items.is_empty());
                assert_eq!(report.delivery.delivered, 0);
            }
        }
    }
}

#[tokio::test]
#[ignore = "Live Steam PICS and regional store check during the December 2026 promotions"]
async fn live_steam_packages_from_dlc() {
    struct Listings(HttpPageFetcher);
    impl SourceFetcher for Listings {
        fn steam_pages(&self) -> Option<&HttpPageFetcher> {
            Some(&self.0)
        }
        fn check(&self, source: GiveawaySource, _: Option<String>) -> SourceFuture<'_> {
            Box::pin(async move {
                SourceCheckResult {
                    checked_sources: vec![source],
                    ..Default::default()
                }
            })
        }
        fn dlc_feed(&self, source: GiveawaySource) -> Option<SourceFuture<'_>> {
            Some(Box::pin(async move {
                let items = ["222621", "4680240", "844890"]
                    .into_iter()
                    .map(|app| GiveawayItem {
                        url: format!("https://store.steampowered.com/app/{app}/"),
                        is_dlc: true,
                        ..item(source, app)
                    })
                    .collect();
                SourceCheckResult {
                    checked_sources: vec![source],
                    items,
                    failures: vec![],
                }
            }))
        }
    }
    let database = Database::open_in_memory().unwrap();
    database
        .update_settings(&AppSettings {
            initial_sync_mode: Some(InitialSyncMode::NotifyCurrent),
            steam_country: Some("RU".into()),
            steam_db_enabled: false,
            givee_club_enabled: false,
            games_for_farm_enabled: false,
            zeros_enabled: false,
            fanatical_enabled: false,
            gamer_power_enabled: true,
            free_steam_keys_enabled: true,
            dlc_notifications_enabled: false,
            ..Default::default()
        })
        .unwrap();
    let db = Arc::new(Mutex::new(database));
    let fetcher = Arc::new(Listings(HttpPageFetcher::with_policy(15, 0).unwrap()));
    let hits = Arc::new(AtomicUsize::new(0));
    let copy = hits.clone();
    let rt = Runtime::new(
        db.clone(),
        dependencies(
            fetcher,
            Arc::new(move |_, _| {
                copy.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    let report = rt.clone().run(RunMode::Once).await.unwrap();
    for c in report.completions {
        assert!(c.outcome.unwrap().failures.is_empty())
    }
    let db = db.lock().unwrap();
    let records = db.notifications().unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].title, "Train Simulator Classic");
    assert_eq!(
        records[0].claim_page_title.as_deref(),
        Some("The Holiday Express")
    );
    assert_eq!(records[0].url, "https://store.steampowered.com/app/222621/");
    assert_eq!(hits.load(Ordering::Relaxed), 1);
    assert_eq!(records[0].detected_sources.len(), 2);
    assert!(db.next_steam_check().unwrap().is_none());
}

#[tokio::test]
async fn steam_retry_delivers_one_game_and_reports_it_without_a_second_feed_check() {
    use giveaway_scout_core::{
        SteamCandidate,
        steam_offers::{PicsPackage, SteamOffer},
    };
    let db = Database::open_in_memory().unwrap();
    db.update_settings(&AppSettings {
        initial_sync_mode: Some(InitialSyncMode::NotifyCurrent),
        steam_country: Some("RU".into()),
        dlc_notifications_enabled: false,
        gamer_power_enabled: true,
        ..Default::default()
    })
    .unwrap();
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let source = GiveawaySource::GamerPower;
    let mut entry = SteamCandidate {
        item: GiveawayItem {
            url: "https://store.steampowered.com/app/20/".into(),
            is_dlc: true,
            ..item(source, "20")
        },
        offer: Some(SteamOffer {
            app_id: 20,
            package_id: 30,
            parent_id: 10,
            dlc_title: "Expansion".into(),
            parent_title: Some("Base game".into()),
            deadline: now + 3600,
        }),
        package: None,
        game: None,
        start: None,
    };
    assert!(
        db.apply_steam_offers(source, "RU", &[entry.clone()], true)
            .unwrap()
            .is_empty()
    );
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let rt = Runtime::new(
        Arc::new(Mutex::new(db)),
        dependencies(
            Arc::new(StaticFetcher(vec![])),
            Arc::new(move |record, _| {
                assert_eq!(record.title, "Base game");
                assert_eq!(record.claim_page_title.as_deref(), Some("Expansion"));
                counter.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    entry.start = Some(now - 60);
    entry.game = Some(true);
    entry.package = Some(PicsPackage {
        id: 30,
        change_number: 1,
        start: now - 60,
        expiry: now + 3600,
        promotion: true,
        appids: vec![10, 20],
    });
    let retry = || {
        rt.apply_steam_retry(
            source,
            steam_checks::SteamBatch {
                country: "RU".into(),
                candidates: vec![entry.clone()],
            },
            &DeliveryWait::new(),
        )
        .unwrap()
    };
    let report = retry().unwrap();
    assert_eq!(report.delivery.delivered, 1);
    let outcome = report.outcome.unwrap();
    assert!(!outcome.check_performed);
    assert_eq!(outcome.new_items.len(), 1);
    assert!(retry().is_none());
    assert_eq!(hits.load(Ordering::Relaxed), 1);
}

#[test]
fn source_failure_diagnostics_escape_controls_in_log_messages() {
    let result = Ok(MonitoringOutcome {
        failures: vec![SourceFailure {
            source: GiveawaySource::FreeSteamKeys,
            message: "Игра 🎮\tцена\r\nдетали\u{7f}\u{85}ok".into(),
            reason: SourceFailureReason::InvalidFeed,
        }],
        ..MonitoringOutcome::default()
    });
    let messages = check_result_diagnostics(&result);
    assert_eq!(messages[0].0, log::Level::Warn);
    assert_eq!(
        messages[0].1,
        r"giveaway source check failed: FreeSteamKeys: Игра 🎮\tцена\r\nдетали\u{7f}\u{85}ok"
    );
}

struct NoResolver;
impl RedirectResolver for NoResolver {
    fn resolve_batch(&self, urls: Vec<String>) -> RedirectLookup<'_> {
        Box::pin(async move {
            urls.into_iter()
                .map(|url| (url, Err("fixture has no redirect".to_owned())))
                .collect()
        })
    }
}

struct StaticFetcher(Vec<GiveawayItem>);
impl SourceFetcher for StaticFetcher {
    fn check(&self, source: GiveawaySource, _: Option<String>) -> SourceFuture<'_> {
        Box::pin(async move {
            SourceCheckResult {
                checked_sources: vec![source],
                items: self
                    .0
                    .iter()
                    .filter(|item| item.source == source)
                    .cloned()
                    .collect(),
                failures: vec![],
            }
        })
    }
}

fn item(source: GiveawaySource, id: &str) -> GiveawayItem {
    GiveawayItem {
        source,
        source_id: id.to_owned(),
        title: format!("Fixture {id}"),
        url: format!("https://givee.club/en/event/{id}"),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn database(mode: Option<InitialSyncMode>) -> SharedDatabase {
    let database = Database::open_in_memory().unwrap();
    let settings = AppSettings {
        initial_sync_mode: mode,
        givee_club_enabled: true,
        games_for_farm_enabled: false,
        zeros_enabled: false,
        free_steam_keys_enabled: false,
        gamer_power_enabled: false,
        steam_db_enabled: false,
        fanatical_enabled: false,
        ..AppSettings::default()
    };
    database.update_settings(&settings).unwrap();
    Arc::new(Mutex::new(database))
}

fn dependencies(
    fetcher: Arc<dyn SourceFetcher>,
    sink: NotificationSink,
    observer: RuntimeObserver,
) -> RuntimeDependencies {
    RuntimeDependencies {
        fetcher_factory: Arc::new(move |_| Ok(fetcher.clone())),
        resolver: Arc::new(NoResolver),
        notification_sink: sink,
        observer,
        fail_on_delivery_error: false,
        epic_region_lookup: None,
        gog_lookup: None,
        fanatical_lookup: Some(|_| Box::pin(async { None })),
        fanatical_source: Some(|| Box::pin(async { Ok(Vec::new()) })),
    }
}

#[tokio::test]
async fn supplemental_feeds_follow_enabled_sources_region_and_dlc_switch() {
    #[derive(Default)]
    struct Probe {
        dlc: Mutex<Vec<GiveawaySource>>,
        regions: Mutex<Vec<String>>,
    }
    fn empty(source: GiveawaySource) -> SourceFuture<'static> {
        Box::pin(async move {
            SourceCheckResult {
                checked_sources: vec![source],
                ..Default::default()
            }
        })
    }
    impl SourceFetcher for Probe {
        fn check(&self, source: GiveawaySource, country: Option<String>) -> SourceFuture<'_> {
            if source == GiveawaySource::EpicGamesStore {
                self.regions.lock().unwrap().push(country.unwrap());
            }
            empty(source)
        }
        fn dlc_feed(&self, source: GiveawaySource) -> Option<SourceFuture<'_>> {
            self.dlc.lock().unwrap().push(source);
            Some(empty(source))
        }
    }
    let db = database(Some(InitialSyncMode::Silent));
    let probe = Arc::new(Probe::default());
    for (enabled, steam, epic, country) in [
        (false, false, true, "RU"),
        (true, false, true, "RU"),
        (true, true, true, "RO"),
        (false, true, true, "RO"),
        (false, false, false, "RU"),
    ] {
        {
            let db = db.lock().unwrap();
            let mut settings = db.settings().unwrap();
            settings.gamer_power_enabled = true;
            settings.free_steam_keys_enabled = false;
            settings.dlc_notifications_enabled = enabled;
            settings.steam_country = Some("RU".into());
            settings.steam_notifications_enabled = steam;
            settings.epic_games_notifications_enabled = epic;
            settings.epic_games_country = Some(country.into());
            settings.epic_games_store_enabled = country == "RU";
            db.update_settings(&settings).unwrap();
        }
        let runtime = Runtime::new(
            db.clone(),
            dependencies(probe.clone(), Arc::new(|_, _| Ok(())), Arc::new(|_| {})),
        )
        .unwrap();
        runtime.run(RunMode::Once).await.unwrap();
    }
    assert_eq!(*probe.regions.lock().unwrap(), ["RU", "RU"]);
    assert_eq!(*probe.dlc.lock().unwrap(), [GiveawaySource::GamerPower; 3]);
}

#[tokio::test]
async fn stale_mixed_response_between_save_and_reconfigure_keeps_store_baseline() {
    let source = GiveawaySource::GiveeClub;
    for store in [GameStore::Steam, GameStore::EpicGames] {
        let db = database(Some(InitialSyncMode::NotifyCurrent));
        let mut settings = db.lock().unwrap().settings().unwrap();
        settings.steam_notifications_enabled = store != GameStore::Steam;
        settings.epic_games_notifications_enabled = store != GameStore::EpicGames;
        {
            let mut db = db.lock().unwrap();
            db.update_settings(&settings).unwrap();
            db.process_discovered_items(&[], &[source]).unwrap();
        }
        let current = GiveawayItem {
            store,
            ..item(source, "101")
        };
        let runtime = Runtime::new(
            db.clone(),
            dependencies(
                Arc::new(StaticFetcher(vec![current.clone()])),
                Arc::new(|_, _| Ok(())),
                Arc::new(|_| {}),
            ),
        )
        .unwrap();
        let (_, launches) = runtime
            .coordinator
            .lock()
            .unwrap()
            .start(false, Instant::now());
        assert_eq!(launches.len(), 1);
        assert_eq!(launches[0].token.source, source);
        let old = runtime
            .fetch_check(
                &StaticFetcher(vec![]),
                launches[0].token,
                None,
                &settings,
                &RequestBatch::default(),
            )
            .await;

        settings.steam_notifications_enabled = true;
        settings.epic_games_notifications_enabled = true;
        db.lock().unwrap().update_settings(&settings).unwrap();
        assert!(
            runtime
                .apply_completed_check(old, &mut DeliveryWait::new(), [None; 2])
                .unwrap()
                .is_none()
        );
        runtime.reconfigure().unwrap();

        let report = runtime.run(RunMode::Once).await.unwrap();
        assert_eq!(report.completions.len(), 1);
        let mut db = db.lock().unwrap();
        assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
        assert!(db.notifications().unwrap().is_empty());
        let next = GiveawayItem {
            store,
            ..item(source, "102")
        };
        let result = db
            .process_discovered_items(&[current, next.clone()], &[source])
            .unwrap();
        assert_eq!(result.new_items, [next]);
    }
}

#[tokio::test]
async fn disabled_stores_skip_indirect_lookups_but_preserve_mixed_feeds() {
    #[derive(Default)]
    struct Probe(AtomicUsize);
    impl RedirectResolver for Probe {
        fn resolve_batch(&self, _: Vec<String>) -> RedirectLookup<'_> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { vec![] })
        }
    }
    static PAGES: AtomicUsize = AtomicUsize::new(0);
    let db = database(None);
    {
        let db = db.lock().unwrap();
        let settings = AppSettings {
            initial_sync_mode: Some(InitialSyncMode::NotifyCurrent),
            steam_country: Some("RU".into()),
            epic_games_country: Some("RU".into()),
            steam_notifications_enabled: false,
            epic_games_notifications_enabled: false,
            epic_games_store_enabled: true,
            gamer_power_enabled: true,
            free_steam_keys_enabled: true,
            steam_db_enabled: true,
            fanatical_enabled: true,
            zeros_enabled: true,
            ..db.settings().unwrap()
        };
        db.update_settings(&settings).unwrap();
    }
    let mut entries = skull_listings().to_vec();
    entries.extend([
        GiveawayItem {
            url: "https://www.gamerpower.com/open/letter-quest-steam-key-giveaway".into(),
            ..item(GiveawaySource::GamerPower, "3843")
        },
        GiveawayItem {
            url: "https://www.fanatical.com/en/game/letter-quest".into(),
            ..item(GiveawaySource::GamerPower, "3844")
        },
        GiveawayItem {
            store: GameStore::Gog,
            ..item(GiveawaySource::GiveeClub, "980")
        },
    ]);
    let redirects = Arc::new(Probe::default());
    let epic = Arc::new(FixtureEpicRegions::default());
    let mut deps = dependencies(
        Arc::new(StaticFetcher(entries)),
        Arc::new(|_, _| Ok(())),
        Arc::new(|_| {}),
    );
    deps.resolver = redirects.clone();
    deps.epic_region_lookup = Some(epic.clone());
    deps.set_fanatical_lookup(|_| {
        PAGES.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { None })
    });
    let runtime = Runtime::new(db.clone(), deps).unwrap();
    let report = runtime.clone().run(RunMode::Once).await.unwrap();
    assert_eq!(report.completions.len(), 2);
    for completion in report.completions {
        assert!(matches!(
            completion.source,
            GiveawaySource::GamerPower | GiveawaySource::GiveeClub
        ));
        assert_eq!(completion.unresolved_links, 0);
        assert!(completion.outcome.unwrap().failures.is_empty());
    }
    runtime.redirects.enrich_history().await;
    assert_eq!(redirects.0.load(Ordering::SeqCst), 0);
    assert_eq!(PAGES.load(Ordering::SeqCst), 0);
    assert_eq!(epic.restriction_calls.load(Ordering::SeqCst), 0);
    let history = db.lock().unwrap().notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].store, GameStore::Gog);
}

#[tokio::test]
async fn one_shot_shares_ingestion_delivery_and_unread_state() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    let delivered = Arc::new(Mutex::new(Vec::new()));
    let sent = delivered.clone();
    let observer_database = database.clone();
    let runtime = Runtime::new(
        database.clone(),
        dependencies(
            Arc::new(StaticFetcher(vec![item(GiveawaySource::GiveeClub, "42")])),
            Arc::new(move |record, _| {
                sent.lock().unwrap().push(record.id.clone());
                Ok(())
            }),
            Arc::new(move |_| {
                assert!(
                    observer_database.try_lock().is_ok(),
                    "observers must not hold the database lock"
                );
            }),
        ),
    )
    .unwrap();
    let report = runtime.clone().run(RunMode::Once).await.unwrap();
    assert!(!report.interrupted);
    assert_eq!(report.completions.len(), 1);
    assert_eq!(report.completions[0].delivery.delivered, 1);
    assert_eq!(delivered.lock().unwrap().len(), 1);
    let database = database.lock().unwrap();
    assert!(database.pending_notifications().unwrap().is_empty());
    assert!(database.notifications().unwrap()[0].read_at_utc.is_none());
    let status = database
        .source_statuses()
        .unwrap()
        .into_iter()
        .find(|status| status.source == GiveawaySource::GiveeClub)
        .unwrap();
    assert_eq!(status.phase, SourcePhase::Ok);
    assert!(status.last_successful_check_utc.is_some());
    assert!(runtime.is_stopped());
}

struct DelayedFetcher {
    fetcher: StaticFetcher,
    release: Arc<Notify>,
    delayed_source: GiveawaySource,
}

#[tokio::test]
async fn fanatical_is_shared_once_for_both_feeds_and_never_uses_steamdb() {
    struct Pages;
    impl RedirectResolver for Pages {
        fn resolve_batch(&self, urls: Vec<String>) -> RedirectLookup<'_> {
            Box::pin(async move {
                urls.into_iter()
                    .map(|url| {
                        (
                            url,
                            Ok("https://www.fanatical.com/en/game/letter-quest".to_owned()),
                        )
                    })
                    .collect()
            })
        }
    }
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    for confirmed in [true, false] {
        let db = database(None);
        {
            let db = db.lock().unwrap();
            let mut settings = db.settings().unwrap();
            settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
            settings.givee_club_enabled = false;
            settings.gamer_power_enabled = true;
            settings.free_steam_keys_enabled = true;
            settings.steam_db_enabled = false;
            db.update_settings(&settings).unwrap();
        }
        let mut fsk = item(GiveawaySource::FreeSteamKeys, "256");
        fsk.url = "https://www.freesteamkeys.com/open/letter-quest".into();
        fsk.title = "Letter Quest".into();
        let mut gp = item(GiveawaySource::GamerPower, "3843");
        gp.url = "https://www.gamerpower.com/open/letter-quest-steam-key-giveaway".into();
        gp.title = "Letter Quest Steam Key Giveaway".into();
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let sink = delivered.clone();
        let mut deps = dependencies(
            Arc::new(StaticFetcher(vec![fsk, gp])),
            Arc::new(move |card, _| {
                sink.lock().unwrap().push(card.title.clone());
                Ok(())
            }),
            Arc::new(|_| {}),
        );
        deps.resolver = Arc::new(Pages);
        if confirmed {
            deps.set_fanatical_lookup(|slug| {
                Box::pin(async move {
                    assert_eq!(slug, "letter-quest");
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    Some("2099-12-15T14:00:00Z".into())
                })
            });
        }
        let runtime = Runtime::new(db.clone(), deps).unwrap();
        let report = tokio::time::timeout(Duration::from_secs(3), runtime.run(RunMode::Once))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(report.completions.len(), 2);
        assert_eq!(*delivered.lock().unwrap(), ["Letter Quest"]);
        let mut db = db.lock().unwrap();
        let cards = db.notifications().unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].origin_name.as_deref(), Some("Fanatical"));
        assert_eq!(
            cards[0].detected_sources.len(),
            if confirmed { 2 } else { 1 }
        );
        assert_eq!(db.next_fanatical_retry().unwrap().is_none(), confirmed);
        db.clear_giveaway_data().unwrap();
        assert!(db.next_fanatical_retry().unwrap().is_none());
        assert!(db.fanatical_lookup_due("letter-quest").unwrap());
    }
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn overdue_fanatical_retry_runs_once_on_restart_even_if_both_feeds_are_empty() {
    static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    // Both product links are sufficient for the fallback after a failed retry.
    // One unresolved link must still release the second notification exactly once.
    for (both_links, confirmed) in [(true, true), (true, false), (false, false)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.db");
        let mut db = Database::open(&path).unwrap();
        let mut settings = database(None).lock().unwrap().settings().unwrap();
        settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
        settings.givee_club_enabled = false;
        settings.free_steam_keys_enabled = true;
        settings.gamer_power_enabled = true;
        db.update_settings(&settings).unwrap();
        let mut first = item(GiveawaySource::FreeSteamKeys, "298");
        first.url = "https://www.freesteamkeys.com/open/breathedge-steam-keys".into();
        first.title = "Breathedge".into();
        let mut second = item(GiveawaySource::GamerPower, "2994");
        second.url = "https://www.gamerpower.com/open/breathedge-steam-key-giveaway".into();
        second.title = "Breathedge (Steam) Key Giveaway".into();
        for listing in [first, second] {
            let source = listing.source;
            if source == GiveawaySource::FreeSteamKeys || both_links {
                db.cache_redirect(
                    &listing.url,
                    Some("https://www.fanatical.com/en/game/breathedge"),
                    None,
                )
                .unwrap();
            }
            db.process_discovered_items(&[listing], &[source]).unwrap();
        }
        let original = db.pending_notifications().unwrap().remove(0);
        db.record_notification_delivered(&original.id).unwrap();
        drop(db);
        // Move only the stored alarm. No real-time sleep or OS clock change.
        let connection = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(
            connection
                .execute(
                    "UPDATE fanatical_waits SET due_utc='2000-01-01T00:00:00Z'",
                    []
                )
                .unwrap(),
            1
        );
        drop(connection);
        let sent = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..2 {
            let db = Arc::new(Mutex::new(Database::open(&path).unwrap()));
            let sink = sent.clone();
            let mut deps = dependencies(
                Arc::new(StaticFetcher(vec![])),
                Arc::new(move |record, _| {
                    sink.lock().unwrap().push(record.title.clone());
                    Ok(())
                }),
                Arc::new(|_| {}),
            );
            deps.set_fanatical_lookup(if confirmed {
                |_| {
                    Box::pin(async {
                        ATTEMPTS.fetch_add(1, Ordering::SeqCst);
                        Some("2099-12-15T14:00:00Z".into())
                    })
                }
            } else {
                |_| {
                    Box::pin(async {
                        ATTEMPTS.fetch_add(1, Ordering::SeqCst);
                        None
                    })
                }
            });
            let runtime = Runtime::new(db.clone(), deps).unwrap();
            tokio::time::timeout(Duration::from_secs(3), runtime.run(RunMode::Once))
                .await
                .unwrap()
                .unwrap();
            let db = db.lock().unwrap();
            assert!(db.next_fanatical_retry().unwrap().is_none());
            let cards = db.notifications().unwrap();
            assert_eq!(cards.len(), if both_links { 1 } else { 2 });
            assert!(cards.iter().all(|card| card.title == "Breathedge"));
            if both_links {
                assert_eq!(cards[0].id, original.id);
                assert_eq!(cards[0].detected_sources.len(), 2);
                assert_eq!(cards[0].expires_at_utc.is_some(), confirmed);
            }
            assert!(db.pending_notifications().unwrap().is_empty());
        }
        let messages = sent.lock().unwrap();
        if both_links {
            assert!(messages.is_empty());
        } else {
            assert_eq!(*messages, ["Breathedge"]);
        }
    }
    assert_eq!(ATTEMPTS.load(Ordering::SeqCst), 3);
}

impl SourceFetcher for DelayedFetcher {
    fn check(&self, source: GiveawaySource, _: Option<String>) -> SourceFuture<'_> {
        Box::pin(async move {
            if source == self.delayed_source {
                self.release.notified().await;
            }
            self.fetcher.check(source, None).await
        })
    }
}

#[tokio::test]
async fn one_shot_waits_for_the_running_destination_and_never_falls_back_to_the_feed() {
    use GiveawaySource::{FreeSteamKeys, GiveeClub};
    for confirmed in [false, true] {
        let db = database(None);
        {
            let db = db.lock().unwrap();
            let mut settings = db.settings().unwrap();
            settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
            settings.free_steam_keys_enabled = true;
            db.update_settings(&settings).unwrap();
        }
        let mut items = vec![item(FreeSteamKeys, "42")];
        if confirmed {
            items.push(item(GiveeClub, "42"));
        }
        let release = Arc::new(Notify::new());
        let (checked, mut completed) = mpsc::unbounded_channel();
        let runtime = Runtime::new(
            db.clone(),
            dependencies(
                Arc::new(DelayedFetcher {
                    fetcher: StaticFetcher(items),
                    delayed_source: GiveeClub,
                    release: release.clone(),
                }),
                Arc::new(|_, _| Ok(())),
                Arc::new(move |event| {
                    if let RuntimeEvent::SourceCompleted(result) = event {
                        checked.send(result).unwrap();
                    }
                }),
            ),
        )
        .unwrap();
        let monitor = tokio::spawn(runtime.run(RunMode::Once));
        tokio::time::timeout(Duration::from_secs(3), async {
            let feed = completed.recv().await.unwrap();
            assert_eq!(feed.source, FreeSteamKeys);
            assert_eq!(feed.outcome.unwrap().confirmation_checks, [GiveeClub]);
            assert_eq!(feed.delivery.delivered, 0);
            assert!(db.lock().unwrap().notifications().unwrap().is_empty());
            release.notify_one();
            let report = monitor.await.unwrap().unwrap();
            assert_eq!(report.completions.len(), 2);
            let direct = &report.completions[1];
            assert_eq!(direct.source, GiveeClub);
            assert_eq!(direct.delivery.delivered, u64::from(confirmed));
            let cards = db.lock().unwrap().notifications().unwrap();
            assert_eq!(cards.len(), usize::from(confirmed));
            if confirmed {
                assert_eq!(cards[0].origin_source, Some(GiveeClub));
                assert!(cards[0].read_at_utc.is_none());
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn watch_coalesces_two_feeds_into_one_extra_check_without_refreshing_unrelated_sources() {
    use GiveawaySource::{FreeSteamKeys, GamerPower, GiveeClub, Zeros};
    let db = database(None);
    let mut settings = db.lock().unwrap().settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.zeros_enabled = true;
    settings.free_steam_keys_enabled = true;
    settings.gamer_power_enabled = true;
    {
        // Both feeds already have a baseline. They are re-enabled after
        // the destination and an unrelated source finish their scheduled checks.
        let mut db = db.lock().unwrap();
        db.update_settings(&settings).unwrap();
        db.process_discovered_items(&[], &[FreeSteamKeys, GamerPower])
            .unwrap();
        db.update_settings(&AppSettings {
            free_steam_keys_enabled: false,
            gamer_power_enabled: false,
            ..settings.clone()
        })
        .unwrap();
    }
    let release = Arc::new(Notify::new());
    let (checked, mut completed) = mpsc::unbounded_channel();
    let mut deps = dependencies(
        Arc::new(DelayedFetcher {
            fetcher: StaticFetcher(vec![
                item(FreeSteamKeys, "42"),
                item(GamerPower, "43"),
                item(GiveeClub, "42"),
                item(GiveeClub, "43"),
            ]),
            delayed_source: GiveeClub,
            release: release.clone(),
        }),
        Arc::new(|_, _| Ok(())),
        Arc::new(move |event| {
            if let RuntimeEvent::SourceCompleted(result) = event {
                checked.send(result).unwrap();
            }
        }),
    );
    let linked = deps.fetcher_factory.clone();
    deps.fetcher_factory = Arc::new(move |settings| {
        if settings.free_steam_keys_enabled {
            linked(settings)
        } else {
            Ok(Arc::new(StaticFetcher(vec![])))
        }
    });
    let runtime = Runtime::new(db.clone(), deps).unwrap();
    let monitor = tokio::spawn(runtime.clone().run(RunMode::Watch));
    tokio::time::timeout(Duration::from_secs(3), async {
        for _ in 0..2 {
            let first = completed.recv().await.unwrap();
            assert!(matches!(first.source, GiveeClub | Zeros));
            assert!(first.outcome.is_ok());
        }
        db.lock().unwrap().update_settings(&settings).unwrap();
        runtime.reconfigure().unwrap();
        for _ in 0..2 {
            let feed = completed.recv().await.unwrap();
            assert!(matches!(feed.source, FreeSteamKeys | GamerPower));
            assert_eq!(feed.outcome.unwrap().confirmation_checks, [GiveeClub]);
            assert_eq!(feed.delivery.delivered, 0);
        }
        assert!(db.lock().unwrap().notifications().unwrap().is_empty());
        release.notify_one();
        let direct = completed.recv().await.unwrap();
        assert_eq!(direct.source, GiveeClub);
        assert_eq!(direct.delivery.delivered, 2);
        assert_eq!(db.lock().unwrap().notifications().unwrap().len(), 2);
        assert!(!runtime.coordinator.lock().unwrap().has_running());
        runtime.shutdown().await;
        assert!(monitor.await.unwrap().unwrap().interrupted);
        assert!(completed.try_recv().is_err());
    })
    .await
    .unwrap();
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn fanatical_partial_check_keeps_verified_items_and_reports_the_error() {
    let source = GiveawaySource::Fanatical;
    let db = database(None);
    {
        let db = db.lock().unwrap();
        let mut settings = db.settings().unwrap();
        settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
        settings.givee_club_enabled = false;
        settings.fanatical_enabled = true;
        db.update_settings(&settings).unwrap();
    }
    let runtime = Runtime::new(
        db.clone(),
        dependencies(
            Arc::new(StaticFetcher(vec![])),
            Arc::new(|_, _| Ok(())),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    let mut offer = item(source, "breathedge:2099-12-15T14:00:00Z");
    offer.title = "Breathedge".into();
    offer.url = "https://www.fanatical.com/en/game/breathedge".into();
    offer.details = Some("2099-12-15T14:00:00Z".into());
    let error = SourceFailure {
        source,
        reason: SourceFailureReason::Timeout,
        message: "second sort timed out".into(),
    };
    // Queue an already running catalogue check with one successful sort.
    let token = runtime
        .coordinator
        .lock()
        .unwrap()
        .start(false, Instant::now())
        .1[0]
        .token;
    assert_eq!(token.source, source);
    runtime
        .completions
        .send(CompletedCheck {
            feeds: Default::default(),
            epic_step: EpicStep::Single,
            token,
            steam: None,
            epic_history: None,
            gog: None,
            epic_country: None,
            supplement: None,
            result: SourceCheckResult {
                checked_sources: vec![source],
                items: vec![offer],
                failures: vec![error.clone()],
            },
            unresolved_links: 0,
            games_for_farm: None,
            ended_fanatical: vec![],
            news: None,
        })
        .unwrap();
    let report = runtime.run(RunMode::Once).await.unwrap();
    assert_eq!(report.completions.len(), 1);
    let completed = &report.completions[0];
    assert_eq!(completed.delivery.delivered, 1);
    assert_eq!(
        completed.outcome.as_ref().unwrap().failures,
        std::slice::from_ref(&error)
    );
    let db = db.lock().unwrap();
    let cards = db.notifications().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "Breathedge");
    let status = db
        .source_statuses()
        .unwrap()
        .into_iter()
        .find(|s| s.source == source)
        .unwrap();
    assert_eq!(status.phase, SourcePhase::Error);
    assert_eq!(status.last_error, Some(error));
    assert_eq!(status.last_new_items, 1);
    assert!(status.last_successful_check_utc.is_none());
}

#[tokio::test]
async fn steamdb_waits_only_for_co_launched_gunslinger_aliases() {
    let database = database(None);
    let steam = "https://store.steampowered.com/app/204450/";
    let destination = "https://store.steampowered.com/app/204450/Call_of_Juarez_Gunslinger/";
    let gp = "https://www.gamerpower.com/open/call-of-juarez-gunslinger";
    let fsk = "https://www.freesteamkeys.com/open/call-of-juarez-gunslinger";
    let unrelated = "https://example.com/claim";
    {
        let database = database.lock().unwrap();
        let mut settings = database.settings().unwrap();
        settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
        settings.steam_db_enabled = true;
        settings.steam_country = Some("US".into());
        settings.gamer_power_enabled = true;
        settings.free_steam_keys_enabled = true;
        settings.givee_club_enabled = false;
        database.update_settings(&settings).unwrap();
        database
            .cache_redirect(gp, Some(destination), None)
            .unwrap();
        database
            .cache_redirect(fsk, Some(destination), None)
            .unwrap();
    }
    let mut steamdb = item(GiveawaySource::SteamDb, "204450:1929633");
    steamdb.url = steam.to_owned();
    steamdb.title = "Call of Juarez: Gunslinger".to_owned();
    steamdb.details = Some(
        (OffsetDateTime::now_utc() + time::Duration::days(1))
            .format(&Rfc3339)
            .unwrap(),
    );
    let mut free_steam_keys = item(GiveawaySource::FreeSteamKeys, "288");
    free_steam_keys.url = fsk.to_owned();
    free_steam_keys.title = steamdb.title.clone();
    let mut gamer_power = item(GiveawaySource::GamerPower, "1302");
    gamer_power.url = gp.to_owned();
    gamer_power.title = format!("{} (Steam) Key Giveaway", steamdb.title);
    let mut other = item(GiveawaySource::GamerPower, "9999");
    other.url = unrelated.to_owned();

    let release = Arc::new(Notify::new());
    let (sent, mut deliveries) = mpsc::unbounded_channel();
    let (checked, mut completions) = mpsc::unbounded_channel();
    let runtime = Runtime::new(
        database.clone(),
        dependencies(
            Arc::new(DelayedFetcher {
                fetcher: StaticFetcher(vec![steamdb, free_steam_keys, gamer_power, other]),
                release: release.clone(),
                delayed_source: GiveawaySource::SteamDb,
            }),
            Arc::new(move |record, _| {
                sent.send(record.clone()).unwrap();
                Ok(())
            }),
            Arc::new(move |event| {
                if let RuntimeEvent::SourceCompleted(completed) = event {
                    checked.send(completed).unwrap();
                }
            }),
        ),
    )
    .unwrap();
    let monitor = tokio::spawn(runtime.run(RunMode::Once));
    tokio::time::timeout(Duration::from_secs(8), async {
        for _ in 0..2 {
            let completed = completions.recv().await.unwrap();
            assert_ne!(completed.source, GiveawaySource::SteamDb);
            assert!(completed.outcome.is_ok(), "{completed:?}");
            if completed.source == GiveawaySource::GamerPower {
                assert_eq!(completed.delivery.delivered, 1, "{completed:?}");
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(deliveries.try_recv().unwrap().url, unrelated);
    assert!(deliveries.try_recv().is_err());
    // Both feeds already agree. Their single pending card should later gain the
    // verified SteamDB deadline without changing the notification ID.
    let pending = database.lock().unwrap().pending_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].detected_sources.len(), 2);
    assert!(pending[0].expires_at_utc.is_none());
    release.notify_one();
    let report = tokio::time::timeout(Duration::from_secs(8), monitor)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(report.completions.len(), 3);
    let record = deliveries.try_recv().unwrap();
    assert_eq!(record.id, pending[0].id);
    assert_eq!(record.url, steam);
    assert_eq!(record.origin_source, Some(GiveawaySource::SteamDb));
    assert_eq!(record.detected_sources.len(), 3);
    assert!(deliveries.try_recv().is_err());
    assert_eq!(database.lock().unwrap().notifications().unwrap().len(), 2);
}

fn epic_items() -> Vec<GiveawayItem> {
    let title = "Strange Antiquities";
    let now = OffsetDateTime::now_utc();
    let mut givee = item(GiveawaySource::GiveeClub, "42");
    givee.store = GameStore::EpicGames;
    givee.title = title.to_owned();

    let mut raffle = item(GiveawaySource::GiveeClub, "44");
    raffle.store = GameStore::EpicGames;
    raffle.kind = GiveawayKind::Raffle;
    raffle.title = title.to_owned();

    let gamer_power = GiveawayItem {
        source: GiveawaySource::GamerPower,
        source_id: "9".to_owned(),
        title: format!("{title} (Epic Games) Giveaway"),
        url: "https://www.gamerpower.com/open/strange-antiquities-epic-games-giveaway".to_owned(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::EpicGames,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    };
    let epic = GiveawayItem {
        source: GiveawaySource::EpicGamesStore,
        source_id: format!(
            "fixture:offer:{}",
            (now - time::Duration::days(1)).unix_timestamp(),
        ),
        title: title.to_owned(),
        url: "https://store.epicgames.com/p/strange-antiquities".to_owned(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::EpicGames,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: Some((now + time::Duration::days(1)).format(&Rfc3339).unwrap()),
    };
    vec![
        givee,
        raffle,
        item(GiveawaySource::GiveeClub, "43"),
        gamer_power,
        epic,
    ]
}

fn enable_epic(database: &SharedDatabase, gamer_power: bool, timeout_seconds: u32) {
    let database = database.lock().unwrap();
    let mut settings = database.settings().unwrap();
    settings.epic_games_store_enabled = true;
    settings.epic_games_country = Some("US".to_owned());
    settings.gamer_power_enabled = gamer_power;
    settings.http_timeout_seconds = timeout_seconds;
    database.update_settings(&settings).unwrap();
}

const SKULL_TITLE: &str = "Skull and Bones Deluxe Edition";
const SKULL_PRODUCT: &str = "https://store.epicgames.com/p/skull-and-bones--deluxe-edition";
const SKULL_GAMERPOWER: &str =
    "https://www.gamerpower.com/open/skull-and-bones-deluxe-edition-epic-games-giveaway";
const SKULL_GIVEE: &str = "https://givee.club/event/1537";
const PINLODY_PRODUCT: &str = "https://store.epicgames.com/p/pinlody-midnight-gold-0befd9";
const PINLODY_GAMERPOWER: &str =
    "https://www.gamerpower.com/open/pinlody-midnight-gold-epic-games-giveaway";

#[derive(Default)]
struct FixtureEpicRegions {
    blocked_lookup: Option<(Arc<Notify>, Arc<Notify>)>,
    restriction_calls: AtomicUsize,
}

impl EpicRegionLookup for FixtureEpicRegions {
    fn resolve<'a>(
        &'a self,
        original: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            match original {
                SKULL_GAMERPOWER | SKULL_GIVEE | SKULL_PRODUCT => Some(SKULL_PRODUCT.to_owned()),
                PINLODY_GAMERPOWER | PINLODY_PRODUCT => Some(PINLODY_PRODUCT.to_owned()),
                _ => None,
            }
        })
    }

    fn restrictions<'a>(
        &'a self,
        product_url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Restrictions>> + Send + 'a>> {
        Box::pin(async move {
            let first = self.restriction_calls.fetch_add(1, Ordering::SeqCst) == 0;
            if first && let Some((started, release)) = &self.blocked_lookup {
                started.notify_one();
                release.notified().await;
            }
            let blocked: &[&str] = match product_url {
                SKULL_PRODUCT => &["RU", "BY", "CN"],
                PINLODY_PRODUCT => &["BR", "DE", "RU", "AU", "KR"],
                _ => return None,
            };
            Restrictions::from_country_lists(
                None,
                Some(
                    blocked
                        .iter()
                        .map(|country| (*country).to_owned())
                        .collect(),
                ),
            )
        })
    }
}

fn epic_listing(source: GiveawaySource, id: &str, title: &str, url: &str) -> GiveawayItem {
    GiveawayItem {
        title: title.to_owned(),
        url: url.to_owned(),
        store: GameStore::EpicGames,
        ..item(source, id)
    }
}

fn set_epic_region(database: &SharedDatabase, country: &str, official_enabled: bool) {
    let database = database.lock().unwrap();
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.epic_games_country = Some(country.to_owned());
    settings.epic_games_store_enabled = official_enabled;
    settings.gamer_power_enabled = true;
    database.update_settings(&settings).unwrap();
}

fn skull_listings() -> [GiveawayItem; 2] {
    [
        epic_listing(
            GiveawaySource::GamerPower,
            "1537",
            &format!("{SKULL_TITLE} (Epic Games) Giveaway"),
            SKULL_GAMERPOWER,
        ),
        epic_listing(
            GiveawaySource::GiveeClub,
            "event/1537",
            &format!("{SKULL_TITLE} Epic Games giveaway"),
            SKULL_GIVEE,
        ),
    ]
}

struct OrderedEpicFetcher {
    fetcher: StaticFetcher,
    release: Arc<Semaphore>,
    defer_official: bool,
}

impl SourceFetcher for OrderedEpicFetcher {
    fn check(&self, source: GiveawaySource, country: Option<String>) -> SourceFuture<'_> {
        Box::pin(async move {
            if (source == GiveawaySource::EpicGamesStore) == self.defer_official {
                self.release.acquire().await.unwrap().forget();
            }
            self.fetcher.check(source, country).await
        })
    }
}

#[tokio::test]
async fn epic_region_merges_the_official_deluxe_offer_and_two_listings_in_either_order() {
    for defer_official in [false, true] {
        let database = database(None);
        set_epic_region(&database, "US", true);
        let now = OffsetDateTime::now_utc();
        let mut offer = epic_listing(
            GiveawaySource::EpicGamesStore,
            &format!(
                "namespace:deluxe:{}",
                (now - time::Duration::days(1)).unix_timestamp()
            ),
            SKULL_TITLE,
            SKULL_PRODUCT,
        );
        offer.details = Some((now + time::Duration::days(1)).format(&Rfc3339).unwrap());
        let deadline = offer.details.clone();
        let release = Arc::new(Semaphore::new(0));
        let (sent, mut deliveries) = mpsc::unbounded_channel();
        let (checked, mut completions) = mpsc::unbounded_channel();
        let mut dependencies = dependencies(
            Arc::new(OrderedEpicFetcher {
                fetcher: StaticFetcher(skull_listings().into_iter().chain([offer]).collect()),
                release: release.clone(),
                defer_official,
            }),
            Arc::new(move |record, _| {
                sent.send(record.clone()).unwrap();
                Ok(())
            }),
            Arc::new(move |event| {
                if let RuntimeEvent::SourceCompleted(completed) = event {
                    checked.send(completed.source).unwrap();
                }
            }),
        );
        dependencies.epic_region_lookup = Some(Arc::new(FixtureEpicRegions::default()));
        let runtime = Runtime::new(database.clone(), dependencies).unwrap();
        let monitor = tokio::spawn(runtime.run(RunMode::Once));
        tokio::time::timeout(Duration::from_secs(8), async {
            let first_sources = if defer_official { 2 } else { 1 };
            for _ in 0..first_sources {
                let source = completions.recv().await.unwrap();
                assert_eq!(source == GiveawaySource::EpicGamesStore, !defer_official);
            }
        })
        .await
        .unwrap();
        if defer_official {
            assert!(deliveries.try_recv().is_err());
        }
        release.add_permits(2);
        let report = tokio::time::timeout(Duration::from_secs(8), monitor)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(report.completions.len(), 3);
        assert!(
            report
                .completions
                .iter()
                .all(|result| result.outcome.is_ok())
        );

        let delivered = deliveries.try_recv().unwrap();
        assert_eq!(delivered.url, SKULL_PRODUCT);
        assert_eq!(delivered.title, SKULL_TITLE);
        assert_eq!(
            delivered.origin_source,
            Some(GiveawaySource::EpicGamesStore)
        );
        assert_eq!(delivered.expires_at_utc, deadline);
        assert!(deliveries.try_recv().is_err());
        let history = database.lock().unwrap().notifications().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, delivered.id);
        assert_eq!(history[0].url, SKULL_PRODUCT);
        assert_eq!(history[0].detected_sources.len(), 3);
        assert_eq!(history[0].delivery_state, "delivered");
    }
}

#[tokio::test]
async fn epic_region_rejects_proven_blocks_but_keeps_unknown_and_rechecks_later() {
    let database = database(None);
    let [gamer_power, givee] = skull_listings();
    let pinlody = epic_listing(
        GiveawaySource::GamerPower,
        "1301",
        "PInlody Midnight Gold (Epic Games) Giveaway",
        PINLODY_GAMERPOWER,
    );
    let unknown = epic_listing(
        GiveawaySource::GiveeClub,
        "event/2000",
        "Publisher Promo Epic Games giveaway",
        "https://givee.club/event/2000",
    );
    let items = vec![gamer_power, givee, pinlody, unknown.clone()];
    database
        .lock()
        .unwrap()
        .cache_redirect(SKULL_GAMERPOWER, Some(SKULL_GAMERPOWER), None)
        .unwrap();

    for (country, expected_urls, tracked) in [
        ("RU", vec![unknown.url.as_str()], 1),
        (
            "US",
            vec![SKULL_GAMERPOWER, PINLODY_GAMERPOWER, SKULL_GIVEE],
            4,
        ),
    ] {
        set_epic_region(&database, country, false);
        let (sent, mut deliveries) = mpsc::unbounded_channel();
        let mut dependencies = dependencies(
            Arc::new(StaticFetcher(items.clone())),
            Arc::new(move |record, _| {
                sent.send(record.url.clone()).unwrap();
                Ok(())
            }),
            Arc::new(|_| {}),
        );
        dependencies.epic_region_lookup = Some(Arc::new(FixtureEpicRegions::default()));
        let runtime = Runtime::new(database.clone(), dependencies).unwrap();
        let report = runtime.run(RunMode::Once).await.unwrap();
        assert!(
            report
                .completions
                .iter()
                .all(|result| result.outcome.is_ok())
        );
        let mut urls = Vec::new();
        while let Ok(url) = deliveries.try_recv() {
            urls.push(url);
        }
        urls.sort();
        let mut expected_urls = expected_urls;
        expected_urls.sort_unstable();
        assert_eq!(urls, expected_urls, "{country}");
        let database = database.lock().unwrap();
        assert_eq!(database.counts().unwrap().tracked_giveaways, tracked);
        assert_eq!(database.notifications().unwrap().len() as u64, tracked);
    }
}

#[tokio::test]
async fn epic_region_uses_the_country_changed_during_an_inflight_lookup() {
    let database = database(None);
    set_epic_region(&database, "US", false);
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let [gamer_power, _] = skull_listings();
    let mut dependencies = dependencies(
        Arc::new(StaticFetcher(vec![gamer_power])),
        Arc::new(|record, _| panic!("delivered after the country changed: {record:?}")),
        Arc::new(|_| {}),
    );
    dependencies.epic_region_lookup = Some(Arc::new(FixtureEpicRegions {
        blocked_lookup: Some((started.clone(), release.clone())),
        ..FixtureEpicRegions::default()
    }));
    let runtime = Runtime::new(database.clone(), dependencies).unwrap();
    let monitor = tokio::spawn(runtime.clone().run(RunMode::Once));
    tokio::time::timeout(Duration::from_secs(4), started.notified())
        .await
        .unwrap();
    set_epic_region(&database, "RU", false);
    runtime.reconfigure().unwrap();
    release.notify_one();
    let report = tokio::time::timeout(Duration::from_secs(8), monitor)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        report
            .completions
            .iter()
            .all(|result| result.outcome.is_ok())
    );
    let database = database.lock().unwrap();
    assert!(database.notifications().unwrap().is_empty());
    assert_eq!(database.counts().unwrap().tracked_giveaways, 0);
}

#[tokio::test]
async fn turning_off_epic_aborts_pending_region_work_on_unrelated_checks() {
    let db = database(None);
    set_epic_region(&db, "US", false);
    let [_, givee] = skull_listings();
    db.lock()
        .unwrap()
        .process_discovered_items(&[givee], &[GiveawaySource::GiveeClub])
        .unwrap();
    let started = Arc::new(Notify::new());
    let mut deps = dependencies(
        Arc::new(StaticFetcher(vec![])),
        Arc::new(|_, _| Ok(())),
        Arc::new(|_| {}),
    );
    deps.epic_region_lookup = Some(Arc::new(FixtureEpicRegions {
        blocked_lookup: Some((started.clone(), Arc::new(Notify::new()))),
        ..Default::default()
    }));
    let runtime = Runtime::new(db.clone(), deps).unwrap();
    let worker = runtime.clone();
    let task = tokio::spawn(async move {
        worker
            .prepare_epic_regions(&SourceCheckResult {
                checked_sources: vec![GiveawaySource::SteamDb],
                ..Default::default()
            })
            .await;
    });
    tokio::time::timeout(Duration::from_secs(4), started.notified())
        .await
        .unwrap();
    {
        let db = db.lock().unwrap();
        let mut settings = db.settings().unwrap();
        settings.epic_games_notifications_enabled = false;
        db.update_settings(&settings).unwrap();
    }
    runtime.reconfigure().unwrap();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn epic_region_checks_pending_history_and_delivers_the_same_record_when_allowed() {
    let database = database(None);
    set_epic_region(&database, "US", false);
    let [_, givee] = skull_listings();
    let pending = {
        let mut database = database.lock().unwrap();
        database
            .process_discovered_items(&[givee], &[GiveawaySource::GiveeClub])
            .unwrap();
        database.notifications().unwrap().pop().unwrap()
    };
    assert_eq!(pending.delivery_state, "pending");

    for country in ["RU", "US"] {
        set_epic_region(&database, country, false);
        let (sent, mut deliveries) = mpsc::unbounded_channel();
        let mut dependencies = dependencies(
            Arc::new(StaticFetcher(vec![])),
            Arc::new(move |record, _| {
                sent.send(record.id.clone()).unwrap();
                Ok(())
            }),
            Arc::new(|_| {}),
        );
        dependencies.epic_region_lookup = Some(Arc::new(FixtureEpicRegions::default()));
        let runtime = Runtime::new(database.clone(), dependencies).unwrap();
        let report = runtime.run(RunMode::Once).await.unwrap();
        assert!(
            report
                .completions
                .iter()
                .all(|result| result.outcome.is_ok())
        );
        let history = database.lock().unwrap().notifications().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, pending.id);
        if country == "RU" {
            assert!(deliveries.try_recv().is_err());
            assert_eq!(history[0], pending);
        } else {
            assert_eq!(deliveries.try_recv().unwrap(), pending.id);
            assert!(deliveries.try_recv().is_err());
            assert_eq!(history[0].delivery_state, "delivered");
        }
    }
}

#[tokio::test]
async fn ready_epic_result_wins_after_gate_blocked_delivery_past_deadline() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    enable_epic(&database, true, 5);
    {
        let mut previously_pending = item(GiveawaySource::GiveeClub, "45");
        previously_pending.store = GameStore::EpicGames;
        database
            .lock()
            .unwrap()
            .process_discovered_items(&[previously_pending], &[GiveawaySource::GiveeClub])
            .unwrap();
    }
    let release = Arc::new(Notify::new());
    let (sent, mut deliveries) = mpsc::unbounded_channel();
    let (checked, mut completions) = mpsc::unbounded_channel();
    let items = epic_items();
    let expected_epic_url = items.last().unwrap().url.clone();
    let runtime = Runtime::new(
        database.clone(),
        dependencies(
            Arc::new(DelayedFetcher {
                fetcher: StaticFetcher(items),
                release: release.clone(),
                delayed_source: GiveawaySource::EpicGamesStore,
            }),
            Arc::new(move |record, _| {
                sent.send(record.clone()).unwrap();
                Ok(())
            }),
            Arc::new(move |event| {
                if let RuntimeEvent::SourceCompleted(completed) = event {
                    checked.send(completed.source).unwrap();
                }
            }),
        ),
    )
    .unwrap();
    let monitor = tokio::spawn(runtime.clone().run(RunMode::Once));

    tokio::time::timeout(Duration::from_secs(8), async {
        for _ in 0..2 {
            assert_ne!(
                completions.recv().await.unwrap(),
                GiveawaySource::EpicGamesStore
            );
        }
    })
    .await
    .unwrap();
    let records = (0..3)
        .map(|_| deliveries.try_recv().unwrap())
        .collect::<Vec<_>>();
    // Older pending records, a raffle and a Steam giveaway still reach the sink.
    for event_id in ["43", "44", "45"] {
        let expected = format!("https://givee.club/en/event/{event_id}");
        assert!(records.iter().any(|record| record.url == expected));
    }
    assert!(deliveries.try_recv().is_err());

    let gate = runtime.data_operation();
    let operation = gate.try_acquire().unwrap();
    release.notify_one();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(deliveries.try_recv().is_err());
    drop(operation);
    let report = tokio::time::timeout(Duration::from_secs(8), monitor)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        report
            .completions
            .iter()
            .map(|result| result.delivery.delivered)
            .sum::<u64>(),
        4
    );
    let record = deliveries.try_recv().unwrap();
    assert_eq!(record.url, expected_epic_url);
    assert_eq!(record.origin_source, Some(GiveawaySource::EpicGamesStore));
    assert!(deliveries.try_recv().is_err());
    let database = database.lock().unwrap();
    assert_eq!(database.notifications().unwrap().len(), 4);
    assert!(database.pending_notifications().unwrap().is_empty());
}

#[tokio::test]
async fn epic_delivery_deadline_releases_fallback_before_late_official_result() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    enable_epic(&database, false, 5);
    let release = Arc::new(Notify::new());
    let (sent, mut deliveries) = mpsc::unbounded_channel();
    let items = epic_items()
        .into_iter()
        .filter(|item| item.store == GameStore::EpicGames && item.kind == GiveawayKind::Giveaway)
        .collect::<Vec<_>>();
    let expected_epic_url = items.last().unwrap().url.clone();
    let runtime = Runtime::new(
        database.clone(),
        dependencies(
            Arc::new(DelayedFetcher {
                fetcher: StaticFetcher(items),
                release: release.clone(),
                delayed_source: GiveawaySource::EpicGamesStore,
            }),
            Arc::new(move |record, _| {
                sent.send(record.clone()).unwrap();
                Ok(())
            }),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    let started = Instant::now();
    let monitor = tokio::spawn(runtime.run(RunMode::Once));
    let fallback = tokio::time::timeout(Duration::from_secs(12), deliveries.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(started.elapsed() >= Duration::from_secs(5));
    assert_eq!(fallback.url, "https://givee.club/en/event/42");
    assert!(!monitor.is_finished());
    release.notify_one();
    let report = tokio::time::timeout(Duration::from_secs(8), monitor)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        report
            .completions
            .iter()
            .map(|result| result.delivery.delivered)
            .sum::<u64>(),
        1
    );
    assert!(deliveries.try_recv().is_err());
    let database = database.lock().unwrap();
    let records = database.notifications().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, fallback.id);
    assert_eq!(records[0].url, expected_epic_url);
    assert!(database.pending_notifications().unwrap().is_empty());
}

#[tokio::test]
async fn disabling_epic_releases_pending_giveaway_before_one_shot_exits() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    enable_epic(&database, false, 30);
    let (sent, mut deliveries) = mpsc::unbounded_channel();
    let givee_completed = Arc::new(Notify::new());
    let completed = givee_completed.clone();
    let runtime = Runtime::new(
        database.clone(),
        dependencies(
            Arc::new(DelayedFetcher {
                fetcher: StaticFetcher(vec![epic_items().remove(0)]),
                release: Arc::new(Notify::new()),
                delayed_source: GiveawaySource::EpicGamesStore,
            }),
            Arc::new(move |record, _| {
                sent.send(record.url.clone()).unwrap();
                Ok(())
            }),
            Arc::new(move |event| {
                if let RuntimeEvent::SourceCompleted(result) = event
                    && result.source == GiveawaySource::GiveeClub
                {
                    completed.notify_one();
                }
            }),
        ),
    )
    .unwrap();
    let monitor = tokio::spawn(runtime.clone().run(RunMode::Once));
    tokio::time::timeout(Duration::from_secs(8), givee_completed.notified())
        .await
        .unwrap();
    assert!(deliveries.try_recv().is_err());
    {
        let database = database.lock().unwrap();
        let mut settings = database.settings().unwrap();
        settings.epic_games_store_enabled = false;
        database.update_settings(&settings).unwrap();
    }
    runtime.reconfigure().unwrap();
    let report = tokio::time::timeout(Duration::from_secs(8), monitor)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(report.completions[0].delivery.delivered, 1);
    assert_eq!(
        deliveries.try_recv().unwrap(),
        "https://givee.club/en/event/42"
    );
    assert!(deliveries.try_recv().is_err());
    assert!(
        database
            .lock()
            .unwrap()
            .pending_notifications()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn silent_baseline_survives_a_new_runtime_and_only_later_items_are_delivered() {
    let database = database(Some(InitialSyncMode::Silent));
    let delivered = Arc::new(AtomicUsize::new(0));
    for items in [
        vec![item(GiveawaySource::GiveeClub, "42")],
        vec![
            item(GiveawaySource::GiveeClub, "42"),
            item(GiveawaySource::GiveeClub, "43"),
        ],
    ] {
        let sent = delivered.clone();
        let runtime = Runtime::new(
            database.clone(),
            dependencies(
                Arc::new(StaticFetcher(items)),
                Arc::new(move |_, _| {
                    sent.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }),
                Arc::new(|_| {}),
            ),
        )
        .unwrap();
        runtime.run(RunMode::Once).await.unwrap();
    }
    assert_eq!(delivered.load(Ordering::SeqCst), 1);
    let database = database.lock().unwrap();
    assert_eq!(database.counts().unwrap().tracked_giveaways, 2);
    assert_eq!(database.notifications().unwrap().len(), 1);
    assert_eq!(database.notifications().unwrap()[0].title, "Fixture 43");
}

struct ActiveGuard(Arc<AtomicUsize>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct SlowFetcher {
    started: Arc<Notify>,
    release: Arc<Notify>,
    active: Arc<AtomicUsize>,
}
impl SourceFetcher for SlowFetcher {
    fn check(&self, source: GiveawaySource, _: Option<String>) -> SourceFuture<'_> {
        Box::pin(async move {
            if source == GiveawaySource::GiveeClub {
                self.active.fetch_add(1, Ordering::SeqCst);
                let _guard = ActiveGuard(self.active.clone());
                self.started.notify_one();
                self.release.notified().await;
            }
            SourceCheckResult {
                checked_sources: vec![source],
                items: vec![item(
                    source,
                    if source == GiveawaySource::GiveeClub {
                        "42"
                    } else {
                        "43"
                    },
                )],
                failures: vec![],
            }
        })
    }
}

#[tokio::test]
async fn fast_source_commits_independently_and_shutdown_cancels_slow_http() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    {
        let database = database.lock().unwrap();
        let mut settings = database.settings().unwrap();
        settings.free_steam_keys_enabled = true;
        database.update_settings(&settings).unwrap();
    }
    let started = Arc::new(Notify::new());
    let active = Arc::new(AtomicUsize::new(0));
    let fast_completed = Arc::new(Notify::new());
    let observed = fast_completed.clone();
    let runtime = Runtime::new(
        database.clone(),
        dependencies(
            Arc::new(SlowFetcher {
                started: started.clone(),
                release: Arc::new(Notify::new()),
                active: active.clone(),
            }),
            Arc::new(|_, _| Ok(())),
            Arc::new(move |event| {
                if matches!(
                    event,
                    RuntimeEvent::SourceCompleted(SourceCompletion {
                        source: GiveawaySource::FreeSteamKeys,
                        ..
                    })
                ) {
                    observed.notify_one();
                }
            }),
        ),
    )
    .unwrap();
    let monitor = tokio::spawn(runtime.clone().run(RunMode::Watch));
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), fast_completed.notified())
        .await
        .unwrap();
    assert_eq!(active.load(Ordering::SeqCst), 1);
    assert_eq!(
        database.lock().unwrap().counts().unwrap().tracked_giveaways,
        1
    );
    tokio::time::timeout(Duration::from_secs(2), runtime.shutdown())
        .await
        .unwrap();
    let report = monitor.await.unwrap().unwrap();
    assert!(report.interrupted);
    assert_eq!(active.load(Ordering::SeqCst), 0);
    let states = database.lock().unwrap().source_statuses().unwrap();
    let slow = states
        .iter()
        .find(|state| state.source == GiveawaySource::GiveeClub)
        .unwrap();
    assert_eq!(slow.phase, SourcePhase::Waiting);
    assert!(slow.last_successful_check_utc.is_none());
    assert!(
        states
            .iter()
            .all(|state| state.phase != SourcePhase::Checking)
    );
}

#[tokio::test]
async fn disabling_an_inflight_source_prevents_late_ingestion() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let active = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new(
        database.clone(),
        dependencies(
            Arc::new(SlowFetcher {
                started: started.clone(),
                release: release.clone(),
                active: active.clone(),
            }),
            Arc::new(|_, _| Ok(())),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    let monitor = tokio::spawn(runtime.clone().run(RunMode::Watch));
    started.notified().await;
    {
        let database = database.lock().unwrap();
        let mut settings = database.settings().unwrap();
        settings.givee_club_enabled = false;
        database.update_settings(&settings).unwrap();
    }
    runtime.reconfigure().unwrap();
    release.notify_one();
    runtime.shutdown().await;
    monitor.await.unwrap().unwrap();
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert_eq!(
        database.lock().unwrap().counts().unwrap().tracked_giveaways,
        0
    );
    assert_eq!(
        runtime
            .source_states()
            .unwrap()
            .iter()
            .find(|state| state.source == GiveawaySource::GiveeClub)
            .unwrap()
            .phase,
        SourcePhase::Disabled
    );
}

#[tokio::test]
async fn failed_console_delivery_stops_without_marking_the_record_delivered_or_read() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    let mut dependencies = dependencies(
        Arc::new(StaticFetcher(vec![item(GiveawaySource::GiveeClub, "42")])),
        Arc::new(|_, _| Err("stdout flush failed".to_owned())),
        Arc::new(|_| {}),
    );
    dependencies.fail_on_delivery_error = true;
    let runtime = Runtime::new(database.clone(), dependencies).unwrap();
    assert_eq!(
        runtime.clone().run(RunMode::Once).await.unwrap_err(),
        "stdout flush failed"
    );
    assert!(runtime.is_stopped());
    let database = database.lock().unwrap();
    assert_eq!(database.pending_notifications().unwrap().len(), 1);
    assert!(database.notifications().unwrap()[0].read_at_utc.is_none());
}

#[tokio::test]
async fn one_shot_requires_the_hosts_explicit_initial_sync_policy() {
    let runtime = Runtime::new(
        database(None),
        dependencies(
            Arc::new(StaticFetcher(vec![])),
            Arc::new(|_, _| Ok(())),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    assert!(
        runtime
            .clone()
            .run(RunMode::Once)
            .await
            .unwrap_err()
            .contains("initial synchronization")
    );
    assert!(runtime.is_stopped());
}

struct BlockingResolver {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

struct SignallingFetcher(Arc<Notify>);
impl SourceFetcher for SignallingFetcher {
    fn check(&self, source: GiveawaySource, _: Option<String>) -> SourceFuture<'_> {
        Box::pin(async move {
            self.0.notify_one();
            SourceCheckResult {
                checked_sources: vec![source],
                items: vec![item(source, "42")],
                failures: vec![],
            }
        })
    }
}

#[tokio::test]
async fn shutdown_does_not_wait_for_an_updater_holding_the_commit_gate() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    let fetched = Arc::new(Notify::new());
    let runtime = Runtime::new(
        database.clone(),
        dependencies(
            Arc::new(SignallingFetcher(fetched.clone())),
            Arc::new(|_, _| Ok(())),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    let gate = runtime.data_operation();
    let _updater = gate.try_acquire().unwrap();
    let monitor = tokio::spawn(runtime.clone().run(RunMode::Once));
    fetched.notified().await;
    tokio::task::yield_now().await;
    tokio::time::timeout(Duration::from_secs(2), runtime.shutdown())
        .await
        .unwrap();
    assert!(monitor.await.unwrap().unwrap().interrupted);
    assert_eq!(
        database.lock().unwrap().counts().unwrap().tracked_giveaways,
        0
    );
}
impl RedirectResolver for BlockingResolver {
    fn resolve_batch(&self, urls: Vec<String>) -> RedirectLookup<'_> {
        Box::pin(async move {
            self.started.notify_one();
            self.release.notified().await;
            urls.into_iter()
                .map(|url| (url, Ok("https://givee.club/en/event/42".to_owned())))
                .collect()
        })
    }
}

#[tokio::test]
async fn redirect_results_read_before_cleanup_cannot_recreate_cleared_cache() {
    let database = database(Some(InitialSyncMode::NotifyCurrent));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let pipeline = Arc::new(RedirectPipeline::new(
        database.clone(),
        Arc::new(BlockingResolver {
            started: started.clone(),
            release: release.clone(),
        }),
        Arc::new(|_| {}),
    ));
    let mut giveaway = item(GiveawaySource::FreeSteamKeys, "42");
    giveaway.url = "https://www.freesteamkeys.com/open/42/".to_owned();
    let url = giveaway.url.clone();
    let active_pipeline = pipeline.clone();
    let check = tokio::spawn(async move {
        active_pipeline
            .prepare_source_check(SourceCheckResult {
                checked_sources: vec![giveaway.source],
                items: vec![giveaway],
                failures: vec![],
            })
            .await
    });
    started.notified().await;
    pipeline.invalidate();
    database.lock().unwrap().clear_giveaway_data().unwrap();
    pipeline.invalidate();
    release.notify_one();
    let (_, unresolved) = check.await.unwrap();
    assert_eq!(unresolved, 1);
    assert!(
        database
            .lock()
            .unwrap()
            .cached_redirect(&url)
            .unwrap()
            .is_none()
    );
}
