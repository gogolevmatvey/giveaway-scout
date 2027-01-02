use std::collections::HashMap;

use giveaway_scout_core::{
    Database, FREE_STEAM_KEYS_FEED_URL, GAMES_FOR_FARM_FEED_URL, GIVEE_CLUB_FEED_URL,
    GiveawaySource, HttpPageFetcher, PageFetchError, PageFetcher, SourceFailureReason,
    ZEROS_FEED_URL, apply_source_check, check_source, check_sources,
};

struct FixtureFetcher {
    responses: HashMap<&'static str, Result<&'static str, &'static str>>,
}

impl PageFetcher for FixtureFetcher {
    async fn get_text(&self, url: &str) -> Result<String, PageFetchError> {
        if matches!(
            url,
            "https://give.gamesforfarm.com/game?n=42" | "https://give.gamesforfarm.com/game?n=43"
        ) {
            return Ok(r#"<div class="game__content__vertical-buttons"><a class="vertical-button" href="https://store.steampowered.com/app/42/">Steam</a></div>"#.into());
        }
        match self.responses.get(url).expect("fixture URL should exist") {
            Ok(html) => Ok((*html).to_owned()),
            Err(message) => Err(PageFetchError::Message((*message).to_owned())),
        }
    }
}

#[tokio::test]
async fn plain_http_cannot_mark_fanatical_as_successfully_checked() {
    let fetcher = FixtureFetcher {
        responses: HashMap::new(),
    };
    let source = GiveawaySource::Fanatical;
    let result = check_source(&fetcher, source).await;
    assert_eq!(result.checked_sources, [source]);
    assert!(result.items.is_empty());
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].source, source);
    assert_eq!(
        result.failures[0].message,
        "Fanatical checks require the isolated browser reader"
    );
    let mut db = Database::open_in_memory().unwrap();
    assert!(
        apply_source_check(&mut db, result)
            .unwrap()
            .baseline_deferred
    );
    assert!(!db.source_tracking_initialized(source).unwrap());
}

#[tokio::test]
async fn checks_enabled_sources_and_combines_items() {
    let fetcher = FixtureFetcher {
        responses: HashMap::from([
            (
                GIVEE_CLUB_FEED_URL,
                Ok(include_str!("fixtures/html/givee-club.html")),
            ),
            (
                GAMES_FOR_FARM_FEED_URL,
                Ok(include_str!("fixtures/html/games-for-farm.html")),
            ),
        ]),
    };

    let result = check_sources(&fetcher, true, true, false, false).await;

    assert_eq!(result.items.len(), 4);
    assert_eq!(result.checked_sources.len(), 2);
    assert!(result.failures.is_empty());
}

#[tokio::test]
async fn games_for_farm_hidden_card_reaches_history_through_the_feed_fetch() {
    let mut database = Database::open_in_memory().unwrap();
    let mut settings = database.settings().unwrap();
    settings.games_for_farm_adult_notifications_enabled = true;
    settings.language_code = Some("ru".to_owned());
    database.update_settings(&settings).unwrap();

    let baseline = FixtureFetcher {
        responses: HashMap::from([(
            GAMES_FOR_FARM_FEED_URL,
            Ok(include_str!("fixtures/html/games-for-farm.html")),
        )]),
    };
    let first = check_sources(&baseline, false, true, false, false).await;
    assert!(
        apply_source_check(&mut database, first)
            .unwrap()
            .new_items
            .is_empty()
    );

    let hidden = FixtureFetcher {
        responses: HashMap::from([(
            GAMES_FOR_FARM_FEED_URL,
            Ok(r#"<div class="razdachi__card">
                <div class="razdachi__card-image adult">
                    <img src="https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1077410/header.jpg">
                </div>
                <a class="card-content__title" href="/user#settings">Content 18+</a>
            </div>"#),
        )]),
    };
    let updated = check_sources(&hidden, false, true, false, false).await;
    let outcome = apply_source_check(&mut database, updated).unwrap();
    assert!(outcome.failures.is_empty());
    assert_eq!(outcome.new_items.len(), 1);
    let records = database.notifications().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].title, "Новая раздача 18+");
    assert_eq!(records[0].url, "https://give.gamesforfarm.com/");
    assert!(!serde_json::to_string(&outcome).unwrap().contains("1077410"));
    assert!(!serde_json::to_string(&records).unwrap().contains("1077410"));
}

