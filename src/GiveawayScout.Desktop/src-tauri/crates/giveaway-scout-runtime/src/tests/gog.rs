use super::*;
use crate::epic_regions::RegionFuture;
use crate::gog_fetch::{GogLookup, GogOffer};
use GiveawaySource::{GamerPower, GiveeClub};

const GP: &str = "https://www.gamerpower.com/open/memoria-gog-giveaway";
const ARTICLE: &str = "https://www.gamerpower.com/memoria-gog-giveaway";
const GIVEE: &str = "https://givee.club/event/1555";
const END: &str = "2099-12-28T14:00:59Z";

fn posts() -> [GiveawayItem; 2] {
    [
        GiveawayItem {
            title: "Memoria (GOG) Giveaway".into(),
            url: GP.into(),
            store: GameStore::Gog,
            ..item(GamerPower, "3910")
        },
        GiveawayItem {
            title: "Memoria".into(),
            url: GIVEE.into(),
            store: GameStore::Gog,
            ..item(GiveeClub, "event/1555")
        },
    ]
}

fn profile(db: Database, enabled: bool) -> SharedDatabase {
    db.update_settings(&AppSettings {
        initial_sync_mode: Some(InitialSyncMode::NotifyCurrent),
        gamer_power_enabled: true,
        givee_club_enabled: true,
        gog_notifications_enabled: enabled,
        games_for_farm_enabled: false,
        zeros_enabled: false,
        free_steam_keys_enabled: false,
        steam_db_enabled: false,
        fanatical_enabled: false,
        ..Default::default()
    })
    .unwrap();
    Arc::new(Mutex::new(db))
}

#[derive(Default)]
struct Store {
    missing_givee: bool,
    active: bool,
    requests: AtomicUsize,
}

impl GogLookup for Store {
    fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String> {
        Box::pin(async move {
            self.requests.fetch_add(1, Ordering::Relaxed);
            assert!(matches!(original, GP | GIVEE));
            (original == GP || !self.missing_givee).then(|| "memoria".to_owned())
        })
    }

    fn active(&self) -> RegionFuture<'_, GogOffer> {
        Box::pin(async move {
            self.requests.fetch_add(1, Ordering::Relaxed);
            self.active.then(|| GogOffer {
                slug: "memoria".into(),
                product_id: "1207659803".into(),
                expires_at_utc: END.into(),
            })
        })
    }
}

async fn run_once(db: &SharedDatabase, feed: Vec<GiveawayItem>, store: Arc<Store>) -> usize {
    let delivered = Arc::new(AtomicUsize::new(0));
    let count = delivered.clone();
    let mut deps = dependencies(
        Arc::new(StaticFetcher(feed)),
        Arc::new(move |card, _| {
            assert_eq!(card.title, "Memoria");
            count.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }),
        Arc::new(|_| {}),
    );
    deps.gog_lookup = Some(store);
    let rt = Runtime::new(db.clone(), deps).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(3), rt.run(RunMode::Once))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.completions.len(), 2);
    for check in report.completions {
        assert!(check.outcome.unwrap().failures.is_empty());
    }
    delivered.load(Ordering::Relaxed)
}

#[tokio::test]
async fn simultaneous_memoria_posts_notify_once_even_without_the_store_banner() {
    for active in [true, false] {
        let db = profile(Database::open_in_memory().unwrap(), true);
        let store = Arc::new(Store {
            active,
            ..Default::default()
        });
        assert_eq!(run_once(&db, posts().to_vec(), store.clone()).await, 1);
        assert_eq!(run_once(&db, posts().to_vec(), store).await, 0);
        let cards = db.lock().unwrap().notifications().unwrap();
        assert_eq!(cards.len(), 1);
        assert!(cards[0].detected_sources.contains(&GamerPower));
        assert!(cards[0].detected_sources.contains(&GiveeClub));
        assert_eq!(cards[0].expires_at_utc.as_deref(), active.then_some(END));
        if active {
            assert_eq!(cards[0].url, "https://www.gog.com/en#giveaway");
        } else {
            assert!(matches!(cards[0].url.as_str(), ARTICLE | GIVEE));
        }
    }
}

#[tokio::test]
async fn disabled_gog_skips_lookups_and_delivery() {
    let db = profile(Database::open_in_memory().unwrap(), false);
    let store = Arc::new(Store::default());
    assert_eq!(run_once(&db, posts().to_vec(), store.clone()).await, 0);
    assert_eq!(store.requests.load(Ordering::Relaxed), 0);
    assert!(db.lock().unwrap().notifications().unwrap().is_empty());
}

