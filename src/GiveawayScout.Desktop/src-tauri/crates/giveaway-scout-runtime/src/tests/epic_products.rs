use super::*;
use crate::epic_regions::{ProductCheck, RegionFuture};
use GiveawaySource::{EpicGamesStore as EPIC, GamerPower, GiveeClub};
use tokio::sync::oneshot;

const LIMIT: Duration = Duration::from_secs(5);

struct Request {
    country: String,
    urls: Vec<String>,
    reply: oneshot::Sender<Result<ProductCheck, SourceFailure>>,
}

struct Lookup(mpsc::UnboundedSender<Request>);

impl EpicRegionLookup for Lookup {
    fn supports_products(&self) -> bool {
        true
    }

    fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String> {
        Box::pin(async move {
            matches!(original, SKULL_GIVEE | SKULL_GAMERPOWER)
                .then(|| format!("{SKULL_PRODUCT}?from=partner"))
        })
    }

    fn restrictions<'a>(&'a self, _: &'a str) -> RegionFuture<'a, Restrictions> {
        panic!("a targeted product must not start a separate region lookup")
    }

    fn product_offers<'a>(
        &'a self,
        products: &'a [String],
        country: &'a str,
    ) -> RegionFuture<'a, Result<ProductCheck, SourceFailure>> {
        Box::pin(async move {
            let (reply, result) = oneshot::channel();
            self.0
                .send(Request {
                    country: country.to_owned(),
                    urls: products.to_vec(),
                    reply,
                })
                .unwrap();
            result.await.ok()
        })
    }
}

struct Fixture {
    runtime: Arc<Runtime>,
    requests: mpsc::UnboundedReceiver<Request>,
    deliveries: mpsc::UnboundedReceiver<NotificationRecord>,
    completions: mpsc::UnboundedReceiver<SourceCompletion>,
}

impl Fixture {
    fn new(items: Vec<GiveawayItem>) -> Self {
        let db = database(None);
        set_epic_region(&db, "US", true);
        Self::with_database(db, items)
    }

    fn with_database(db: SharedDatabase, items: Vec<GiveawayItem>) -> Self {
        Self::with_fetcher(db, Arc::new(StaticFetcher(items)))
    }

    fn with_fetcher(db: SharedDatabase, fetcher: Arc<dyn SourceFetcher>) -> Self {
        let (lookup, requests) = mpsc::unbounded_channel();
        let (sent, deliveries) = mpsc::unbounded_channel();
        let (checked, completions) = mpsc::unbounded_channel();
        let mut deps = dependencies(
            fetcher,
            Arc::new(move |record, _| {
                sent.send(record.clone()).unwrap();
                Ok(())
            }),
            Arc::new(move |event| {
                if let RuntimeEvent::SourceCompleted(result) = event
                    && result.source == EPIC
                {
                    checked.send(result).unwrap();
                }
            }),
        );
        deps.epic_region_lookup = Some(Arc::new(Lookup(lookup)));
        Self {
            runtime: Runtime::new(db, deps).unwrap(),
            requests,
            deliveries,
            completions,
        }
    }

    async fn request(&mut self) -> Request {
        self.request_for(&[SKULL_PRODUCT]).await
    }

    async fn request_for(&mut self, expected: &[&str]) -> Request {
        let mut request = tokio::time::timeout(LIMIT, self.requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.country, "US");
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        request.urls.sort_unstable();
        assert_eq!(request.urls, expected);
        request
    }

    async fn check(&mut self, expected: &[&str], result: Result<ProductCheck, SourceFailure>) {
        let task = tokio::spawn(self.runtime.clone().run(RunMode::Once));
        self.request_for(expected).await.reply.send(result).unwrap();
        let report = self.finish(task).await;
        for check in report.completions {
            assert!(check.outcome.unwrap().failures.is_empty());
        }
        assert!(self.completions.try_recv().is_ok());
        assert!(self.completions.try_recv().is_err());
    }