#[tokio::test]
async fn free_steam_keys_is_first_without_reordering_each_feed() {
    let fetcher = FixtureFetcher {
        responses: HashMap::from([
            (
                GIVEE_CLUB_FEED_URL,
                Ok(include_str!("fixtures/html/givee-club.html")),
            ),
            (
                GAMES_FOR_FARM_FEED_URL,
                Ok(include_str!("fixtures/html/games-for-farm.html")),
            ),
            (ZEROS_FEED_URL, Ok(r#"{"periods":[]}"#)),
            (
                FREE_STEAM_KEYS_FEED_URL,
                Ok(include_str!("fixtures/json/free-steam-keys.json")),
            ),
        ]),
    };
    let result = check_sources(&fetcher, true, true, true, true).await;
    assert!(result.failures.is_empty());
    assert_eq!(
        result.checked_sources,
        [
            GiveawaySource::FreeSteamKeys,
            GiveawaySource::GiveeClub,
            GiveawaySource::GamesForFarm,
            GiveawaySource::Zeros
        ]
    );
    assert_eq!(result.items.len(), 6);
    assert_eq!(result.items[0].source, GiveawaySource::FreeSteamKeys);
    assert_eq!(result.items[2].source, GiveawaySource::GiveeClub);
    assert_eq!(result.items[4].source, GiveawaySource::GamesForFarm);
    assert_eq!(result.items[0].source_id, "258");
    assert_eq!(result.items[1].source_id, "257");
}

#[tokio::test]
async fn disabled_free_steam_keys_makes_no_request() {
    let fetcher = FixtureFetcher {
        responses: HashMap::new(),
    };
    let result = check_sources(&fetcher, false, false, false, false).await;
    assert_eq!(result, Default::default());
}

#[tokio::test]
async fn free_steam_keys_network_or_parse_failure_defers_initial_baseline_until_recovery() {
    for response in [
        Err("temporary API failure"),
        Ok(""),
        Ok("<html>Cloudflare</html>"),
        Ok("{}"),
    ] {
        let fetcher = FixtureFetcher {
            responses: HashMap::from([(FREE_STEAM_KEYS_FEED_URL, response)]),
        };
        let mut database = Database::open_in_memory().unwrap();
        let failed = check_sources(&fetcher, false, false, false, true).await;
        assert_eq!(failed.failures.len(), 1);
        assert_eq!(failed.failures[0].source, GiveawaySource::FreeSteamKeys);
        assert_eq!(
            failed.failures[0].reason,
            if response.is_err() {
                SourceFailureReason::Unknown
            } else {
                SourceFailureReason::InvalidFeed
            }
        );
        assert!(failed.items.is_empty());
        assert!(
            apply_source_check(&mut database, failed)
                .unwrap()
                .baseline_deferred
        );
        assert!(
            !database
                .source_tracking_initialized(GiveawaySource::FreeSteamKeys)
                .unwrap()
        );
        let restored = FixtureFetcher {
            responses: HashMap::from([(
                FREE_STEAM_KEYS_FEED_URL,
                Ok(include_str!("fixtures/json/free-steam-keys.json")),
            )]),
        };
        let result = check_sources(&restored, false, false, false, true).await;
        let outcome = apply_source_check(&mut database, result).unwrap();
        assert!(outcome.is_initial_synchronization);
        assert!(outcome.new_items.is_empty());
        assert_eq!(database.counts().unwrap().tracked_giveaways, 2);
        assert_eq!(database.counts().unwrap().notification_history, 0);
    }
}

#[tokio::test]
async fn free_steam_keys_first_success_after_an_outage_on_an_existing_profile_is_silent() {
    let mut database = Database::open_in_memory().unwrap();
    let fetcher = FixtureFetcher {
        responses: HashMap::from([
            (
                GIVEE_CLUB_FEED_URL,
                Ok(include_str!("fixtures/html/givee-club.html")),
            ),
            (FREE_STEAM_KEYS_FEED_URL, Err("API offline")),
        ]),
    };
    let initial = check_sources(&fetcher, true, false, false, false).await;
    apply_source_check(&mut database, initial).unwrap();
    let failed = check_sources(&fetcher, true, false, false, true).await;
    apply_source_check(&mut database, failed).unwrap();
    assert!(
        !database
            .source_tracking_initialized(GiveawaySource::FreeSteamKeys)
            .unwrap()
    );

    let restored = FixtureFetcher {
        responses: HashMap::from([(
            FREE_STEAM_KEYS_FEED_URL,
            Ok(include_str!("fixtures/json/free-steam-keys.json")),
        )]),
    };
    let result = check_sources(&restored, false, false, false, true).await;
    let outcome = apply_source_check(&mut database, result).unwrap();
    assert!(!outcome.is_initial_synchronization);
    assert!(outcome.new_items.is_empty());
    assert!(
        database
            .source_tracking_initialized(GiveawaySource::FreeSteamKeys)
            .unwrap()
    );
    assert_eq!(database.counts().unwrap().notification_history, 0);

    let updated = FixtureFetcher {
        responses: HashMap::from([(
            FREE_STEAM_KEYS_FEED_URL,
            Ok(
                r#"[{"id":259,"title":"New Steam game","type":"Game","status":"Active","giveaway_url":"https://www.freesteamkeys.com/open/new-game"}]"#,
            ),
        )]),
    };
    let result = check_sources(&updated, false, false, false, true).await;
    let outcome = apply_source_check(&mut database, result).unwrap();
    assert_eq!(outcome.new_items.len(), 1);
    assert_eq!(outcome.new_items[0].tracking_key(), "FreeSteamKeys:259");
    assert_eq!(database.counts().unwrap().notification_history, 1);
    let result = check_sources(&updated, false, false, false, true).await;
    assert!(
        apply_source_check(&mut database, result)
            .unwrap()
            .new_items
            .is_empty()
    );
}

#[tokio::test]
async fn free_steam_keys_verified_empty_list_completes_baseline() {
    let mut database = Database::open_in_memory().unwrap();
    let fetcher = FixtureFetcher {
        responses: HashMap::from([(FREE_STEAM_KEYS_FEED_URL, Ok("[]"))]),
    };
    let result = check_sources(&fetcher, false, false, false, true).await;
    assert!(result.failures.is_empty());
    let outcome = apply_source_check(&mut database, result).unwrap();
    assert!(!outcome.baseline_deferred);
    assert!(
        database
            .source_tracking_initialized(GiveawaySource::FreeSteamKeys)
            .unwrap()
    );
}

#[tokio::test]
#[ignore = "manual read-only check of the public FreeSteamKeys API; no profile or notifications"]
async fn live_free_steam_keys_api_is_supported_by_production_parser() {
    let fetcher = HttpPageFetcher::with_policy(30, 0).unwrap();
    let result = check_sources(&fetcher, false, false, false, true).await;
    assert!(result.failures.is_empty(), "{:?}", result.failures);
    assert_eq!(result.checked_sources, [GiveawaySource::FreeSteamKeys]);
    println!(
        "FreeSteamKeys: {} readable active Steam giveaways",
        result.items.len()
    );
}

#[tokio::test]
async fn failure_of_one_source_keeps_results_from_the_other() {
    let fetcher = FixtureFetcher {
        responses: HashMap::from([
            (GIVEE_CLUB_FEED_URL, Err("temporary network failure")),
            (
                GAMES_FOR_FARM_FEED_URL,
                Ok(include_str!("fixtures/html/games-for-farm.html")),
            ),
        ]),
    };

    let result = check_sources(&fetcher, true, true, false, false).await;

    assert_eq!(result.items.len(), 2);
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].source, GiveawaySource::GiveeClub);
    assert_eq!(result.failures[0].message, "temporary network failure");
}

