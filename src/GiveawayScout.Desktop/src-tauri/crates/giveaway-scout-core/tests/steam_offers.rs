use std::{
    collections::VecDeque,
    sync::{Mutex, atomic::AtomicUsize},
    time::Duration,
};

use giveaway_scout_core::{
    GameStore, GiveawayItem, GiveawayKind, GiveawaySource, PageFetchError, PageFetcher,
    check_steam_db_with_dlc,
    monitoring::check_steam_db_in_batch,
    sources::STEAM_DB_FEED_URL,
    steam_offers::{
        PicsPackage, SteamCatalog, SteamOffer, SteamStoreResult, candidate_app_id, store_offers,
        store_offers_in_batch,
    },
};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use url::Url;

const CLAIM: &str = "https://store.steampowered.com/app/222621/The_Holiday_Express/";
const DLC: u32 = 222621;
const PARENT: u32 = 24010;
const PACKAGE: u32 = 1998885;
const DEADLINE: i64 = 1799085600;

fn dlc(id: u32, parent: u32, package: u32) -> Value {
    json!({
        "id": id, "appid": id, "item_type": 0, "type": 4,
        "success": 1, "visible": true, "name": "The Holiday Express",
        "related_items": {"parent_appid": parent},
        "purchase_options": [{
            "packageid": package,
            "is_free_to_keep": true,
            "final_price_in_cents": "0",
            "free_to_keep_ends": OffsetDateTime::now_utc().unix_timestamp() + 86400
        }]
    })
}

fn game(id: u32) -> Value {
    json!({
        "id": id, "appid": id, "item_type": 0, "type": 0,
        "success": 1, "visible": true, "name": "Train Simulator Classic", "is_free": true
    })
}

type Batch = (Vec<u32>, Vec<Value>);

#[derive(Default)]
struct Store {
    batches: Mutex<VecDeque<Batch>>,
    feed: Option<Value>,
    timeout_on: Option<u32>,
    country: Option<&'static str>,
}

impl Store {
    fn new(expected: impl IntoIterator<Item = Batch>) -> Self {
        Self {
            batches: Mutex::new(expected.into_iter().collect()),
            ..Self::default()
        }
    }
}

impl PageFetcher for Store {
    async fn get_text(&self, url: &str) -> Result<String, PageFetchError> {
        if url == STEAM_DB_FEED_URL {
            return Ok(self.feed.as_ref().unwrap().to_string());
        }
        let url = Url::parse(url).unwrap();
        assert_eq!(
            url.origin().ascii_serialization(),
            "https://api.steampowered.com"
        );
        assert_eq!(url.path(), "/IStoreBrowseService/GetItems/v1/");
        let (key, encoded) = url.query_pairs().next().unwrap();
        assert_eq!(key, "input_json");
        let req: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(req["context"]["country_code"], self.country.unwrap_or("RU"));
        assert_eq!(req["data_request"]["include_all_purchase_options"], true);
        let (expected, rows) = self
            .batches
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected lookup");
        let ids = expected
            .iter()
            .map(|id| json!({"appid":id}))
            .collect::<Vec<_>>();
        assert_eq!(req["ids"], json!(ids));
        if self.timeout_on.is_some_and(|id| expected.contains(&id)) {
            return Err(PageFetchError::Timeout("Steam lookup timed out".into()));
        }
        Ok(json!({"response":{"store_items":rows}}).to_string())
    }
}

