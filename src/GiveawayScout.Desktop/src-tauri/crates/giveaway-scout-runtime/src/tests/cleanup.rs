use super::*;
use tokio::time::timeout;

fn due_profile(source: bool, enabled: bool) -> (tempfile::TempDir, SharedDatabase) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let db = Database::open(&path).unwrap();
    let settings = AppSettings {
        auto_cleanup_enabled: enabled,
        givee_club_enabled: source,
        initial_sync_mode: Some(InitialSyncMode::Silent),
        free_steam_keys_enabled: false,
        gamer_power_enabled: false,
        games_for_farm_enabled: false,
        steam_db_enabled: false,
        zeros_enabled: false,
        fanatical_enabled: false,
        epic_games_store_enabled: false,
        ..Default::default()
    };
    db.update_settings(&settings).unwrap();
    let sql = rusqlite::Connection::open(path).unwrap();
    assert_eq!(
        sql.execute("UPDATE cleanup_schedule SET due_at=0 WHERE id=1", [])
            .unwrap(),
        1
    );
    (dir, Arc::new(Mutex::new(db)))
}

fn due_at(dir: &tempfile::TempDir) -> i64 {
    rusqlite::Connection::open(dir.path().join("profile.db"))
        .unwrap()
        .query_row(
            "SELECT due_at FROM cleanup_schedule WHERE id=1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn idle_watch_and_once_refresh_history_even_without_enabled_sources() {
    for mode in [RunMode::Watch, RunMode::Once] {
        let (dir, db) = due_profile(false, true);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let observer_db = db.clone();
        let runtime = Runtime::new(
            db,
            dependencies(
                Arc::new(StaticFetcher(vec![])),
                Arc::new(|_, _| panic!("maintenance must not deliver notifications")),
                Arc::new(move |event| {
                    if matches!(event, RuntimeEvent::HistoryChanged) {
                        // GPUI needs to be able to reload the profile after the commit.
                        assert!(observer_db.try_lock().unwrap().counts().is_ok());
                        tx.send(()).unwrap();
                    }
                }),
            ),
        )
        .unwrap();
        let started = OffsetDateTime::now_utc().unix_timestamp();
        let monitor = tokio::spawn(runtime.clone().run(mode));
        timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        if mode == RunMode::Watch {
            runtime.shutdown().await;
        }
        let report = monitor.await.unwrap().unwrap();
        assert!(report.completions.is_empty());
        assert!(rx.try_recv().is_err());
        let week = 7 * 86_400;
        let finished = OffsetDateTime::now_utc().unix_timestamp();
        assert!((started + week..=finished + week).contains(&due_at(&dir)));
    }
}

#[tokio::test]
async fn busy_gate_and_active_checks_defer_cleanup_without_advancing_its_deadline() {
    let (dir, db) = due_profile(true, true);
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let runtime = Runtime::new(
        db,
        dependencies(
            Arc::new(SlowFetcher {
                started: started.clone(),
                release: release.clone(),
                active: Arc::default(),
            }),
            Arc::new(|_, _| Ok(())),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    let gate = runtime.data_operation();
    let held = gate.try_acquire().unwrap();
    runtime.check_cleanup().await;
    assert_eq!(due_at(&dir), 0);
    drop(held);

    let monitor = tokio::spawn(runtime.clone().run(RunMode::Once));
    timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    runtime.check_cleanup().await;
    assert_eq!(due_at(&dir), 0);
    release.notify_one();
    assert_eq!(monitor.await.unwrap().unwrap().completions.len(), 1);
    assert!(due_at(&dir) > 0);
}

#[tokio::test]
async fn disabled_cleanup_preserves_overdue_profile_in_one_shot_mode() {
    let (dir, db) = due_profile(false, false);
    let runtime = Runtime::new(
        db,
        dependencies(
            Arc::new(StaticFetcher(vec![])),
            Arc::new(|_, _| Ok(())),
            Arc::new(|event| assert!(!matches!(event, RuntimeEvent::HistoryChanged))),
        ),
    )
    .unwrap();
    runtime.run(RunMode::Once).await.unwrap();
    assert_eq!(due_at(&dir), 0);
}