#[tokio::test]
async fn disabled_source_is_not_requested() {
    let fetcher = FixtureFetcher {
        responses: HashMap::from([(
            GIVEE_CLUB_FEED_URL,
            Ok(include_str!("fixtures/html/givee-club.html")),
        )]),
    };

    let result = check_sources(&fetcher, true, false, false, false).await;

    assert_eq!(result.items.len(), 2);
    assert_eq!(result.checked_sources, [GiveawaySource::GiveeClub]);
    assert!(result.failures.is_empty());
}

#[tokio::test]
async fn failed_initial_check_defers_baseline_and_prevents_false_notifications() {
    let failed_fetcher = FixtureFetcher {
        responses: HashMap::from([
            (GIVEE_CLUB_FEED_URL, Err("temporary network failure")),
            (
                GAMES_FOR_FARM_FEED_URL,
                Ok(include_str!("fixtures/html/games-for-farm.html")),
            ),
        ]),
    };
    let successful_fetcher = FixtureFetcher {
        responses: HashMap::from([
            (
                GIVEE_CLUB_FEED_URL,
                Ok(include_str!("fixtures/html/givee-club.html")),
            ),
            (
                GAMES_FOR_FARM_FEED_URL,
                Ok(include_str!("fixtures/html/games-for-farm.html")),
            ),
        ]),
    };
    let mut database = Database::open_in_memory().unwrap();

    let failed = check_sources(&failed_fetcher, true, true, false, false).await;
    let deferred = apply_source_check(&mut database, failed).unwrap();
    assert!(deferred.baseline_deferred);
    assert!(!database.tracking_initialized().unwrap());
    assert_eq!(database.counts().unwrap().tracked_giveaways, 0);

    let successful = check_sources(&successful_fetcher, true, true, false, false).await;
    let baseline = apply_source_check(&mut database, successful).unwrap();
    assert!(baseline.is_initial_synchronization);
    assert!(!baseline.baseline_deferred);
    assert!(baseline.new_items.is_empty());
    assert_eq!(database.counts().unwrap().tracked_giveaways, 3);
}

