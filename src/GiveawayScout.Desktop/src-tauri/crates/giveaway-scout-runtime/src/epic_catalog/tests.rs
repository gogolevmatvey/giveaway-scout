use super::*;

const BUNNY: &str = "https://store.epicgames.com/p/bunnyhop-a179fb";
const COURIER: &str = "https://store.epicgames.com/p/courier-of-the-dead-a4dcd9";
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
            "totalPrice":{"originalPrice":2199,"discountPrice":0,"currencyCode":"RON"},
            "lineOffers":[{"appliedRules":[{"startDate":START,"endDate":END}]}]
        },
        "promotions":{"promotionalOffers":[{"promotionalOffers":[{
            "startDate": START, "endDate": END,
            "discountSetting":{"discountType":"PERCENTAGE","discountPercentage":0}
        }]}]}
    })
}

fn mapping(offer: Value) -> Value {
    json!({
        "pageSlug":offer["offerMappings"][0]["pageSlug"],
        "pageType":"productHome",
        "mappings":{"offerId":offer["id"],"offer":offer},
    })
}

fn snapshot(country: &str, offers: Vec<Value>) -> String {
    let mappings = offers.into_iter().map(mapping).collect::<Vec<_>>();
    json!({"status":"loaded","country":country,"mappings":mappings}).to_string()
}

fn parse(
    raw: &str,
    country: &str,
    now: OffsetDateTime,
) -> Result<Vec<GiveawayItem>, SourceFailure> {
    parse_products(raw, &[BUNNY.into(), COURIER.into()], Some(country), now).map(|p| p.items)
}