    async fn finish(&mut self, task: JoinHandle<Result<RunReport, String>>) -> RunReport {
        let report = tokio::time::timeout(LIMIT, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(self.requests.try_recv().is_err());
        report
    }
}

fn challenge() -> SourceFailure {
    SourceFailure {
        source: EPIC,
        reason: SourceFailureReason::CloudflareChallenge { status: 403 },
        message: "Product verification blocked".into(),
    }
}

fn product_offer() -> GiveawayItem {
    let now = OffsetDateTime::now_utc();
    let mut offer = epic_listing(
        EPIC,
        &format!("publisher:deluxe:{}", now.unix_timestamp() - 3600),
        SKULL_TITLE,
        SKULL_PRODUCT,
    );
    offer.details = Some((now + time::Duration::days(1)).format(&Rfc3339).unwrap());
    offer
}

fn direct_and_wrapped() -> Vec<GiveawayItem> {
    let [mut direct, wrapper] = skull_listings();
    direct.url =
        "https://store.epicgames.com/fr-FR/p/skull-and-bones--deluxe-edition/?ref=gp".into();
    vec![direct, wrapper]
}

#[tokio::test]
async fn weekly_delivery_precedes_one_product_request_and_one_epic_completion() {
    let weekly = epic_items()
        .into_iter()
        .find(|item| item.source == EPIC)
        .unwrap();
    let mut items = direct_and_wrapped();
    items.push(weekly.clone());
    let mut fixture = Fixture::new(items);
    let task = tokio::spawn(fixture.runtime.clone().run(RunMode::Once));
    let request = fixture.request().await;
    // Product data is still unavailable. The weekly promotion must already
    // be visible and delivered, while the sole Epic check stays open.
    let first = fixture.deliveries.try_recv().unwrap();
    assert_eq!(first.url, weekly.url);
    assert!(fixture.deliveries.try_recv().is_err());
    assert!(fixture.completions.try_recv().is_err());
    assert!(!task.is_finished());
    let history = fixture
        .runtime
        .database
        .lock()
        .unwrap()
        .notifications()
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].delivery_state, "delivered");
    request
        .reply
        .send(Ok(ProductCheck {
            items: vec![product_offer()],
            ..Default::default()
        }))
        .unwrap();
    let report = fixture.finish(task).await;
    let mut epic = report
        .completions
        .iter()
        .filter(|result| result.source == EPIC);
    let result = epic.next().unwrap();
    assert!(epic.next().is_none());
    assert_eq!(result.delivery.delivered, 2);
    assert_eq!(result.outcome.as_ref().unwrap().new_items.len(), 2);
    assert!(fixture.completions.try_recv().is_ok());
    assert!(fixture.completions.try_recv().is_err());
    let product = fixture.deliveries.try_recv().unwrap();
    assert_eq!(product.url, SKULL_PRODUCT);
    assert_eq!(product.origin_source, Some(EPIC));
    assert_eq!(product.detected_sources.len(), 3);
    assert!(fixture.deliveries.try_recv().is_err());
}

#[tokio::test]
async fn no_product_lookup_without_candidates_or_for_an_existing_weekly_offer() {
    let mut matched = direct_and_wrapped();
    matched.push(product_offer());
    for (items, expected) in [(Vec::new(), 0), (matched, 1)] {
        let mut fixture = Fixture::new(items);
        let task = tokio::spawn(fixture.runtime.clone().run(RunMode::Once));
        let report = fixture.finish(task).await;
        assert_eq!(
            report
                .completions
                .iter()
                .filter(|result| result.source == EPIC)
                .count(),
            1
        );
        assert!(
            fixture
                .completions
                .try_recv()
                .unwrap()
                .outcome
                .unwrap()
                .failures
                .is_empty()
        );
        assert_eq!(fixture.deliveries.len(), expected);
    }
}

#[tokio::test]
async fn earlier_wait_is_checked_but_region_access_alone_does_not_confirm_a_giveaway() {
    let mut fixture = Fixture::new(Vec::new());
    {
        let mut db = fixture.runtime.database.lock().unwrap();
        let [_, wrapper] = skull_listings();
        db.cache_epic_product_link(&wrapper.url, SKULL_PRODUCT)
            .unwrap();
        let previous = giveaway_scout_core::apply_source_check_in_batch(
            &mut db,
            SourceCheckResult {
                checked_sources: vec![wrapper.source],
                items: vec![wrapper],
                ..Default::default()
            },
            Some(42),
        )
        .unwrap();
        assert_eq!(previous.confirmation_checks, [EPIC]);
    }

    let task = tokio::spawn(fixture.runtime.clone().run(RunMode::Once));
    let request = fixture.request().await;
    let mut checked = ProductCheck::default();
    checked.restrictions.insert(
        SKULL_PRODUCT.to_owned(),
        Restrictions::from_country_lists(Some(vec!["US".into()]), None).unwrap(),
    );
    request.reply.send(Ok(checked)).unwrap();
    fixture.finish(task).await;
    let outcome = fixture.completions.try_recv().unwrap().outcome.unwrap();
    assert!(outcome.failures.is_empty());
    assert!(outcome.new_items.is_empty());
    assert!(fixture.deliveries.try_recv().is_err());
    let db = fixture.runtime.database.lock().unwrap();
    assert_eq!(db.pending_epic_products("US").unwrap(), [SKULL_PRODUCT]);
    assert!(db.notifications().unwrap().is_empty());
}