#[test]
fn no_enabled_sources_does_not_initialize_tracking() {
    let mut database = Database::open_in_memory().unwrap();

    let outcome = apply_source_check(&mut database, Default::default()).unwrap();

    assert!(!outcome.check_performed);
    assert!(!database.tracking_initialized().unwrap());
}

#[tokio::test]
async fn unrecognized_html_cannot_complete_a_baseline_and_replay_existing_giveaways() {
    for failed_source in [GIVEE_CLUB_FEED_URL, GAMES_FOR_FARM_FEED_URL] {
        let valid = HashMap::from([
            (
                GIVEE_CLUB_FEED_URL,
                Ok(include_str!("fixtures/html/givee-club.html")),
            ),
            (
                GAMES_FOR_FARM_FEED_URL,
                Ok(include_str!("fixtures/html/games-for-farm.html")),
            ),
        ]);
        let mut responses = valid.clone();
        responses.insert(
            failed_source,
            Ok("<html><body>Temporarily unavailable</body></html>"),
        );
        let mut database = Database::open_in_memory().unwrap();
        let check = check_sources(&FixtureFetcher { responses }, true, true, false, false).await;
        assert_eq!(check.failures.len(), 1, "{failed_source}");
        let deferred = apply_source_check(&mut database, check).unwrap();
        assert!(deferred.baseline_deferred);
        assert!(!database.tracking_initialized().unwrap());
        assert_eq!(database.counts().unwrap().notification_history, 0);
        let restored = check_sources(
            &FixtureFetcher { responses: valid },
            true,
            true,
            false,
            false,
        )
        .await;
        let baseline = apply_source_check(&mut database, restored).unwrap();
        assert!(baseline.is_initial_synchronization);
        assert!(baseline.new_items.is_empty());
        assert_eq!(database.counts().unwrap().tracked_giveaways, 3);
        assert_eq!(database.counts().unwrap().notification_history, 0);
    }
}

#[tokio::test]
async fn givee_catalog_after_an_outage_keeps_the_baseline_and_respects_store_filters() {
    let mut db = Database::open_in_memory().unwrap();
    let mut settings = db.settings().unwrap();
    settings.epic_games_notifications_enabled = false;
    settings.gog_notifications_enabled = false;
    db.update_settings(&settings).unwrap();
    let fetcher = |html| FixtureFetcher {
        responses: HashMap::from([(GIVEE_CLUB_FEED_URL, Ok(html))]),
    };
    let source = GiveawaySource::GiveeClub;
    let old = fetcher(include_str!("fixtures/html/givee-club.html"));
    let baseline = apply_source_check(&mut db, check_source(&old, source).await).unwrap();
    assert!(baseline.is_initial_synchronization && baseline.new_items.is_empty());
    let outage = check_source(&fetcher("<html>Maintenance</html>"), source).await;
    assert_eq!(outage.failures[0].reason, SourceFailureReason::InvalidFeed);
    apply_source_check(&mut db, outage).unwrap();

    // Both original events now have /ru/ links. The only other two cards
    // belong to stores disabled above and must not bypass those filters.
    let catalog = fetcher(include_str!("fixtures/html/givee-club-catalog.html"));
    let restored = apply_source_check(&mut db, check_source(&catalog, source).await).unwrap();
    assert!(restored.failures.is_empty() && !restored.is_initial_synchronization);
    assert!(restored.new_items.is_empty());
    assert_eq!(db.counts().unwrap().tracked_giveaways, 4);
    assert_eq!(db.counts().unwrap().notification_history, 0);

    let next = fetcher(
        r#"<a class="giveaway-card card-instant" href="/ru/event/102">
            <span class="card-game-name">New game</span>
            <span class="store-badge store-steam">Steam</span>
        </a>"#,
    );
    for expected in [1, 0] {
        let result = apply_source_check(&mut db, check_source(&next, source).await).unwrap();
        assert!(result.failures.is_empty());
        assert_eq!(result.new_items.len(), expected);
    }
    assert_eq!(db.notifications().unwrap()[0].title, "New game");
    assert_eq!(db.counts().unwrap().notification_history, 1);
}

