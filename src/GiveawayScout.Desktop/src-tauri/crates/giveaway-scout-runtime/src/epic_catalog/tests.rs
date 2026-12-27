use super::*;

const START: &str = "2026-12-14T20:05:00Z";
const END: &str = "2026-12-31T22:00:00Z";

fn instant(value: &str) -> OffsetDateTime {
    OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).unwrap()
}

fn bunnyhop() -> Value {
    json!({
        "title":"Bunnyhop",
        "offerType":"BASE_GAME",
        "namespace":"sandbox",
        "id":"offer",
        "countriesBlacklist":["BR","DE","RU","AU","KR"],
        "countriesWhitelist":null,
        "offerMappings":[{"pageSlug":"bunnyhop-a179fb","pageType":"productHome"}],
        "price":{
            "totalPrice":{"originalPrice":2199,"discountPrice":0},
            "lineOffers":[{"appliedRules":[{"startDate":START,"endDate":END}]}]
        },
        "promotions":{"promotionalOffers":[{"promotionalOffers":[{
            "startDate": START, "endDate": END,
            "discountSetting":{"discountType":"PERCENTAGE","discountPercentage":0}
        }]}]}
    })
}

fn snapshot(country: &str, offers: Vec<Value>) -> String {
    json!({"status":"loaded","country":country,"offers":offers}).to_string()
}

