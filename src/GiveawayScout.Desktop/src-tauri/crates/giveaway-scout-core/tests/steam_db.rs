use giveaway_scout_core::{
    GameStore, GiveawayKind, GiveawaySource,
    sources::{
        SteamDbCandidate, parse_steam_db_feed, parse_steam_db_store_page,
        parse_steam_db_store_region,
    },
};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use url::Url;

const AUTHOR: &str = "did:plc:5rpt2nfpjlfmrncbbrgoucm5";
const PONY_ISLAND: &str =
    "https://store.steampowered.com/app/405640/?curator_clanid=4777282&utm_source=SteamDB";

fn date(value: &str) -> OffsetDateTime {
    OffsetDateTime::parse(value, &Rfc3339).unwrap()
}

fn now() -> OffsetDateTime {
    date("2026-10-10T18:00:00Z")
}

fn announcement() -> SteamDbCandidate {
    SteamDbCandidate {
        app_id: 405640,
        announced_at: date("2026-10-08T17:30:04Z"),
    }
}

fn post(at: &str, text: &str, uri: &str, author: &str) -> Value {
    json!({
        "post": {
            "author": {"did": author},
            "record": {
                "$type": "app.bsky.feed.post",
                "createdAt": at,
                "text": text,
                "facets": [{
                    "features": [{"$type": "app.bsky.richtext.facet#link", "uri": uri}]
                }]
            }
        }
    })
}

fn app() -> Value {
    json!({
        "item_type": 0,
        "id": 405640,
        "appid": 405640,
        "success": 1,
        "visible": true,
        "type": 0,
        "name": "Pony Island",
        "purchase_options": [{
            "packageid": 1857153,
            "final_price_in_cents": "0",
            "is_free_to_keep": true,
            "free_to_keep_ends": 1791824400
        }]
    })
}

fn verify(
    app: Value,
) -> Result<Option<giveaway_scout_core::GiveawayItem>, giveaway_scout_core::SourceParseError> {
    let body = json!({"response": {"store_items": [app]}}).to_string();
    parse_steam_db_store_page(&announcement(), &body, now())
}

