use super::*;
use GiveawaySource::{EpicGamesStore, GamerPower, GiveeClub};
use giveaway_scout_core::apply_source_check_in_batch;

const GIVEE: &str = "https://givee.club/event/1551";
const GP: &str = "https://www.gamerpower.com/open/demonic-mahjong-epic-games-giveaway";
const PRODUCT: &str = "https://store.epicgames.com/p/demonic-mahjong-b2778d";

fn posts() -> [GiveawayItem; 2] {
    [
        epic_listing(GiveeClub, "event/1551", "Demonic Mahjong", GIVEE),
        epic_listing(GamerPower, "3902", "Demonic Mahjong", GP),
    ]
}

fn legacy_pair() -> SharedDatabase {
    let database = database(None);
    set_epic_region(&database, "RU", false);
    {
        let mut db = database.lock().unwrap();
        for post in posts() {
            apply_source_check_in_batch(
                &mut db,
                SourceCheckResult {
                    checked_sources: vec![post.source],
                    items: vec![post],
                    failures: vec![],
                },
                Some(1),
            )
            .unwrap();
        }
        let history = db.notifications().unwrap();
        assert_eq!(history.len(), 2);
        for row in &history {
            db.record_notification_delivered(&row.id).unwrap();
        }
        db.mark_notification_read(&history[0].id).unwrap();
        db.cache_epic_product_link(GP, PRODUCT).unwrap();
        assert_eq!(db.epic_history_lookup().unwrap().unwrap(), [GIVEE]);
    }
    set_epic_region(&database, "RU", true);
    database
}

struct PublicLinks;

impl EpicRegionLookup for PublicLinks {
    fn resolve<'a>(
        &'a self,
        original: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move { matches!(original, GIVEE | GP).then(|| PRODUCT.to_owned()) })
    }
}

struct ReferenceOnly;
impl SourceFetcher for ReferenceOnly {
    fn check(&self, source: GiveawaySource, country: Option<String>) -> SourceFuture<'_> {
        Box::pin(async move {
            let mut items = Vec::new();
            if source == EpicGamesStore && country.as_deref() == Some("US") {
                let now = OffsetDateTime::now_utc();
                let mut offer = epic_listing(
                    source,
                    &format!("namespace:mahjong:{}", now.unix_timestamp() - 3600),
                    "Demonic Mahjong",
                    PRODUCT,
                );
                offer.details = Some((now + time::Duration::days(1)).format(&Rfc3339).unwrap());
                items.push(offer);
            }
            SourceCheckResult {
                checked_sources: vec![source],
                items,
                failures: vec![],
            }
        })
    }
}

fn isolated_runtime(
    db: SharedDatabase,
    fetcher: Arc<dyn SourceFetcher>,
    resolver: Arc<dyn EpicRegionLookup>,
) -> Arc<Runtime> {
    let mut deps = dependencies(
        fetcher,
        Arc::new(|_, _| panic!("unexpected delivery")),
        Arc::new(|_| {}),
    );
    deps.epic_region_lookup = Some(resolver);
    Runtime::new(db, deps).unwrap()
}

#[tokio::test]
async fn epic_foreign_period_only_repairs_history_and_never_ingests_a_foreign_offer() {
    let db = legacy_pair();
    let before = db.lock().unwrap().notifications().unwrap();
    let rt = isolated_runtime(db.clone(), Arc::new(ReferenceOnly), Arc::new(PublicLinks));
    let report = rt.run(RunMode::Once).await.unwrap();
    for check in report.completions {
        assert!(check.outcome.unwrap().new_items.is_empty());
    }
    let db = db.lock().unwrap();
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, before[1].id);
    assert_eq!(history[0].detected_sources.len(), 2);
    assert_eq!(history[0].delivery_state, "delivered");
    assert_eq!(db.counts().unwrap().unread_notifications, 0);
    assert_eq!(db.counts().unwrap().tracked_giveaways, 2);
    assert_eq!(
        db.settings().unwrap().epic_games_country.as_deref(),
        Some("RU")
    );
    assert!(db.epic_history_lookup().unwrap().is_none());
}