#[test]
fn only_eligible_dlc_and_trusted_links_can_supply_the_appid() {
    let mut item = GiveawayItem {
        source: GiveawaySource::FreeSteamKeys,
        source_id: "8".into(),
        title: "Not proof of any game".into(),
        url: CLAIM.into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: true,
        details: None,
    };
    assert_eq!(candidate_app_id(&item, None), Some(DLC));
    assert_eq!(
        candidate_app_id(&item, Some("https://store.steampowered.com/app/1/")),
        None
    );
    for url in [
        "https://store.steampowered.com.invalid/app/222621/",
        "https://store.steampowered.com/app/4294967296/",
        "https://store.steampowered.com/app/0/",
        "http://store.steampowered.com/app/222621/",
        "https://store.steampowered.com/sub/1998885/",
        "https://example.com/open/8",
    ] {
        item.url = url.into();
        assert_eq!(candidate_app_id(&item, None), None);
        assert_eq!(candidate_app_id(&item, Some(CLAIM)), None);
    }
    item.url = "https://www.freesteamkeys.com/open/8".into();
    assert_eq!(candidate_app_id(&item, None), None);
    assert_eq!(candidate_app_id(&item, Some(CLAIM)), Some(DLC));
    item.source = GiveawaySource::GamerPower;
    item.url = "https://www.gamerpower.com/open/the-holiday-express".into();
    assert_eq!(candidate_app_id(&item, Some(CLAIM)), Some(DLC));
    item.is_dlc = false;
    assert_eq!(candidate_app_id(&item, Some(CLAIM)), None);
    item.is_dlc = true;
    item.store = GameStore::Gog;
    assert_eq!(candidate_app_id(&item, Some(CLAIM)), None);
    item.store = GameStore::Steam;
    item.kind = GiveawayKind::Raffle;
    assert_eq!(candidate_app_id(&item, Some(CLAIM)), None);
}

#[tokio::test]
async fn steamdb_keeps_game_and_dlc_separate_in_the_requested_market() {
    let now = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
    let post = |text: &str, link: &str| {
        json!({"post":{
            "author":{"did":"did:plc:5rpt2nfpjlfmrncbbrgoucm5"},
            "record":{"text":text, "createdAt":now, "embed":{"external":{"uri":link}}}
        }})
    };
    let mut other_game = dlc(42, 1, 16);
    other_game["type"] = json!(0);
    let mut fetcher = Store::new([
        (vec![DLC], vec![dlc(DLC, PARENT, PACKAGE)]),
        (vec![42], vec![other_game]),
    ]);
    fetcher.feed = Some(json!({"feed":[
        post("New free to keep DLC giveaway on Steam: The Holiday Express",CLAIM),
        post("Game is free to keep on Steam","https://store.steampowered.com/app/42/"),
    ]}));
    let result = check_steam_db_with_dlc(&fetcher, "RU").await;
    assert!(result.failures.is_empty());
    assert_eq!(result.items.len(), 2);
    let candidate = &result.items[0];
    assert!(candidate.is_dlc);
    assert_eq!(candidate.source_id, "222621:1998885");
    assert_eq!(candidate_app_id(candidate, None), Some(DLC));
    assert!(!result.items[1].is_dlc);
    assert_eq!(result.items[1].source_id, "42:16");
}

#[tokio::test]
async fn steamdb_and_aggregators_share_dlc_and_parent_in_either_order() {
    let now = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
    for steamdb_first in [true, false] {
        let catalog = SteamCatalog::default();
        let saved = AtomicUsize::default();
        let mut store = Store::new([
            (vec![DLC], vec![dlc(DLC, PARENT, PACKAGE)]),
            (vec![PARENT], vec![game(PARENT)]),
            (vec![DLC + 1], vec![dlc(DLC + 1, PARENT, PACKAGE + 1)]),
        ]);
        store.feed = Some(json!({"feed":[{"post":{
            "author":{"did":"did:plc:5rpt2nfpjlfmrncbbrgoucm5"},
            "record":{"text":"New free to keep DLC giveaway on Steam: The Holiday Express",
                      "createdAt":now, "embed":{"external":{"uri":CLAIM}}}
        }}]}));
        let db = check_steam_db_in_batch(&store, "RU", &catalog, &saved);
        let first = store_offers_in_batch(&store, "RU", &[DLC], &catalog, &saved);
        let (feed, offers) = if steamdb_first {
            (db.await, first.await.unwrap())
        } else {
            let offers = first.await.unwrap();
            (db.await, offers)
        };
        assert!(feed.failures.is_empty());
        assert!(feed.items[0].is_dlc);
        assert!(matches!(offers[&DLC], SteamStoreResult::Active(_)));
        let next = store_offers_in_batch(&store, "RU", &[DLC + 1, DLC], &catalog, &saved)
            .await
            .unwrap();
        assert_eq!(next[&DLC], offers[&DLC]);
        assert!(matches!(next[&(DLC + 1)], SteamStoreResult::Active(_)));
        assert!(store.batches.lock().unwrap().is_empty());
        // A partial overlap with the second DLC saves IDs, not an entire request.
        assert_eq!(saved.into_inner(), 2);
    }
}