#[tokio::test]
async fn overdue_gog_wait_is_resolved_once_after_restart_without_fresh_posts() {
    for missing_givee in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.db");
        let db = profile(Database::open(&path).unwrap(), true);
        let store = Arc::new(Store {
            missing_givee: true,
            ..Default::default()
        });
        let [first, second] = posts();
        assert_eq!(run_once(&db, vec![first], store.clone()).await, 1);
        assert_eq!(run_once(&db, vec![second], store).await, 0);
        assert_eq!(db.lock().unwrap().notifications().unwrap().len(), 1);
        drop(db);
        // Advance only the saved deadline. No sleeps or system clock changes.
        let sql = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(
            sql.execute(
                "UPDATE gog_waits SET due_utc='2000-01-01T00:00:00Z'
                 WHERE EXISTS (SELECT 1 FROM notification_history h WHERE h.id=gog_waits.notification_id
                   AND unixepoch(due_utc)-unixepoch(h.received_at_utc) BETWEEN 899 AND 901)",
                [],
            )
            .unwrap(),
            1
        );
        drop(sql);
        let store = Arc::new(Store {
            missing_givee,
            ..Default::default()
        });
        for expected in [usize::from(missing_givee), 0] {
            let db = Arc::new(Mutex::new(Database::open(&path).unwrap()));
            assert_eq!(run_once(&db, vec![], store.clone()).await, expected);
            let db = db.lock().unwrap();
            assert!(db.pending_notifications().unwrap().is_empty());
            assert_eq!(
                db.notifications().unwrap().len(),
                1 + usize::from(missing_givee)
            );
        }
        assert!(store.requests.load(Ordering::Relaxed) > 0);
        let sql = rusqlite::Connection::open(&path).unwrap();
        let waits: i64 = sql
            .query_row("SELECT COUNT(*) FROM gog_waits", [], |row| row.get(0))
            .unwrap();
        assert_eq!(waits, 0);
    }
}

#[tokio::test]
async fn repair_old_memoria_pair_keeps_read_state_and_both_activation_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let db = profile(Database::open(&path).unwrap(), true);
    for post in posts() {
        let source = post.source;
        db.lock()
            .unwrap()
            .process_discovered_items(&[post], &[source])
            .unwrap();
    }
    drop(db);
    // Reproduce two independent, already delivered records from 1.5.0.
    let sql = rusqlite::Connection::open(&path).unwrap();
    sql.execute_batch(
        "DELETE FROM gog_waits;
         UPDATE campaigns SET anchor_history_id=(
           SELECT notification_id FROM notification_campaigns WHERE campaign_id=campaigns.id);
         UPDATE tracked_giveaways SET first_seen_utc=CASE source
           WHEN 'gamerPower' THEN '2026-12-25T15:12:17.26628Z' ELSE '2026-12-25T17:12:11.3430355Z' END;
         UPDATE notification_history SET delivery_state='delivered',received_at_utc=(
           SELECT first_seen_utc FROM tracked_giveaways t WHERE t.tracking_key=notification_history.tracking_key),
           read_at_utc=CASE source WHEN 'gamerPower' THEN '2026-12-25T17:04:44.337787Z' END;",
    )
    .unwrap();
    drop(sql);
    let db = Arc::new(Mutex::new(Database::open(&path).unwrap()));
    let previous = db.lock().unwrap().notifications().unwrap();
    assert_eq!(previous.len(), 2);
    assert_eq!(run_once(&db, vec![], Arc::new(Store::default())).await, 0);
    let db = db.lock().unwrap();
    let cards = db.notifications().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, previous[1].id);
    assert_eq!(cards[0].received_at_utc, previous[1].received_at_utc);
    assert_eq!(cards[0].read_at_utc, previous[1].read_at_utc);
    assert_eq!(cards[0].url, ARTICLE);
    assert_eq!(db.counts().unwrap().unread_notifications, 0);
    for original in previous {
        let alias = db.notification(&original.id).unwrap().unwrap();
        assert_eq!(alias.campaign_id, cards[0].campaign_id);
        assert_eq!(alias.url, ARTICLE);
        assert_eq!(alias.delivery_state, "delivered");
    }
}