#[tokio::test]
async fn blocked_products_deliver_one_listing_without_a_warning_or_early_retry() {
    let mut fixture = Fixture::new(skull_listings().to_vec());
    let task = tokio::spawn(fixture.runtime.clone().run(RunMode::Watch));
    let request = fixture.request().await;
    assert!(fixture.deliveries.try_recv().is_err());
    request.reply.send(Err(challenge())).unwrap();
    let result = tokio::time::timeout(LIMIT, fixture.completions.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(result.outcome.unwrap().failures.is_empty());
    let delivery = fixture.deliveries.try_recv().unwrap();
    assert_eq!(delivery.url, SKULL_PRODUCT);
    assert_eq!(delivery.origin_source, Some(EPIC));
    assert!(matches!(
        delivery.source.as_str(),
        "gamerPower" | "giveeClub"
    ));
    assert!(delivery.expires_at_utc.is_none());
    assert!(delivery.detected_sources.contains(&GamerPower));
    assert!(delivery.detected_sources.contains(&GiveeClub));
    assert!(!delivery.detected_sources.contains(&EPIC));
    let status = fixture
        .runtime
        .source_states()
        .unwrap()
        .into_iter()
        .find(|s| s.source == EPIC)
        .unwrap();
    assert_eq!(status.phase, SourcePhase::Ok);
    assert!(status.last_warning.is_none());
    assert!(status.last_error.is_none());
    let checked =
        OffsetDateTime::parse(status.last_completed_at_utc.as_deref().unwrap(), &Rfc3339).unwrap();
    let due =
        OffsetDateTime::parse(status.next_check_at_utc.as_deref().unwrap(), &Rfc3339).unwrap();
    {
        let db = fixture.runtime.database.lock().unwrap();
        let interval = db.settings().unwrap().check_interval_for(EPIC);
        assert_eq!((due - checked).whole_minutes(), i64::from(interval));
        assert!(db.next_epic_link_retry().unwrap().is_none());
        assert_eq!(db.pending_epic_products("US").unwrap(), [SKULL_PRODUCT]);
        let history = db.notifications().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, delivery.id);
        assert_eq!(history[0].delivery_state, "delivered");
        assert_eq!(db.counts().unwrap().unread_notifications, 1);
        assert!(db.pending_notifications().unwrap().is_empty());
    }
    assert!(fixture.deliveries.try_recv().is_err());
    fixture.runtime.request_shutdown();
    assert!(fixture.finish(task).await.interrupted);
}

#[tokio::test]
async fn product_failure_does_not_hide_a_weekly_feed_error() {
    struct WeeklyTimeout(StaticFetcher);
    impl SourceFetcher for WeeklyTimeout {
        fn check(&self, source: GiveawaySource, country: Option<String>) -> SourceFuture<'_> {
            if source != EPIC {
                return self.0.check(source, country);
            }
            Box::pin(async move {
                SourceCheckResult {
                    checked_sources: vec![source],
                    failures: vec![SourceFailure {
                        source,
                        reason: SourceFailureReason::Timeout,
                        message: "Weekly feed timed out".into(),
                    }],
                    ..Default::default()
                }
            })
        }
    }

    let db = database(None);
    set_epic_region(&db, "US", true);
    let fetcher = WeeklyTimeout(StaticFetcher(direct_and_wrapped()));
    let mut fixture = Fixture::with_fetcher(db, Arc::new(fetcher));
    let task = tokio::spawn(fixture.runtime.clone().run(RunMode::Once));
    let request = fixture.request().await;
    request.reply.send(Err(challenge())).unwrap();
    fixture.finish(task).await;
    let result = fixture.completions.try_recv().unwrap().outcome.unwrap();
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].reason, SourceFailureReason::Timeout);
    assert_eq!(result.failures[0].message, "Weekly feed timed out");
}

