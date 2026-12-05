use std::sync::atomic::{AtomicUsize, Ordering};

use giveaway_scout_core::{GameStore, GiveawayItem, GiveawayKind, InitialSyncMode, SourcePhase};

use super::*;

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
    }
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

struct DelayedEpicFetcher {
    fetcher: StaticFetcher,
    release: Arc<Notify>,
}

impl SourceFetcher for DelayedEpicFetcher {
    fn check(&self, source: GiveawaySource, _: Option<String>) -> SourceFuture<'_> {
        Box::pin(async move {
            if source == GiveawaySource::EpicGamesStore {
                self.release.notified().await;
            }
            self.fetcher.check(source, None).await
        })
    }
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
            Arc::new(DelayedEpicFetcher {
                fetcher: StaticFetcher(items),
                release: release.clone(),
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
            Arc::new(DelayedEpicFetcher {
                fetcher: StaticFetcher(items),
                release: release.clone(),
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
            Arc::new(DelayedEpicFetcher {
                fetcher: StaticFetcher(vec![epic_items().remove(0)]),
                release: Arc::new(Notify::new()),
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