#[tokio::test]
async fn parse_failure_preserves_known_items_and_does_not_block_the_other_initialized_source() {
    let mut database = Database::open_in_memory().unwrap();
    let valid = FixtureFetcher {
        responses: HashMap::from([
            (
                GIVEE_CLUB_FEED_URL,
                Ok(include_str!("fixtures/html/givee-club.html")),
            ),
            (
                GAMES_FOR_FARM_FEED_URL,
                Ok(include_str!("fixtures/html/games-for-farm.html")),
            ),
        ]),
    };
    let baseline = check_sources(&valid, true, true, false, false).await;
    apply_source_check(&mut database, baseline).unwrap();
    let changed = FixtureFetcher {
        responses: HashMap::from([
            (GIVEE_CLUB_FEED_URL, Ok("<html>Maintenance</html>")),
            (
                GAMES_FOR_FARM_FEED_URL,
                Ok(
                    r#"<div class="razdachi__card"><a class="card-content__title" href="/game?n=43">A truly new game</a></div>"#,
                ),
            ),
        ]),
    };
    let result = check_sources(&changed, true, true, false, false).await;
    let outcome = apply_source_check(&mut database, result).unwrap();
    assert_eq!(outcome.failures.len(), 1);
    assert_eq!(outcome.failures[0].source, GiveawaySource::GiveeClub);
    assert_eq!(outcome.new_items.len(), 1);
    assert_eq!(outcome.new_items[0].source, GiveawaySource::GamesForFarm);
    assert_eq!(database.counts().unwrap().tracked_giveaways, 4);
    assert_eq!(database.counts().unwrap().notification_history, 1);
    let restored = check_sources(&valid, true, true, false, false).await;
    let outcome = apply_source_check(&mut database, restored).unwrap();
    assert!(outcome.failures.is_empty());
    assert!(outcome.new_items.is_empty());
    assert!(!outcome.is_initial_synchronization);
    assert_eq!(database.counts().unwrap().tracked_giveaways, 4);
    assert_eq!(database.counts().unwrap().notification_history, 1);
}

#[tokio::test]
#[ignore = "manual network check of public feeds; no profile, database or notifications"]
async fn live_source_markup_is_supported_by_production_parsers() {
    let fetcher = HttpPageFetcher::with_policy(30, 0).unwrap();
    let result = check_sources(&fetcher, true, true, false, false).await;
    assert!(result.failures.is_empty(), "{:?}", result.failures);
    for source in [GiveawaySource::GiveeClub, GiveawaySource::GamesForFarm] {
        let count = result
            .items
            .iter()
            .filter(|item| item.source == source)
            .count();
        assert!(
            count > 0,
            "live feed {source:?} has no public giveaway cards"
        );
        println!("{source:?}: {count} readable public cards");
    }
}

#[tokio::test]
async fn newly_enabled_source_synchronizes_current_items_without_alerting_old_publications() {
    for givee_first in [true, false] {
        let fetcher = FixtureFetcher {
            responses: HashMap::from([
                (
                    GIVEE_CLUB_FEED_URL,
                    Ok(include_str!("fixtures/html/givee-club.html")),
                ),
                (
                    GAMES_FOR_FARM_FEED_URL,
                    Ok(include_str!("fixtures/html/games-for-farm.html")),
                ),
            ]),
        };
        let mut database = Database::open_in_memory().unwrap();
        let mut settings = database.settings().unwrap();
        settings.givee_club_enabled = givee_first;
        settings.games_for_farm_enabled = !givee_first;
        database.update_settings(&settings).unwrap();
        let initial = check_sources(&fetcher, givee_first, !givee_first, false, false).await;
        apply_source_check(&mut database, initial).unwrap();
        assert_eq!(database.counts().unwrap().notification_history, 0);
        settings.givee_club_enabled = true;
        settings.games_for_farm_enabled = true;
        database.update_settings(&settings).unwrap();
        let added = check_sources(&fetcher, true, true, false, false).await;
        let outcome = apply_source_check(&mut database, added).unwrap();
        assert!(outcome.new_items.is_empty(), "givee_first={givee_first}");
        assert_eq!(database.counts().unwrap().tracked_giveaways, 3);
        assert_eq!(database.counts().unwrap().notification_history, 0);
    }
}
