use giveaway_scout_core::{
    GameStore, GiveawayKind, GiveawaySource,
    sources::{epic_games_store_feed_url, parse_epic_games_store},
};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use url::Url;

fn now() -> OffsetDateTime {
    OffsetDateTime::parse("2026-11-28T09:00:00Z", &Rfc3339).unwrap()
}

fn offer() -> Value {
    json!({
        "id": "f0a333114190492c84a9decd2bb43875",
        "namespace": "7e95faaa77054b80828dd7d64bbeb4ff",
        "title": "Bread and Fred",
        "offerType": "BASE_GAME",
        "promotions": {
            "promotionalOffers": [{
                "promotionalOffers": [{
                    "startDate": "2026-11-26T16:00:00.000Z",
                    "endDate": "2026-12-03T16:00:00.000Z",
                    "discountSetting": {"discountType": "PERCENTAGE", "discountPercentage": 0}
                }]
            }],
            "upcomingPromotionalOffers": []
        },
        "price": {"totalPrice": {"originalPrice": 1499, "discountPrice": 0}},
        "catalogNs": {"mappings": [{"pageSlug": "bread-and-fred-1db362", "pageType": "productHome"}]},
        "productSlug": null
    })
}

fn body(elements: Vec<Value>) -> String {
    json!({"data": {"Catalog": {"searchStore": {"elements": elements}}}}).to_string()
}

fn vaulted_offer() -> Value {
    json!({
        "id": "641526672f1141f68b0c0d2ae293e523",
        "namespace": "d5241c76f178492ea1540fce45616757",
        "title": "Skull and Bones Deluxe Edition",
        "offerType": "OTHERS",
        "categories": [{"path": "freegames/vaulted"}, {"path": "freegames"}],
        "promotions": {
            "promotionalOffers": [{
                "promotionalOffers": [{
                    "startDate": "2026-12-10T16:00:00Z",
                    "endDate": "2026-12-17T16:00:00Z",
                    "discountSetting": {"discountType": "PERCENTAGE", "discountPercentage": 0}
                }]
            }],
            "upcomingPromotionalOffers": []
        },
        "price": {"totalPrice": {"originalPrice": 0, "discountPrice": 0}},
        "catalogNs": {"mappings": []},
        "offerMappings": [],
        "productSlug": "skull-and-bones--deluxe-edition",
        "urlSlug": "holidaysale-mysterygame1-2026"
    })
}

#[test]
fn builds_anonymous_country_specific_request() {
    let url = Url::parse(&epic_games_store_feed_url("RU")).unwrap();
    assert_eq!(url.scheme(), "https");
    assert_eq!(
        url.host_str(),
        Some("store-site-backend-static.ak.epicgames.com")
    );
    assert_eq!(url.path(), "/freeGamesPromotions");
    let params = url
        .query_pairs()
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(params["country"], "RU");
    assert_eq!(params["allowCountries"], "RU");
    assert_eq!(params["locale"], "en-US");
}

#[test]
fn maps_the_real_offer_shape_and_deduplicates_the_same_promotion() {
    let fixture = offer();
    let items = parse_epic_games_store(&body(vec![fixture.clone(), fixture]), now()).unwrap();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.source, GiveawaySource::EpicGamesStore);
    assert_eq!(item.store, GameStore::EpicGames);
    assert_eq!(item.kind, GiveawayKind::Giveaway);
    assert_eq!(item.title, "Bread and Fred");
    assert_eq!(
        item.url,
        "https://store.epicgames.com/p/bread-and-fred-1db362"
    );
    assert_eq!(item.details.as_deref(), Some("2026-12-03T16:00:00Z"));
    let start = OffsetDateTime::parse("2026-11-26T16:00:00Z", &Rfc3339).unwrap();
    assert_eq!(
        item.source_id,
        format!(
            "7e95faaa77054b80828dd7d64bbeb4ff:f0a333114190492c84a9decd2bb43875:{}",
            start.unix_timestamp()
        )
    );
}