#[test]
fn accepts_only_relevant_recent_publications_from_the_official_author() {
    let text = "🆓 Pony Island is free to keep on Steam";
    let matching = post("2026-10-08T17:30:04.000Z", text, PONY_ISLAND, AUTHOR);
    let mut repost = post(
        "2026-10-09T17:30:04Z",
        text,
        "https://store.steampowered.com/app/100/",
        AUTHOR,
    );
    repost["reason"] = json!({"$type":"app.bsky.feed.defs#reasonRepost"});
    let posts = [
        matching.clone(),
        post("2026-10-08T17:15:04Z", text, PONY_ISLAND, AUTHOR),
        post("2026-08-08T17:30:04Z", text, PONY_ISLAND, AUTHOR),
        post("2026-10-11T17:30:04Z", text, PONY_ISLAND, AUTHOR),
        post(
            "2026-10-08T17:30:04Z",
            text,
            PONY_ISLAND,
            "did:plc:somebodyelse",
        ),
        post(
            "2026-10-08T17:30:04Z",
            "🗓 Pony Island is free to play this weekend",
            PONY_ISLAND,
            AUTHOR,
        ),
        post(
            "2026-10-08T17:30:04Z",
            text,
            "https://store.steampowered.com.invalid/app/405640/",
            AUTHOR,
        ),
        post(
            "2026-10-08T17:30:04Z",
            text,
            "https://store.steampowered.com/sub/1857153/",
            AUTHOR,
        ),
        repost,
    ];
    let candidates = parse_steam_db_feed(&json!({"feed": posts}).to_string(), now()).unwrap();
    assert_eq!(candidates, [announcement()]);
    assert!(
        parse_steam_db_feed(r#"{"feed":[]}"#, now())
            .unwrap()
            .is_empty()
    );
    assert!(parse_steam_db_feed(r#"{"error":"RateLimitExceeded"}"#, now()).is_err());
    assert!(parse_steam_db_feed("<html>Access denied</html>", now()).is_err());
}

#[test]
fn uses_the_country_served_by_steam_and_builds_a_public_catalog_lookup() {
    let config =
        r#"<div id="application_config" data-config="{&quot;COUNTRY&quot;:&quot;IS&quot;}"></div>"#;
    assert_eq!(parse_steam_db_store_region(config).unwrap(), "IS");
    assert!(parse_steam_db_store_region("<h1>Access Denied</h1>").is_err());
    assert!(parse_steam_db_store_region(&config.replace("IS", "RU&x=A")).is_err());

    let url = Url::parse(&announcement().verification_url("IS")).unwrap();
    assert_eq!(url.host_str(), Some("api.steampowered.com"));
    assert_eq!(url.path(), "/IStoreBrowseService/GetItems/v1/");
    let params = url
        .query_pairs()
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(params.len(), 1);
    let request: Value = serde_json::from_str(&params["input_json"]).unwrap();
    assert_eq!(request["ids"][0]["appid"], 405640);
    assert_eq!(request["context"]["country_code"], "IS");
}

#[test]
fn requires_explicit_free_to_keep_flag_zero_price_package_and_future_deadline() {
    let mut response = app();
    response["best_purchase_option"] = response["purchase_options"][0].clone();
    let item = verify(response).unwrap().unwrap();
    assert_eq!(item.source, GiveawaySource::SteamDb);
    assert_eq!(item.store, GameStore::Steam);
    assert_eq!(item.kind, GiveawayKind::Giveaway);
    assert_eq!(item.source_id, "405640:1857153");
    assert_eq!(item.title, "Pony Island");
    assert_eq!(item.url, "https://store.steampowered.com/app/405640/");
    assert_eq!(item.details.as_deref(), Some("2026-10-12T17:00:00Z"));

    let mut changed = app();
    changed["purchase_options"][0]["free_to_keep_ends"] = json!(1791824400 + 60);
    assert_eq!(verify(changed).unwrap().unwrap().source_id, item.source_id);
}

#[test]
fn ignores_expired_free_weekends_permanently_free_dlc_and_unavailable_offers() {
    let mut expired = app();
    expired["purchase_options"][0]["free_to_keep_ends"] = json!(now().unix_timestamp());
    let mut weekend = app();
    weekend["purchase_options"][0]["is_free_to_keep"] = json!(false);
    weekend["free_weekend"] = json!({"end_time": 1791824400});
    let mut free_to_play = app();
    free_to_play["purchase_options"] = json!([{"packageid": 200, "final_price_in_cents": "0"}]);
    free_to_play["is_free"] = json!(true);
    let mut dlc = app();
    dlc["type"] = json!(4);
    let mut unavailable = app();
    unavailable["unvailable_for_country_restriction"] = json!(true);
    unavailable["visible"] = json!(false);
    unavailable["success"] = json!(15);
    for rejected in [expired, weekend, free_to_play, dlc, unavailable] {
        assert!(verify(rejected).unwrap().is_none());
    }
}

#[test]
fn rejects_malformed_or_contradictory_store_proof() {
    let mut wrong_id = app();
    wrong_id["appid"] = json!(1);
    let mut missing_time = app();
    missing_time["purchase_options"][0]["free_to_keep_ends"] = Value::Null;
    let mut wrong_price = app();
    wrong_price["purchase_options"][0]["final_price_in_cents"] = json!("5");
    let mut conflict = app();
    let mut other_package = conflict["purchase_options"][0].clone();
    other_package["packageid"] = json!(4);
    conflict["best_purchase_option"] = other_package;
    for rejected in [wrong_id, missing_time, wrong_price, conflict] {
        assert!(verify(rejected).is_err());
    }
}