#[tokio::test]
async fn steam_sharing_is_local_to_a_batch_and_country_and_skips_failed_responses() {
    let catalog = SteamCatalog::default();
    let saved = AtomicUsize::default();
    let mut store = Store::new([
        (vec![1], vec![]),
        (vec![1], vec![game(1), game(1)]),
        (vec![1], vec![game(1)]),
        (
            vec![1],
            vec![json!({"id":1, "item_type":0, "success":15,"visible":false})],
        ),
        (vec![1], vec![game(1)]),
    ]);
    store.timeout_on = Some(1);
    assert!(
        store_offers_in_batch(&store, "RU", &[1], &catalog, &saved)
            .await
            .is_err()
    );
    store.timeout_on = None;
    for (cc, expected) in [
        ("RU", SteamStoreResult::Unknown),
        ("RU", SteamStoreResult::Other),
        ("RO", SteamStoreResult::Unavailable),
    ] {
        store.country = Some(cc);
        let results = store_offers_in_batch(&store, cc, &[1], &catalog, &saved)
            .await
            .unwrap();
        assert_eq!(results[&1], expected);
    }
    let next = SteamCatalog::default();
    let changed = store_offers_in_batch(&store, "RO", &[1], &next, &saved)
        .await
        .unwrap();
    assert_eq!(changed[&1], SteamStoreResult::Other);
    assert_eq!(saved.into_inner(), 0);
    assert!(store.batches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn timeout_for_new_ids_preserves_an_already_verified_offer() {
    let mut store = Store::new([
        (vec![DLC], vec![dlc(DLC, PARENT, PACKAGE)]),
        (vec![PARENT], vec![game(PARENT)]),
        (vec![DLC + 1], vec![]),
    ]);
    store.timeout_on = Some(DLC + 1);
    let catalog = SteamCatalog::default();
    let saved = AtomicUsize::default();
    let first = store_offers_in_batch(&store, "RU", &[DLC], &catalog, &saved)
        .await
        .unwrap();
    let second = store_offers_in_batch(&store, "RU", &[DLC, DLC + 1], &catalog, &saved)
        .await
        .unwrap();
    assert_eq!(second[&DLC], first[&DLC]);
    assert_eq!(second[&(DLC + 1)], SteamStoreResult::Unknown);
    assert!(store.batches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn concurrent_overlapping_requests_share_ids_and_cancellation_releases_waiters() {
    struct Paused(Store);
    impl PageFetcher for Paused {
        async fn get_text(&self, url: &str) -> Result<String, PageFetchError> {
            tokio::task::yield_now().await;
            self.0.get_text(url).await
        }
    }
    let store = Paused(Store::new([
        (vec![1, 2], vec![game(1), game(2)]),
        (vec![3], vec![game(3)]),
    ]));
    let catalog = SteamCatalog::default();
    let saved = AtomicUsize::default();
    let lookup = |ids: &'static [u32]| store_offers_in_batch(&store, "RU", ids, &catalog, &saved);
    let mut cancelled = Box::pin(lookup(&[1, 2]));
    let mut first = Box::pin(lookup(&[2, 1]));
    assert!(futures_util::poll!(&mut cancelled).is_pending());
    assert!(futures_util::poll!(&mut first).is_pending());
    drop(cancelled);
    let (a, b, c) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(biased; first, lookup(&[2, 3]), lookup(&[1, 2]))
    })
    .await
    .unwrap();
    assert_eq!(a.unwrap(), c.unwrap());
    assert_eq!(b.unwrap().len(), 2);
    assert!(store.0.batches.lock().unwrap().is_empty());
    assert_eq!(saved.into_inner(), 1);
}

#[tokio::test]
async fn rejects_invalid_country_and_excessive_batches_before_network() {
    let fetcher = Store::default();
    for code in ["", "ru", "QQ", "RU&cc=RO"] {
        assert!(store_offers(&fetcher, code, &[DLC]).await.is_err());
        assert_eq!(
            check_steam_db_with_dlc(&fetcher, code).await.failures.len(),
            1
        );
    }
    assert!(store_offers(&fetcher, "RU", &[0]).await.is_err());
    assert!(
        store_offers(&fetcher, "RU", &(1..=11).collect::<Vec<_>>())
            .await
            .is_err()
    );
    assert!(store_offers(&fetcher, "RU", &[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn lookup_groups_identifiers_and_checks_parent_in_same_country() {
    let mut first = dlc(DLC, PARENT, PACKAGE);
    first["best_purchase_option"] = first["purchase_options"][0].clone();
    let mut second = dlc(DLC + 1, PARENT, PACKAGE + 1);
    second["purchase_options"][0]["final_price_in_cents"] = json!(0);
    let store = Store::new([
        (vec![DLC, DLC + 1], vec![second, first]),
        (vec![PARENT], vec![game(PARENT)]),
    ]);
    let result = store_offers(&store, "RU", &[DLC + 1, DLC, DLC])
        .await
        .unwrap();
    for (&id, entry) in &result {
        let SteamStoreResult::Active(offer) = entry else {
            panic!("{entry:?}")
        };
        assert_eq!(offer.app_id, id);
        assert_eq!(offer.package_id, PACKAGE + id - DLC);
        assert_eq!(offer.parent_id, PARENT);
        assert_eq!(
            offer.parent_title.as_deref(),
            Some("Train Simulator Classic")
        );
        assert_eq!(offer.dlc_title, "The Holiday Express");
    }
    assert_eq!(result.len(), 2);
}

#[tokio::test]
async fn regional_blocks_are_distinct_from_unknown_or_non_promotional_items() {
    let mut rows = vec![];
    for (id, key) in [
        (1, "unvailable_for_country_restriction"),
        (2, "unavailable_for_country_restriction"),
    ] {
        let mut row = dlc(id, PARENT, PACKAGE);
        row[key] = json!(true);
        rows.push(row);
    }
    let mut expired = dlc(3, PARENT, PACKAGE);
    expired["purchase_options"][0]["free_to_keep_ends"] = json!(1);
    let mut weekend = dlc(4, PARENT, PACKAGE);
    weekend["purchase_options"][0]["is_free_to_keep"] = json!(false);
    let mut paid = dlc(5, PARENT, PACKAGE);
    paid["purchase_options"][0]["final_price_in_cents"] = json!("99");
    let mut conflict = dlc(6, PARENT, PACKAGE);
    conflict["best_purchase_option"] = dlc(6, PARENT, PACKAGE + 1)["purchase_options"][0].clone();
    let mut wrong = dlc(7, PARENT, PACKAGE);
    wrong["appid"] = json!(55);
    rows.extend([
        expired,
        weekend,
        paid,
        conflict,
        wrong,
        dlc(8, 8, PACKAGE),
        game(9),
        game(9),
    ]);
    let ids = (1..=10).collect::<Vec<_>>();
    let store = Store::new([(ids.clone(), rows)]);
    let result = store_offers(&store, "RU", &ids).await.unwrap();
    for id in 1..=2 {
        assert_eq!(result[&id], SteamStoreResult::Unavailable);
    }
    for id in 3..=4 {
        assert_eq!(result[&id], SteamStoreResult::Other);
    }
    for id in 5..=10 {
        assert_eq!(result[&id], SteamStoreResult::Unknown);
    }
}

#[tokio::test]
async fn parent_timeout_preserves_other_dlc_and_explicit_restrictions() {
    let restricted = json!({"id":1, "item_type":0, "success":15, "visible":false});
    let mut store = Store::new([
        (
            vec![1, 2, DLC],
            vec![restricted, game(2), dlc(DLC, PARENT, PACKAGE)],
        ),
        (vec![PARENT], Vec::new()),
    ]);
    store.timeout_on = Some(PARENT);
    let result = store_offers(&store, "RU", &[1, 2, DLC]).await.unwrap();
    assert_eq!(result[&1], SteamStoreResult::Unavailable);
    assert_eq!(result[&2], SteamStoreResult::Other);
    assert_eq!(result[&DLC], SteamStoreResult::Unknown);
}

#[tokio::test]
async fn unavailable_parent_does_not_block_the_dlc_or_grant_the_game() {
    let store = Store::new([
        (vec![844890], vec![dlc(844890, 552990, 1919031)]),
        (
            vec![552990],
            vec![json!({"item_type":0,"id":552990,"success":15,"visible":false})],
        ),
    ]);
    let map = store_offers(&store, "RU", &[844890]).await.unwrap();
    let SteamStoreResult::Active(offer) = &map[&844890] else {
        panic!()
    };
    assert_eq!(offer.parent_title, None);
    let package = PicsPackage {
        id: offer.package_id,
        change_number: 41797838,
        appids: vec![844890],
        start: 1,
        expiry: offer.deadline,
        promotion: true,
    };
    assert_eq!(offer.verify(&package, offer.deadline - 1), Some(false));
}

#[test]
fn only_the_matching_active_package_can_grant_the_parent() {
    let offer = SteamOffer {
        app_id: DLC,
        package_id: PACKAGE,
        parent_id: PARENT,
        dlc_title: "The Holiday Express".into(),
        parent_title: Some("Train Simulator Classic".into()),
        deadline: DEADLINE,
    };
    let pics = PicsPackage {
        id: PACKAGE,
        change_number: 42355172,
        appids: vec![PARENT, DLC],
        start: 1797530400,
        expiry: DEADLINE,
        promotion: true,
    };
    assert_eq!(offer.verify(&pics, pics.start), Some(true));
    assert_eq!(offer.verify(&pics, pics.start - 1), None);
    assert_eq!(offer.verify(&pics, pics.expiry), None);
    for invalid in [
        PicsPackage {
            id: 1,
            ..pics.clone()
        },
        PicsPackage {
            promotion: false,
            ..pics.clone()
        },
        PicsPackage {
            start: 0,
            ..pics.clone()
        },
        PicsPackage {
            expiry: DEADLINE + 1,
            ..pics.clone()
        },
        PicsPackage {
            change_number: 0,
            ..pics.clone()
        },
        PicsPackage {
            appids: vec![PARENT],
            ..pics.clone()
        },
        PicsPackage {
            appids: vec![],
            ..pics.clone()
        },
    ] {
        assert_eq!(offer.verify(&invalid, pics.start), None);
    }
    let metrolink = SteamOffer {
        app_id: 4680240,
        package_id: 1946142,
        parent_id: 4678800,
        dlc_title: "Metrolink Holiday Train Pack".into(),
        parent_title: Some("Train Sim World 7".into()),
        deadline: DEADLINE,
    };
    let separate = PicsPackage {
        id: 1946142,
        appids: vec![4680240],
        ..pics
    };
    assert_eq!(metrolink.verify(&separate, separate.start), Some(false));
}
