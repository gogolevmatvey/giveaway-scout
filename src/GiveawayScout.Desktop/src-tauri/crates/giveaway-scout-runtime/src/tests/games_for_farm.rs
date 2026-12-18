use super::*;
use giveaway_scout_core::{GAMES_FOR_FARM_FEED_URL, PageFetchError};

struct Pages {
    active: Vec<u32>,
    unavailable: Vec<u32>,
    requests: Arc<Mutex<Vec<u32>>>,
    in_flight: AtomicUsize,
    peak: Arc<AtomicUsize>,
}

impl PageFetcher for Pages {
    async fn get_text(&self, url: &str) -> Result<String, PageFetchError> {
        if url == GAMES_FOR_FARM_FEED_URL {
            return Ok(self.active.iter().map(|n| format!(
                r#"<div class="razdachi__card"><a class="card-content__title" href="/game?n={n}">Game {n}</a>
                   <div class="card-content__platforms"><img alt="vk"><img alt="site"></div></div>"#
            )).collect());
        }
        let n = url
            .strip_prefix("https://give.gamesforfarm.com/game?n=")
            .unwrap()
            .parse::<u32>()
            .unwrap();
        self.requests.lock().unwrap().push(n);
        let count = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(count, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        if self.unavailable.contains(&n) {
            return Err(PageFetchError::Connection("offline".into()));
        }
        Ok(match n {
            204 => include_str!(
                "../../../giveaway-scout-core/tests/fixtures/html/games-for-farm-204.html"
            ),
            206 => include_str!(
                "../../../giveaway-scout-core/tests/fixtures/html/games-for-farm-206.html"
            ),
            211 => include_str!(
                "../../../giveaway-scout-core/tests/fixtures/html/games-for-farm-211.html"
            ),
            225 => include_str!(
                "../../../giveaway-scout-core/tests/fixtures/html/games-for-farm-225.html"
            ),
            _ => panic!("unexpected page {n}"),
        }
        .into())
    }
}

fn profile(steam: bool) -> SharedDatabase {
    let db = database(None);
    {
        let db = db.lock().unwrap();
        let mut settings = db.settings().unwrap();
        settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
        settings.givee_club_enabled = false;
        settings.games_for_farm_enabled = true;
        settings.steam_notifications_enabled = steam;
        db.update_settings(&settings).unwrap();
    }
    db
}

async fn check(
    db: &SharedDatabase,
    active: &[u32],
    unavailable: &[u32],
    deliveries: usize,
) -> Vec<u32> {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let peak = Arc::new(AtomicUsize::new(0));
    let pages = Pages {
        active: active.to_vec(),
        unavailable: unavailable.to_vec(),
        requests: requests.clone(),
        peak: peak.clone(),
        in_flight: AtomicUsize::new(0),
    };
    let runtime = Runtime::new(
        db.clone(),
        dependencies(
            source_fetcher(pages),
            Arc::new(|_, _| Ok(())),
            Arc::new(|_| {}),
        ),
    )
    .unwrap();
    let report = runtime.run(RunMode::Once).await.unwrap();
    assert_eq!(report.completions.len(), 1);
    let completion = &report.completions[0];
    assert!(completion.outcome.as_ref().unwrap().failures.is_empty());
    assert_eq!(completion.delivery.delivered as usize, deliveries);
    let mut ids = requests.lock().unwrap().clone();
    assert_eq!(peak.load(Ordering::SeqCst), ids.len().min(2));
    ids.sort_unstable();
    ids
}

#[tokio::test]
async fn verifies_active_and_archived_pages_once_without_replaying_history() {
    let db = profile(true);
    assert_eq!(
        check(&db, &[206, 204, 211, 225, 206], &[206, 211], 4).await,
        [204, 206, 211, 225]
    );
    let mut expected = {
        let database = db.lock().unwrap();
        let records = database.notifications().unwrap();
        assert_eq!(records.len(), 4);
        let turtle = records.iter().find(|r| r.url.ends_with("?n=206")).unwrap();
        assert_eq!(turtle.store, GameStore::Unknown);
        database.mark_notification_read(&turtle.id).unwrap();
        database.notifications().unwrap()
    };
    for record in &mut expected {
        record.store = GameStore::Steam;
    }
    // 206 has left the feed. 211 is still active and is also in the history queue.
    assert_eq!(check(&db, &[211, 225], &[], 0).await, [206, 211]);
    assert_eq!(db.lock().unwrap().notifications().unwrap(), expected);
    assert!(check(&db, &[206, 204, 211, 225], &[], 0).await.is_empty());
    assert_eq!(db.lock().unwrap().notifications().unwrap(), expected);
}

#[tokio::test]
async fn resolves_store_before_filtering_and_retries_only_unknown_pages() {
    let db = profile(false);
    assert_eq!(check(&db, &[204, 206], &[206], 1).await, [204, 206]);
    let records = db.lock().unwrap().notifications().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].store, GameStore::Unknown);
    assert!(records[0].url.ends_with("?n=206"));
    assert_eq!(check(&db, &[204, 206], &[], 0).await, [206]);
    assert_eq!(
        db.lock().unwrap().notifications().unwrap()[0].store,
        GameStore::Steam
    );
}