#[test]
fn matches_only_active_paid_base_games_that_can_be_claimed_for_zero() {
    let mut free_to_play = offer();
    free_to_play["price"]["totalPrice"]["originalPrice"] = json!(0);
    let mut paid = offer();
    paid["price"]["totalPrice"]["discountPrice"] = json!(99);
    let mut dlc = offer();
    dlc["offerType"] = json!("ADD_ON");
    let mut with_advertised_discount = offer();
    with_advertised_discount["promotions"]["promotionalOffers"][0]["promotionalOffers"][0]["discountSetting"]
        ["discountPercentage"] = json!(20);
    let fixture = offer();
    let group = &fixture["promotions"]["promotionalOffers"];
    let mut upcoming = offer();
    upcoming["promotions"]["upcomingPromotionalOffers"] = group.clone();
    upcoming["promotions"]["promotionalOffers"] = json!([]);
    let mut expired = offer();
    expired["promotions"]["promotionalOffers"][0]["promotionalOffers"][0]["endDate"] =
        json!("2026-11-28T09:00:00Z");
    let mut scheduled = offer();
    scheduled["promotions"]["promotionalOffers"][0]["promotionalOffers"][0]["startDate"] =
        json!("2026-11-29T16:00:00Z");
    let negative_rows = vec![
        free_to_play,
        paid,
        dlc,
        with_advertised_discount,
        upcoming,
        expired,
        scheduled,
    ];
    assert!(
        parse_epic_games_store(&body(negative_rows), now())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_revealed_holiday_edition_uses_its_direct_product_link_and_deadline() {
    let start = OffsetDateTime::parse("2026-12-10T16:00:00Z", &Rfc3339).unwrap();
    let mut edition = vaulted_offer();
    // A generic mapping must never send the edition giveaway to the base game.
    edition["catalogNs"]["mappings"] =
        json!([{"pageSlug": "skull-and-bones", "pageType": "productHome"}]);
    let response = body(vec![edition.clone(), edition]);
    let items = parse_epic_games_store(&response, start).unwrap();
    assert_eq!(items.len(), 1);
    let edition = &items[0];
    assert_eq!(edition.source, GiveawaySource::EpicGamesStore);
    assert_eq!(edition.store, GameStore::EpicGames);
    assert_eq!(edition.kind, GiveawayKind::Giveaway);
    assert_eq!(edition.title, "Skull and Bones Deluxe Edition");
    assert_eq!(
        edition.url,
        "https://store.epicgames.com/p/skull-and-bones--deluxe-edition"
    );
    assert_eq!(edition.details.as_deref(), Some("2026-12-17T16:00:00Z"));
    assert_eq!(
        edition.source_id,
        format!(
            "d5241c76f178492ea1540fce45616757:641526672f1141f68b0c0d2ae293e523:{}",
            start.unix_timestamp()
        )
    );
    for outside in [start - Duration::seconds(1), start + Duration::days(7)] {
        assert!(
            parse_epic_games_store(&response, outside)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn vaulted_placeholders_and_unrelated_zero_price_rows_do_not_create_giveaways() {
    let at = OffsetDateTime::parse("2026-12-11T09:00:00Z", &Rfc3339).unwrap();
    let mut mystery = vaulted_offer();
    mystery["title"] = json!("Mystery Game 2 - Holiday Sale 2026");
    mystery["promotions"]["upcomingPromotionalOffers"] = json!([{
        "promotionalOffers": [{
            "startDate": "2026-12-17T16:00:00Z",
            "endDate": "2026-12-18T16:00:00Z",
            "discountSetting": {"discountType": "PERCENTAGE", "discountPercentage": 0}
        }]
    }]);
    mystery["promotions"]["promotionalOffers"] = json!([]);
    mystery["productSlug"] = json!("[]");

    let mut without_product = vaulted_offer();
    without_product["productSlug"] = json!("[]");
    without_product["catalogNs"]["mappings"] =
        json!([{"pageSlug": "holiday-placeholder", "pageType": "productHome"}]);
    let mut without_category = vaulted_offer();
    without_category["categories"] = json!([{"path": "freegames/vaulted/other"}]);
    let mut addon = vaulted_offer();
    addon["offerType"] = json!("ADD_ON");
    let mut paid = vaulted_offer();
    paid["price"]["totalPrice"]["discountPrice"] = json!(1);
    let response = body(vec![
        mystery,
        without_product,
        without_category,
        addon,
        paid,
    ]);
    assert!(parse_epic_games_store(&response, at).unwrap().is_empty());
}

#[test]
fn recognizes_an_empty_catalog_without_accepting_error_pages_or_incomplete_offers() {
    assert!(
        parse_epic_games_store(&body(Vec::new()), now())
            .unwrap()
            .is_empty()
    );
    assert!(parse_epic_games_store("<html>Forbidden</html>", now()).is_err());
    assert!(parse_epic_games_store(r#"{"data":{"Catalog":{}}}"#, now()).is_err());
    let mut response: Value = serde_json::from_str(&body(Vec::new())).unwrap();
    response["errors"] = json!([{"message": "failed"}]);
    assert!(parse_epic_games_store(&response.to_string(), now()).is_err());

    let mut incomplete = offer();
    incomplete["catalogNs"]["mappings"][0]["pageSlug"] = json!("https://elsewhere.invalid/game");
    assert!(parse_epic_games_store(&body(vec![incomplete]), now()).is_err());
    let mut changed = offer();
    changed["title"] = json!("Another game with the same offer and date");
    assert!(parse_epic_games_store(&body(vec![offer(), changed]), now()).is_err());
}