#[tokio::test]
async fn epic_unavailable_source_links_survive_and_require_a_local_offer() {
    let db = database(None);
    set_epic_region(&db, "RU", true);
    let rt = isolated_runtime(
        db.clone(),
        Arc::new(StaticFetcher(posts().to_vec())),
        Arc::new(FixtureEpicRegions::default()),
    );
    let report = rt.run(RunMode::Once).await.unwrap();
    for c in report.completions {
        assert!(c.outcome.unwrap().new_items.is_empty());
    }
    {
        let db = db.lock().unwrap();
        assert!(db.notifications().unwrap().is_empty());
        assert!(db.next_epic_link_retry().unwrap().is_some());
        for url in [GIVEE, GP] {
            db.cache_redirect(url, None, Some("2020-01-01T00:00:00Z"))
                .unwrap();
        }
    }
    // A restart with empty source feeds must still resolve both links.
    let rt = isolated_runtime(db.clone(), Arc::new(ReferenceOnly), Arc::new(PublicLinks));
    rt.run(RunMode::Once).await.unwrap();
    let db = db.lock().unwrap();
    assert!(db.notifications().unwrap().is_empty());
    assert!(db.next_epic_link_retry().unwrap().is_none());
    for url in [GIVEE, GP] {
        assert_eq!(
            db.cached_redirect(url).unwrap().unwrap().url.as_deref(),
            Some(PRODUCT)
        );
    }
}

#[tokio::test]
async fn epic_retry_releases_only_a_verified_external_claim_once() {
    struct Publisher;
    impl EpicRegionLookup for Publisher {
        fn resolve<'a>(
            &'a self,
            original: &'a str,
        ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
            Box::pin(async move {
                (original == GIVEE).then(|| "https://publisher.example/claim".to_owned())
            })
        }
    }
    for in_feed in [false, true] {
        let db = database(None);
        set_epic_region(&db, "RU", true);
        let rt = isolated_runtime(
            db.clone(),
            Arc::new(StaticFetcher(posts().to_vec())),
            Arc::new(FixtureEpicRegions::default()),
        );
        rt.run(RunMode::Once).await.unwrap();
        {
            let db = db.lock().unwrap();
            for url in [GIVEE, GP] {
                db.cache_redirect(url, None, Some("2020-01-01T00:00:00Z"))
                    .unwrap();
            }
        }
        let (sent, mut received) = mpsc::unbounded_channel();
        for _ in 0..2 {
            let sent = sent.clone();
            let feed = if in_feed {
                posts().to_vec()
            } else {
                Vec::new()
            };
            let mut deps = dependencies(
                Arc::new(StaticFetcher(feed)),
                Arc::new(move |row, _| {
                    sent.send(row.url.clone()).unwrap();
                    Ok(())
                }),
                Arc::new(|_| {}),
            );
            deps.epic_region_lookup = Some(Arc::new(Publisher));
            let rt = Runtime::new(db.clone(), deps).unwrap();
            rt.run(RunMode::Once).await.unwrap();
        }
        assert_eq!(received.try_recv().unwrap(), GIVEE);
        assert!(received.try_recv().is_err());
        let db = db.lock().unwrap();
        assert_eq!(db.notifications().unwrap().len(), 1);
        assert!(
            db.cached_redirect(GP)
                .unwrap()
                .unwrap()
                .retry_after_utc
                .is_some()
        );
        assert!(db.due_epic_links().unwrap().is_empty());
    }
}

#[tokio::test]
#[ignore = "Live Demonic Mahjong promotion period on the Epic store"]
async fn live_demonic_mahjong_epic_history() {
    let db = legacy_pair();
    let lookup = crate::epic_regions::production_epic_region_lookup();
    let fetcher = Arc::new(PageFetcherAdapter {
        pages: HttpPageFetcher::with_policy(8, 0).unwrap(),
        steam_pages: None,
        live_catalog: false,
    });
    let rt = isolated_runtime(db.clone(), fetcher.clone(), lookup);
    let settings = db.lock().unwrap().settings().unwrap();
    let evidence = rt
        .epic_history_evidence(fetcher.as_ref(), &settings)
        .await
        .unwrap();
    let db = db.lock().unwrap();
    evidence.cache_links(&db).unwrap();
    assert_eq!(evidence.reconcile(&db).unwrap(), 1);
    assert_eq!(db.notifications().unwrap().len(), 1);
    assert_eq!(db.counts().unwrap().unread_notifications, 0);
    assert!(db.pending_notifications().unwrap().is_empty());
}