#[test]
fn discovery_uses_weekly_identity_and_the_active_regional_price_rule() {
    let offer = bunnyhop();
    let raw = snapshot("RO", vec![offer.clone(), offer]);
    let now = instant(START);
    let items = parse(&raw, "RO", now).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].source_id,
        format!("sandbox:offer:{}", now.unix_timestamp())
    );
    assert_eq!(
        items[0].url,
        "https://store.epicgames.com/p/bunnyhop-a179fb"
    );
    assert_eq!(items[0].title, "Bunnyhop");
    assert!(!items[0].is_dlc);
    assert_eq!(items[0].details.as_deref(), Some(END));
    assert!(parse(&raw, "RO", instant(END)).unwrap().is_empty());
    assert!(
        parse(&raw, "RO", now - time::Duration::seconds(1))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn country_must_match_even_if_the_vpn_storefront_advertises_the_games() {
    let mut courier = bunnyhop();
    courier["title"] = json!("Courier of the Dead");
    courier["id"] = json!("courier");
    courier["offerMappings"][0]["pageSlug"] = json!("courier-of-the-dead-a4dcd9");
    courier["countriesBlacklist"] = json!(["DE", "RU", "TW", "KR", "ID", "SA"]);
    let offers = vec![bunnyhop(), courier];
    let now = instant(START);
    let vpn = snapshot("RO", offers.clone());
    assert_eq!(parse(&vpn, "RO", now).unwrap().len(), 2);
    assert_eq!(
        parse(&vpn, "RU", now).unwrap_err().reason,
        SourceFailureReason::EpicCatalogRegionUnverified
    );
    assert!(
        parse(&snapshot("RU", offers), "RU", now)
            .unwrap()
            .is_empty()
    );

    let mut uncertain = bunnyhop();
    uncertain
        .as_object_mut()
        .unwrap()
        .remove("countriesWhitelist");
    assert_eq!(
        parse(&snapshot("RO", vec![uncertain.clone()]), "RO", now)
            .unwrap_err()
            .reason,
        SourceFailureReason::EpicCatalogRegionUnverified
    );
    assert_eq!(
        parse(&snapshot("RO", vec![uncertain, bunnyhop()]), "RO", now)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn ignores_addons_free_to_play_partial_discounts_and_unrelated_campaigns() {
    let mut addon = bunnyhop();
    addon["offerType"] = json!("DLC");
    let mut free = bunnyhop();
    free["price"]["totalPrice"]["originalPrice"] = json!(0);
    let mut paid = bunnyhop();
    paid["price"]["totalPrice"]["discountPrice"] = json!(10);
    let mut partial = bunnyhop();
    partial["promotions"]["promotionalOffers"][0]["promotionalOffers"][0]["discountSetting"]["discountPercentage"] =
        json!(10);
    let mut wrong_rule = bunnyhop();
    wrong_rule["price"]["lineOffers"][0]["appliedRules"][0]["startDate"] =
        json!("2026-12-13T20:05:00Z");
    let raw = snapshot("RO", vec![addon, free, paid, partial, wrong_rule]);
    assert!(parse(&raw, "RO", instant(START)).unwrap().is_empty());
}

#[test]
fn graphql_refusals_are_not_empty_catalogues() {
    let now = instant(START);
    for status in [403, 429] {
        let raw = json!({"status":"failed","httpStatus":status});
        let failure = parse(&raw.to_string(), "RU", now).unwrap_err();
        assert_eq!(failure.reason, SourceFailureReason::Http { status });
        assert_eq!(
            failure.message,
            format!("Epic discount catalogue GraphQL request returned HTTP {status}")
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn wpe_page_refusals_are_distinct_from_invalid_results() {
    use crate::isolated_webview::ReadError;

    for status in [403, 429] {
        let failure = page_failure(ReadError::Http(status));
        assert_eq!(failure.reason, SourceFailureReason::Http { status });
        assert_eq!(
            failure.message,
            format!("Epic discount catalogue page returned HTTP {status}")
        );
    }
    assert_eq!(page_failure(ReadError::InvalidResult), unavailable());
}

#[test]
fn only_a_complete_catalogue_can_return_no_promotions() {
    let now = instant(START);
    assert!(
        parse(&snapshot("RO", vec![]), "RO", now)
            .unwrap()
            .is_empty()
    );
    let mut malformed = bunnyhop();
    malformed["promotions"] = json!("unexpected");
    for raw in [
        r#"{"status":"failed"}"#,
        r#"{"status":"failed","httpStatus":"403"}"#,
        r#"{"status":"failed","httpStatus":200}"#,
        r#"{"status":"failed","httpStatus":503}"#,
        r#"{"status":"failed","httpStatus":403,"offers":[]}"#,
        r#"{"status":"loaded","httpStatus":429,"country":"RO","offers":[]}"#,
        "null",
        "<html>403</html>",
        "{}",
        &snapshot("RO", vec![malformed]),
    ] {
        assert_eq!(
            parse(raw, "RO", now).unwrap_err().reason,
            SourceFailureReason::EpicCatalogUnavailable
        );
    }
}

#[test]
fn redirects_are_never_documents_for_script_execution() {
    assert!(is_store_page(CATALOG, CATALOG));
    assert!(is_store_page(
        "https://store.epicgames.com/ru/browse?x",
        CATALOG
    ));
    assert!(is_store_page("https://store.epicgames.com/", HOME));
    assert!(!is_store_page(CATALOG, HOME));
    for url in [
        "https://store.epicgames.com/auth/login?not-recorded",
        "https://www.epicgames.com/id/api/login",
        "https://store.epicgames.com/auth/callback",
    ] {
        assert!(is_session_redirect(url));
        assert!(!is_store_page(url, CATALOG));
        assert!(!is_store_page(url, HOME));
    }
    for url in [
        "https://store.epicgames.com.evil.example/browse",
        "https://www.epicgames.com/id/api/login/next",
        "https://user@store.epicgames.com/browse",
        "http://store.epicgames.com/browse",
        "https://store.epicgames.com:8443/browse",
        "https://store.epicgames.com/auth/browse",
    ] {
        assert!(!is_store_page(url, CATALOG));
        assert!(!is_session_redirect(url));
    }
}

#[test]
fn third_party_links_resolve_only_the_requested_exact_mapping() {
    let url = "https://store.epicgames.com/p/bunnyhop-a179fb".to_owned();
    let mut payload = json!({"status":"loaded","mappings":[{
        "pageSlug":"bunnyhop-a179fb","pageType":"productHome",
        "mappings":{"offerId":"offer","offer":bunnyhop()}
    }]});
    let parse =
        |value: &Value| parse_mappings(&value.to_string(), std::slice::from_ref(&url)).unwrap();
    assert!(parse(&payload)[&url].blocks("RU"));
    assert!(!parse(&payload)[&url].blocks("RO"));
    payload["mappings"][0]["mappings"]["offerId"] = json!("unrelated");
    assert!(parse(&payload).is_empty());
}

#[test]
fn product_metadata_requests_do_not_discover_giveaways() {
    let lookup = script(REGIONS, json!({"slugs":["bunnyhop-a179fb"]}));
    // The common JS reader also contains the discovery branch. Only the
    // parameters and the selected GraphQL document differ between requests.
    assert!(!REGIONS.contains("searchStore"));
    assert!(!lookup.contains("query DiscountedGames"));
    assert!(lookup.contains(r#""slugs":["bunnyhop-a179fb"]"#));
    assert!(lookup.contains("StorePageMapping"));
    let scan = script(DISCOUNTS, json!({"country":"RU"}));
    assert!(scan.contains("country: $country"));
    assert!(scan.contains("allowCountries: $country"));
    assert!(scan.contains("price(country: $country)"));
    assert!(!scan.contains("__INPUT__"));
    assert!(!scan.contains("__QUERY__"));
}