#[tokio::test]
async fn transport_errors_and_missing_browser_keep_the_same_unread_card_across_checks() {
    let mut first = Fixture::new(direct_and_wrapped());
    let database = first.runtime.database.clone();
    let mut expected = None;
    for reason in [
        SourceFailureReason::EpicCatalogUnavailable,
        SourceFailureReason::Timeout,
        SourceFailureReason::Connection,
        SourceFailureReason::Http { status: 429 },
        SourceFailureReason::EpicCatalogRegionUnverified,
    ] {
        first
            .check(
                &[SKULL_PRODUCT],
                Err(SourceFailure {
                    source: EPIC,
                    reason,
                    message: "Optional product check failed".into(),
                }),
            )
            .await;
        assert_eq!(first.deliveries.len(), usize::from(expected.is_none()));
        let history = database.lock().unwrap().notifications().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(
            &history[0],
            expected.get_or_insert_with(|| history[0].clone())
        );
        assert!(history[0].read_at_utc.is_none());
        first = Fixture::with_database(database.clone(), direct_and_wrapped());
    }
}

#[tokio::test]
async fn partial_check_keeps_verified_results_and_falls_back_only_for_unknown_products() {
    const REJECTED: &str = "https://store.epicgames.com/p/demonic-mahjong-b2778d";
    let mut listings = direct_and_wrapped();
    listings.push(epic_listing(
        GamerPower,
        "1301",
        "Pinlody Midnight Gold",
        PINLODY_PRODUCT,
    ));
    listings.push(epic_listing(
        GiveeClub,
        "event/1551",
        "Demonic Mahjong",
        REJECTED,
    ));
    let mut fixture = Fixture::new(listings);
    let offer = product_offer();
    let deadline = offer.details.clone();
    let mut checked = ProductCheck {
        items: vec![offer],
        failure: Some(challenge()),
        ..Default::default()
    };
    checked.rejected.insert(REJECTED.to_owned());
    checked.restrictions.insert(
        PINLODY_PRODUCT.to_owned(),
        Restrictions::from_country_lists(Some(vec!["US".into()]), None).unwrap(),
    );
    fixture
        .check(&[SKULL_PRODUCT, PINLODY_PRODUCT, REJECTED], Ok(checked))
        .await;

    let db = fixture.runtime.database.lock().unwrap();
    assert_eq!(db.pending_epic_products("US").unwrap(), [PINLODY_PRODUCT]);
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 2);
    let official = history.iter().find(|row| row.url == SKULL_PRODUCT).unwrap();
    assert_eq!(official.expires_at_utc, deadline);
    assert!(official.detected_sources.contains(&EPIC));
    let pending = history
        .iter()
        .find(|row| row.url == PINLODY_PRODUCT)
        .unwrap();
    assert_eq!(pending.origin_source, Some(EPIC));
    assert_eq!(pending.detected_sources, [GamerPower]);
    assert!(pending.expires_at_utc.is_none());
    assert_eq!(fixture.deliveries.len(), 2);
    assert!(history.iter().all(|row| row.delivery_state == "delivered"));
}

#[tokio::test]
async fn later_confirmation_updates_the_read_card_without_a_second_delivery() {
    let mut first = Fixture::new(direct_and_wrapped());
    let db = first.runtime.database.clone();
    let mut allowed = ProductCheck::default();
    allowed.restrictions.insert(
        SKULL_PRODUCT.to_owned(),
        Restrictions::from_country_lists(Some(vec!["US".into()]), None).unwrap(),
    );
    first.check(&[SKULL_PRODUCT], Ok(allowed)).await;
    let delivered = first.deliveries.try_recv().unwrap();
    assert!(first.deliveries.try_recv().is_err());
    assert!(!delivered.detected_sources.contains(&EPIC));
    let before = {
        let db = db.lock().unwrap();
        db.mark_notification_read(&delivered.id).unwrap();
        db.notifications().unwrap().pop().unwrap()
    };
    assert!(before.read_at_utc.is_some());

    let mut retry = Fixture::with_database(db.clone(), direct_and_wrapped());
    retry.check(&[SKULL_PRODUCT], Err(challenge())).await;
    assert!(retry.deliveries.try_recv().is_err());
    assert_eq!(
        db.lock().unwrap().notifications().unwrap(),
        std::slice::from_ref(&before)
    );

    // Both aggregators may have stopped listing the game by the next run.
    let mut confirmation = Fixture::with_database(db.clone(), vec![]);
    let offer = product_offer();
    let deadline = offer.details.clone();
    confirmation
        .check(
            &[SKULL_PRODUCT],
            Ok(ProductCheck {
                items: vec![offer],
                ..Default::default()
            }),
        )
        .await;
    assert!(confirmation.deliveries.try_recv().is_err());
    let db = db.lock().unwrap();
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    let after = &history[0];
    assert_eq!(after.id, before.id);
    assert_eq!(after.received_at_utc, before.received_at_utc);
    assert_eq!(after.read_at_utc, before.read_at_utc);
    assert_eq!(after.delivery_state, "delivered");
    assert_eq!(after.expires_at_utc, deadline);
    assert_eq!(after.url, SKULL_PRODUCT);
    assert_eq!(after.title, SKULL_TITLE);
    assert_eq!(after.detected_sources.len(), 3);
    assert!(after.detected_sources.contains(&EPIC));
    assert!(db.pending_epic_products("US").unwrap().is_empty());
    assert!(db.pending_notifications().unwrap().is_empty());
}