#[test]
fn product_uses_weekly_identity_and_the_active_regional_price_rule() {
    let raw = snapshot("RO", vec![bunnyhop()]);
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
    let offers = vec![bunnyhop(), courier.clone()];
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
        parse(&snapshot("RO", vec![uncertain, courier]), "RO", now)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn only_definitive_answers_reject_canonical_urls() {
    let mut paid = bunnyhop();
    paid["price"]["totalPrice"]["discountPrice"] = json!(10);
    let mut permanent = bunnyhop();
    permanent["price"]["totalPrice"]["originalPrice"] = json!(0);
    permanent["price"]["lineOffers"] = json!([]);
    permanent["promotions"] = Value::Null;
    for (offer, now) in [
        (paid, instant(START)),
        (permanent, instant(START)),
        (bunnyhop(), instant(END)),
    ] {
        let result = parse_products(
            &snapshot("RO", vec![offer]),
            &["https://store.epicgames.com/en-US/p/BunnyHop-a179fb?ref=source".into()],
            Some("RO"),
            now,
        )
        .unwrap();
        assert!(result.items.is_empty());
        assert!(result.failure.is_none());
        assert_eq!(
            result.rejected,
            std::collections::HashSet::from([BUNNY.into()])
        );
    }
}

#[test]
fn ambiguous_data_cannot_reject_or_confirm_a_campaign() {
    let mut addon = bunnyhop();
    addon["offerType"] = json!("DLC");
    let mut free = bunnyhop();
    free["price"]["totalPrice"]["originalPrice"] = json!(0);
    let mut missing = bunnyhop();
    missing["price"] = Value::Null;
    let mut conflicting = bunnyhop();
    conflicting["countriesWhitelist"] = json!(["RU", "RO"]);
    let mut no_campaign = bunnyhop();
    no_campaign["promotions"] = Value::Null;
    let mut malformed_price = bunnyhop();
    malformed_price["price"]["totalPrice"]["discountPrice"] = json!(7000);
    let mut partial = bunnyhop();
    partial["promotions"]["promotionalOffers"][0]["promotionalOffers"][0]["discountSetting"]["discountPercentage"] =
        json!(10);
    let mut wrong_rule = bunnyhop();
    wrong_rule["price"]["lineOffers"][0]["appliedRules"][0]["startDate"] =
        json!("2026-12-13T20:05:00Z");
    for offer in [
        addon,
        free,
        missing,
        conflicting,
        no_campaign,
        malformed_price,
        partial,
        wrong_rule,
    ] {
        assert!(parse(&snapshot("RO", vec![offer]), "RO", instant(START)).is_err());
    }
}

#[test]
fn verifies_only_a_single_exact_campaign_with_known_currency() {
    let mut offer = bunnyhop();
    let mut second = offer["promotions"]["promotionalOffers"][0]["promotionalOffers"][0].clone();
    second["endDate"] = json!("2026-12-29T22:00:00Z");
    offer["promotions"]["promotionalOffers"][0]["promotionalOffers"] = json!([second]);
    assert!(parse(&snapshot("RO", vec![offer.clone()]), "RO", instant(START)).is_err());

    let first = &bunnyhop()["promotions"]["promotionalOffers"][0]["promotionalOffers"][0];
    offer["promotions"]["promotionalOffers"][0]["promotionalOffers"] = json!([first, second]);
    offer["price"]["lineOffers"][0]["appliedRules"] = json!([first, second]);
    assert!(parse(&snapshot("RO", vec![offer]), "RO", instant(START)).is_err());

    for currency in [Value::Null, json!(""), json!("xx!")] {
        let mut offer = bunnyhop();
        offer["price"]["totalPrice"]["currencyCode"] = currency;
        assert!(parse(&snapshot("RO", vec![offer]), "RO", instant(START)).is_err());
    }
}

#[test]
fn a_regional_ban_does_not_require_a_price() {
    let mut denied = bunnyhop();
    denied["price"] = Value::Null;
    let raw = snapshot("RU", vec![denied]);
    let result = parse_products(&raw, &[BUNNY.into()], Some("RU"), instant(START)).unwrap();
    assert!(result.items.is_empty());
    assert!(result.restrictions[BUNNY].blocks("RU"));
    assert!(result.rejected.contains(BUNNY));
    assert!(result.failure.is_none());
}

#[test]
fn a_missing_mapping_does_not_reject_the_missing_game_or_discard_a_peer() {
    let urls = [BUNNY.into(), COURIER.into()];
    for country in ["RO", "RU"] {
        let raw = snapshot(country, vec![bunnyhop()]);
        let result = parse_products(&raw, &urls, Some(country), instant(START)).unwrap();
        assert_eq!(result.items.len(), usize::from(country == "RO"));
        assert_eq!(result.rejected.contains(BUNNY), country == "RU");
        assert!(!result.rejected.contains(COURIER));
        assert_eq!(
            result.failure.unwrap().reason,
            SourceFailureReason::EpicCatalogRegionUnverified
        );
    }
}

#[test]
fn failed_later_batches_keep_verified_earlier_results_and_the_failure() {
    let mut urls = vec![BUNNY.to_owned()];
    urls.extend((1..=8).map(|i| format!("https://store.epicgames.com/p/other-{i}")));
    for (error, expected) in [
        (json!({"status":"timeout"}), SourceFailureReason::Timeout),
        (
            json!({"status":"invalid"}),
            SourceFailureReason::InvalidFeed,
        ),
        (
            json!({"status":"failed"}),
            SourceFailureReason::EpicCatalogUnavailable,
        ),
        (
            json!({"status":"challenge", "httpStatus":403}),
            SourceFailureReason::CloudflareChallenge { status: 403 },
        ),
    ] {
        let mut raw = error;
        raw["previous"] = json!({"country":"RO", "mappings":[mapping(bunnyhop())]});
        let parse = |value: &Value, country: &str| {
            parse_products(&value.to_string(), &urls, Some(country), instant(START))
        };
        let result = parse(&raw, "RO").unwrap();
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.failure.unwrap().reason, expected);
        assert!(result.rejected.is_empty());
        assert!(parse(&raw, "RU").is_err());
        raw["previous"]["country"] = json!("RU");
        let denied = parse(&raw, "RU").unwrap();
        assert_eq!(
            denied.rejected,
            std::collections::HashSet::from([BUNNY.into()])
        );
        assert_eq!(denied.failure.unwrap().reason, expected);
    }
}

#[test]
fn graphql_refusals_are_not_negative_answers() {
    let now = instant(START);
    for status in [403, 429] {
        let raw = json!({"status":"failed","httpStatus":status});
        let failure = parse(&raw.to_string(), "RU", now).unwrap_err();
        assert_eq!(failure.reason, SourceFailureReason::Http { status });
        assert_eq!(
            failure.message,
            format!("Epic product check GraphQL request returned HTTP {status}")
        );
    }
}