#[tokio::test]
async fn definitive_rejection_removes_only_the_provisional_card_and_retains_seen_listings() {
    let weekly = epic_items()
        .into_iter()
        .find(|item| item.source == EPIC)
        .unwrap();
    let mut listings = direct_and_wrapped();
    listings.push(weekly.clone());
    let mut first = Fixture::new(listings);
    first.check(&[SKULL_PRODUCT], Err(challenge())).await;
    let db = first.runtime.database.clone();
    assert_eq!(db.lock().unwrap().counts().unwrap().unread_notifications, 2);

    let mut next = Fixture::with_database(db.clone(), vec![]);
    let mut negative = ProductCheck::default();
    negative.rejected.insert(SKULL_PRODUCT.to_owned());
    next.check(&[SKULL_PRODUCT], Ok(negative)).await;
    assert!(next.deliveries.try_recv().is_err());
    let db = db.lock().unwrap();
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].url, weekly.url);
    assert_eq!(db.counts().unwrap().unread_notifications, 1);
    assert_eq!(db.counts().unwrap().tracked_giveaways, 3);
    assert!(db.pending_notifications().unwrap().is_empty());
    assert!(db.pending_epic_products("US").unwrap().is_empty());
}

#[tokio::test]
async fn unresolved_epic_post_uses_the_article_without_looking_up_a_guessed_product() {
    let listing = epic_listing(
        GamerPower,
        "1301",
        "Pinlody Midnight Gold",
        PINLODY_GAMERPOWER,
    );
    let mut first = Fixture::new(vec![listing.clone()]);
    let task = tokio::spawn(first.runtime.clone().run(RunMode::Once));
    first.finish(task).await;
    let sent = first.deliveries.try_recv().unwrap();
    assert_eq!(sent.url, PINLODY_GAMERPOWER.replace("/open/", "/"));
    assert_eq!(sent.origin_source, Some(EPIC));
    assert!(first.deliveries.try_recv().is_err());
    let db = first.runtime.database.clone();
    let mut second = Fixture::with_database(db.clone(), vec![listing]);
    let task = tokio::spawn(second.runtime.clone().run(RunMode::Once));
    second.finish(task).await;
    assert!(second.deliveries.try_recv().is_err());
    let db = db.lock().unwrap();
    assert!(db.pending_epic_products("US").unwrap().is_empty());
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, sent.id);
}

#[tokio::test]
async fn blocked_products_respect_a_silent_first_run_after_restart() {
    let db = database(None);
    {
        let db = db.lock().unwrap();
        let mut settings = db.settings().unwrap();
        settings.initial_sync_mode = Some(InitialSyncMode::Silent);
        settings.epic_games_country = Some("US".into());
        settings.epic_games_store_enabled = true;
        settings.gamer_power_enabled = true;
        db.update_settings(&settings).unwrap();
    }
    for _ in 0..2 {
        let mut fixture = Fixture::with_database(db.clone(), direct_and_wrapped());
        fixture.check(&[SKULL_PRODUCT], Err(challenge())).await;
        assert!(fixture.deliveries.try_recv().is_err());
        assert!(db.lock().unwrap().notifications().unwrap().is_empty());
    }
}

#[tokio::test]
async fn changing_store_country_cancels_the_inflight_product_request() {
    let mut fixture = Fixture::new(skull_listings().to_vec());
    let task = tokio::spawn(fixture.runtime.clone().run(RunMode::Once));
    let request = fixture.request().await;
    set_epic_region(&fixture.runtime.database, "RU", true);
    fixture.runtime.reconfigure().unwrap();
    let report = fixture.finish(task).await;
    assert!(request.reply.is_closed());
    assert!(
        report
            .completions
            .iter()
            .all(|result| result.source != EPIC)
    );
    assert!(fixture.completions.try_recv().is_err());
    assert!(fixture.deliveries.try_recv().is_err());
    let db = fixture.runtime.database.lock().unwrap();
    assert!(db.pending_epic_products("RU").unwrap().is_empty());
    assert!(db.notifications().unwrap().is_empty());
}