#[test]
fn graphql_progress_keeps_only_safe_correlated_values() {
    let pending = r#"{"pending":"regional-catalogue","graphql":{"request":2,"stage":"body","ms":1210,"http":200,"challenge":false}}"#;
    let sample: GraphqlDiagnostic = graphql_diagnostic(pending).unwrap();
    assert!(!sample.is_failure());
    assert_eq!(
        sample.to_string(),
        "graphql_result=pending graphql_stage=body graphql_request=2 graphql_ms=1210 graphql_http=200 graphql_cf=no-challenge"
    );
    let failure = pending.replace(r#""pending":"regional-catalogue""#, r#""status":"timeout""#);
    let diagnosis = graphql_diagnostic(&failure).unwrap();
    assert!(diagnosis.is_failure());
    assert!(diagnosis.to_string().contains("graphql_stage=body"));
    assert_eq!(
        parse(&failure, "RU", instant(START)).unwrap_err().reason,
        SourceFailureReason::Timeout
    );
    let loaded = graphql_diagnostic(&snapshot("RU", vec![bunnyhop()])).unwrap();
    assert_eq!(loaded.to_string(), "graphql_result=loaded");
    assert!(!loaded.is_failure());
    assert!(graphql_diagnostic(r#"{"pending":"grid"}"#).is_none());
    for malformed in [
        pending.replace("body", "https://example.com/secret"),
        pending.replace("regional-catalogue", "token"),
        pending.replace(":200", ":777"),
        pending.replace(":2,", ":9,"),
        pending.replace("false", r#"false,"body":"secret""#),
    ] {
        assert!(graphql_diagnostic(&malformed).is_none());
    }
}

#[test]
fn graphql_failures_before_headers_have_no_http_or_challenge_evidence() {
    let raw = r#"{"status":"connection","graphql":{"request":1,"stage":"fetch","ms":130}}"#;
    let diagnosis = graphql_diagnostic(raw).unwrap();
    assert!(diagnosis.is_failure());
    assert!(
        diagnosis
            .to_string()
            .contains("graphql_http=unknown graphql_cf=unknown")
    );
    assert_eq!(
        parse(raw, "RU", instant(START)).unwrap_err().reason,
        SourceFailureReason::Connection
    );
    let blocked = r#"{"status":"challenge","httpStatus":429,"graphql":{"request":2,"stage":"headers","ms":314,"http":429,"challenge":true}}"#;
    assert_eq!(
        parse(blocked, "RU", instant(START)).unwrap_err().reason,
        SourceFailureReason::CloudflareChallenge { status: 429 }
    );
    assert!(
        graphql_diagnostic(blocked)
            .unwrap()
            .to_string()
            .contains("graphql_cf=challenge")
    );
}

#[test]
fn graphql_challenge_and_transport_failure_reasons_reach_diagnostics() {
    use SourceFailureReason::*;
    for (raw, expected) in [
        (
            r#"{"status":"challenge","httpStatus":403}"#,
            CloudflareChallenge { status: 403 },
        ),
        (
            r#"{"status":"challenge","httpStatus":200}"#,
            EpicCatalogUnavailable,
        ),
        (r#"{"status":"timeout"}"#, Timeout),
        (r#"{"status":"connection"}"#, Connection),
        (r#"{"status":"invalid"}"#, InvalidFeed),
    ] {
        let failure = parse(raw, "RU", instant(START)).unwrap_err();
        assert_eq!(failure.reason, expected);
        assert_eq!(
            failure.message.contains("Cloudflare"),
            matches!(expected, CloudflareChallenge { .. })
        );
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn page_refusals_are_distinct_from_invalid_results() {
    use crate::isolated_webview::ReadError;

    for status in [403, 404, 429, 500] {
        let failure = page_failure(ReadError::Http {
            status,
            challenge: false,
        });
        assert_eq!(failure.reason, SourceFailureReason::Http { status });
        assert_eq!(
            failure.message,
            format!("Epic product check page returned HTTP {status}")
        );
    }
    assert_eq!(
        page_failure(ReadError::InvalidResult).reason,
        SourceFailureReason::InvalidFeed
    );
    assert_eq!(
        page_failure(ReadError::Connection).reason,
        SourceFailureReason::Connection
    );
    {
        assert_eq!(
            page_failure(ReadError::Deadline).reason,
            SourceFailureReason::Timeout
        );
        let blocked = page_failure(ReadError::Http {
            status: 403,
            challenge: true,
        });
        assert_eq!(
            blocked.reason,
            SourceFailureReason::CloudflareChallenge { status: 403 }
        );
        assert!(blocked.message.contains("Cloudflare"));
        assert!(blocked.message.contains("403"));
    }
}

#[test]
fn invalid_responses_do_not_confirm_a_product() {
    let now = instant(START);
    assert_eq!(
        parse(&snapshot("RO", vec![]), "RO", now)
            .unwrap_err()
            .reason,
        SourceFailureReason::EpicCatalogRegionUnverified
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
    assert!(is_store_page(HOME, HOME));
    assert!(is_store_page("https://store.epicgames.com/", HOME));
    assert!(!is_store_page(
        "https://store.epicgames.com/ru/browse?x",
        HOME
    ));
    assert!(!is_store_page(HOME, "https://store.epicgames.com/browse"));
    for url in [
        "https://store.epicgames.com/auth/login?not-recorded",
        "https://www.epicgames.com/id/api/login",
        "https://store.epicgames.com/auth/callback",
    ] {
        assert!(is_session_redirect(url));
        assert!(!is_store_page(url, HOME));
    }
    for url in [
        "https://store.epicgames.com.evil.example/en-US/",
        "https://www.epicgames.com/id/api/login/next",
        "https://user@store.epicgames.com/en-US/",
        "http://store.epicgames.com/en-US/",
        "https://store.epicgames.com:8443/en-US/",
        "https://store.epicgames.com/auth/browse",
    ] {
        assert!(!is_store_page(url, HOME));
        assert!(!is_session_redirect(url));
    }
}

#[test]
fn third_party_links_resolve_only_the_requested_exact_mapping() {
    let mut payload = json!({"status":"loaded","mappings":[mapping(bunnyhop())]});
    let parse =
        |value: &Value| parse_products(&value.to_string(), &[BUNNY.into()], None, instant(START));
    let regions = parse(&payload).unwrap();
    assert!(regions.items.is_empty());
    assert!(regions.rejected.is_empty());
    assert!(regions.restrictions[BUNNY].blocks("RU"));
    assert!(!regions.restrictions[BUNNY].blocks("RO"));
    payload["mappings"][0]["mappings"]["offerId"] = json!("unrelated");
    assert!(parse(&payload).is_err());
}

#[test]
fn ambiguous_unknown_or_unrelated_mappings_do_not_confirm_a_game() {
    let now = instant(START);
    let valid = mapping(bunnyhop());
    let mut wrong_target = valid.clone();
    wrong_target["pageSlug"] = json!("other");
    let mut wrong_id = valid.clone();
    wrong_id["mappings"]["offerId"] = json!("other");
    let mut wrong_reverse = valid.clone();
    wrong_reverse["mappings"]["offer"]["offerMappings"][0]["pageSlug"] = json!("other");
    let mut missing_title = valid.clone();
    missing_title["mappings"]["offer"]["title"] = json!(" ");
    let mut wrong_shape = valid.clone();
    wrong_shape["mappings"] = json!([valid["mappings"], valid["mappings"]]);
    let mut wrong_type = valid.clone();
    wrong_type["pageType"] = json!("bundle");
    for record in [
        wrong_id,
        wrong_target,
        wrong_reverse,
        missing_title,
        wrong_shape,
        wrong_type,
    ] {
        let raw = json!({"status":"loaded","country":"RO","mappings":[record]}).to_string();
        assert!(parse(&raw, "RO", now).is_err());
    }
    assert!(parse(&snapshot("RO", vec![bunnyhop(), bunnyhop()]), "RO", now).is_err());
}

#[test]
fn products_are_bounded_and_only_verified_slugs_are_requested_once() {
    let urls = [
        "https://store.epicgames.com/ru/p/BUNNYHOP-a179fb?ref=x".into(),
        BUNNY.into(),
        "https://example.com/p/game".into(),
        COURIER.into(),
    ];
    assert_eq!(
        requested_slugs(&urls).unwrap(),
        ["bunnyhop-a179fb", "courier-of-the-dead-a4dcd9"]
    );
    assert!(requested_slugs(&vec![BUNNY.to_owned(); MAX_PRODUCTS + 1]).is_err());
    assert!(requested_slugs(&["https://store.epicgames.com/browse".into()]).is_err());
    let raw = snapshot("RO", vec![bunnyhop()]);
    let result = parse_products(&raw, &urls, Some("RO"), instant(START)).unwrap();
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.restrictions.len(), 2);
}

#[test]
fn regional_and_price_requests_only_check_known_products() {
    let lookup = script(REGIONS, json!({"slugs":["bunnyhop-a179fb"]}));
    assert!(!lookup.contains("price("));
    assert!(!lookup.contains("promotions"));
    assert!(lookup.contains(r#""slugs":["bunnyhop-a179fb"]"#));
    assert!(lookup.contains("StorePageMapping"));
    let scan = script(
        PRODUCTS,
        json!({"country":"RU","slugs":["bunnyhop-a179fb"]}),
    );
    assert!(!scan.contains("searchStore"));
    assert!(scan.contains("price(country: $country)"));
    assert!(!scan.contains("__INPUT__"));
    assert!(!scan.contains("__QUERY__"));
}
