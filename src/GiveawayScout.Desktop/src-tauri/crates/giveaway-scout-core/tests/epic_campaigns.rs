use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
};
use rusqlite::{Connection, params};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

const TITLE: &str = "Strange Antiquities";
const EPIC: &str = "https://store.epicgames.com/p/strange-antiquities";

fn configure(database: &Database, country: &str) {
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.epic_games_store_enabled = true;
    settings.epic_games_country = Some(country.to_owned());
    database.update_settings(&settings).unwrap();
}

fn offer(
    id: &str,
    slug: &str,
    title: &str,
    start: OffsetDateTime,
    end: OffsetDateTime,
) -> GiveawayItem {
    GiveawayItem {
        source: GiveawaySource::EpicGamesStore,
        source_id: format!("namespace:{id}:{}", start.unix_timestamp()),
        title: title.into(),
        url: format!("https://store.epicgames.com/p/{slug}"),
        kind: GiveawayKind::Giveaway,
        store: GameStore::EpicGames,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: Some(end.format(&Rfc3339).unwrap()),
    }
}

fn active_offer(id: &str, slug: &str, title: &str) -> GiveawayItem {
    let now = OffsetDateTime::now_utc();
    offer(
        id,
        slug,
        title,
        now - Duration::days(1),
        now + Duration::days(6),
    )
}

fn gamer_power(id: &str, slug: &str, title: &str) -> GiveawayItem {
    GiveawayItem {
        source: GiveawaySource::GamerPower,
        source_id: id.into(),
        title: title.into(),
        url: format!("https://www.gamerpower.com/open/{slug}-giveaway"),
        kind: GiveawayKind::Giveaway,
        store: GameStore::EpicGames,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn givee(id: u32) -> GiveawayItem {
    GiveawayItem {
        source: GiveawaySource::GiveeClub,
        source_id: format!("event/{id}"),
        title: TITLE.into(),
        url: format!("https://givee.club/en/event/{id}"),
        kind: GiveawayKind::Giveaway,
        store: GameStore::EpicGames,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn discover(database: &mut Database, item: &GiveawayItem) -> Vec<GiveawayItem> {
    database
        .process_discovered_items(std::slice::from_ref(item), &[item.source])
        .unwrap()
        .new_items
}

fn deliver(database: &mut Database, item: &GiveawayItem) -> String {
    assert_eq!(discover(database, item).len(), 1);
    let id = database
        .notifications()
        .unwrap()
        .into_iter()
        .find(|row| row.tracking_key.as_ref() == Some(&item.tracking_key()))
        .unwrap()
        .id;
    assert!(database.record_notification_delivered(&id).unwrap());
    id
}

#[test]
fn foreign_evidence_unifies_only_delivered_history_and_keeps_both_activation_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db, "RU");
    let first = givee(41);
    let second = gamer_power("50", "strange-antiquities", TITLE);
    let proof = active_offer("promo", "strange-antiquities", TITLE);
    let evidence = std::slice::from_ref(&proof);
    let first_id = deliver(&mut db, &first);
    assert_eq!(discover(&mut db, &second).len(), 1);
    let second_id = db.pending_notifications().unwrap()[0].id.clone();
    assert!(db.epic_history_lookup().unwrap().is_none());
    assert_eq!(db.reconcile_epic_history(evidence).unwrap(), 0);
    db.record_notification_delivered(&second_id).unwrap();
    db.mark_notification_read(&second_id).unwrap();

    db.cache_redirect(&first.url, Some(&first.url), None)
        .unwrap();
    assert_eq!(db.epic_history_lookup().unwrap().unwrap().len(), 2);
    db.cache_epic_product_link(
        &first.url,
        "https://store.epicgames.com/fr-FR/p/strange-antiquities/?ref=test",
    )
    .unwrap();
    assert_eq!(
        db.epic_history_lookup().unwrap().unwrap(),
        vec![second.url.clone()]
    );
    assert_eq!(db.reconcile_epic_history(evidence).unwrap(), 0);
    db.cache_epic_product_link(&second.url, EPIC).unwrap();
    assert_eq!(db.reconcile_epic_history(&[]).unwrap(), 0);
    assert_eq!(db.reconcile_epic_history(evidence).unwrap(), 1);
    drop(db);

    let mut db = Database::open(&path).unwrap();
    assert!(discover(&mut db, &second).is_empty());
    assert!(discover(&mut db, &first).is_empty());
    let localized = GiveawayItem {
        url: first.url.replace("/en/", "/ru/"),
        ..first.clone()
    };
    assert!(discover(&mut db, &localized).is_empty());
    assert!(db.epic_history_lookup().unwrap().is_none());
    assert_eq!(db.reconcile_epic_history(evidence).unwrap(), 0);
    let records = db.notifications().unwrap();
    assert_eq!(records.len(), 1);
    let anchor = &records[0];
    assert_eq!(anchor.id, first_id);
    assert_eq!(anchor.url, first.url);
    assert_eq!(anchor.origin_source, Some(first.source));
    assert_eq!(anchor.expires_at_utc, None);
    assert_eq!(anchor.detected_sources, [first.source, second.source]);
    assert!(anchor.read_at_utc.is_some());
    let alias = db.notification(&second_id).unwrap().unwrap();
    assert_eq!(alias.campaign_id, anchor.campaign_id);
    assert_eq!(alias.read_at_utc, anchor.read_at_utc);
    assert_eq!(alias.delivery_state, "delivered");
    assert!(db.pending_notifications().unwrap().is_empty());
    drop(db);
    let campaign: String = Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT campaign_id FROM campaign_members WHERE tracking_key=?1 AND url=?2",
            params![localized.tracking_key(), localized.url],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(Some(campaign), anchor.campaign_id);
    let mut db = Database::open(&path).unwrap();
    assert_eq!(
        db.settings().unwrap().epic_games_country.as_deref(),
        Some("RU")
    );

    // Only the subsequent check for the configured country may promote the pair.
    assert!(discover(&mut db, &proof).is_empty());
    let records = db.notifications().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, first_id);
    assert_eq!(records[0].url, EPIC);
    assert_eq!(records[0].expires_at_utc, proof.details);
    assert_eq!(records[0].detected_sources.len(), 3);
    assert!(db.pending_notifications().unwrap().is_empty());
}

#[test]
fn stored_period_from_another_country_matches_verified_links_even_with_different_titles() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, "RO");
    let proof = active_offer("promo", "strange-antiquities", TITLE);
    deliver(&mut db, &proof);
    configure(&db, "RU");
    let translated = gamer_power("44", "translated", "Translated title");
    let original = givee(240);
    db.cache_epic_product_link(&translated.url, EPIC).unwrap();
    deliver(&mut db, &translated);
    deliver(&mut db, &original);
    assert_eq!(
        db.epic_history_lookup().unwrap(),
        Some(vec![original.url.clone()])
    );
    db.cache_epic_product_link(&original.url, EPIC).unwrap();
    assert_eq!(db.epic_history_lookup().unwrap(), Some(vec![]));
    let other = active_offer("other", "strange-antiquities", TITLE);
    let overlap = GiveawayItem {
        details: Some(
            (OffsetDateTime::now_utc() + Duration::days(1))
                .format(&Rfc3339)
                .unwrap(),
        ),
        ..other
    };
    assert_eq!(db.reconcile_epic_history(&[overlap]).unwrap(), 0);
    assert_eq!(db.reconcile_epic_history(&[]).unwrap(), 1);
    let records = db.notifications().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].origin_source, Some(GiveawaySource::GamerPower));
    assert!(records[0].read_at_utc.is_none());
    assert_eq!(
        records[1].origin_source,
        Some(GiveawaySource::EpicGamesStore)
    );
}

#[test]
fn history_requires_a_unique_pair_and_one_unambiguous_pc_game_promotion() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, "RU");
    let first = givee(40);
    let second = gamer_power("40", "strange-antiquities", TITLE);
    let proof = active_offer("promo", "strange-antiquities", TITLE);
    deliver(&mut db, &first);
    deliver(&mut db, &second);
    db.cache_epic_product_link(&first.url, EPIC).unwrap();
    db.cache_epic_product_link(&second.url, "https://store.epicgames.com/p/other")
        .unwrap();
    assert!(db.epic_history_lookup().unwrap().is_none());
    assert_eq!(
        db.reconcile_epic_history(std::slice::from_ref(&proof))
            .unwrap(),
        0
    );
    db.cache_epic_product_link(&second.url, EPIC).unwrap();
    for invalid in [
        GiveawayItem {
            kind: GiveawayKind::Raffle,
            ..proof.clone()
        },
        GiveawayItem {
            is_dlc: true,
            ..proof.clone()
        },
        GiveawayItem {
            mobile_platforms: giveaway_scout_core::MobilePlatforms::Android,
            ..proof.clone()
        },
        GiveawayItem {
            details: None,
            ..proof.clone()
        },
        GiveawayItem {
            source: GiveawaySource::GamerPower,
            ..proof.clone()
        },
    ] {
        assert_eq!(db.reconcile_epic_history(&[invalid]).unwrap(), 0);
    }
    let third = givee(41);
    db.cache_epic_product_link(&third.url, EPIC).unwrap();
    deliver(&mut db, &third);
    assert_eq!(db.reconcile_epic_history(&[proof]).unwrap(), 0);
    assert_eq!(db.notifications().unwrap().len(), 3);
}

#[test]
fn history_excludes_raffles_phone_offers_and_dlc_even_when_delivered() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, "RU");
    let mut settings = db.settings().unwrap();
    settings.mobile_games_notifications_enabled = true;
    settings.dlc_notifications_enabled = true;
    db.update_settings(&settings).unwrap();
    let first = givee(41);
    let proof = active_offer("promo", "strange-antiquities", TITLE);
    deliver(&mut db, &first);
    db.cache_epic_product_link(&first.url, EPIC).unwrap();
    for item in [
        GiveawayItem {
            kind: GiveawayKind::Raffle,
            ..gamer_power("11", "raffle", TITLE)
        },
        GiveawayItem {
            is_dlc: true,
            ..gamer_power("12", "dlc", TITLE)
        },
        GiveawayItem {
            mobile_platforms: giveaway_scout_core::MobilePlatforms::Android,
            ..gamer_power("13", "phone", TITLE)
        },
    ] {
        deliver(&mut db, &item);
        assert!(db.epic_history_lookup().unwrap().is_none());
        db.cache_epic_product_link(&item.url, EPIC).unwrap();
        assert!(db.epic_history_lookup().unwrap().is_none());
        assert_eq!(
            db.reconcile_epic_history(std::slice::from_ref(&proof))
                .unwrap(),
            0
        );
    }
    assert_eq!(db.notifications().unwrap().len(), 4);
}

#[test]
fn historical_lookup_limits_requests_and_respects_the_redirect_retry_time() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, "RU");
    let second = gamer_power("50", "strange-antiquities", TITLE);
    deliver(&mut db, &second);
    db.cache_epic_product_link(&second.url, EPIC).unwrap();
    for i in 1..=12 {
        deliver(&mut db, &givee(i));
    }
    let links = db.epic_history_lookup().unwrap().unwrap();
    assert_eq!(links.len(), 10);
    assert_eq!(links[0], givee(12).url);
    for url in &links {
        db.cache_redirect(url, None, Some("2999-01-01T00:00:00Z"))
            .unwrap();
    }
    assert_eq!(
        db.epic_history_lookup().unwrap().unwrap(),
        vec![givee(2).url, givee(1).url]
    );
}

#[test]
fn historical_window_uses_each_first_seen_including_start_but_excluding_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db, "RU");
    let first = givee(41);
    let second = gamer_power("50", "strange-antiquities", TITLE);
    for item in [&first, &second] {
        db.cache_epic_product_link(&item.url, EPIC).unwrap();
        deliver(&mut db, item);
    }
    drop(db);
    let start = OffsetDateTime::from_unix_timestamp(1_797_868_800).unwrap();
    let end = start + Duration::days(1);
    let conn = Connection::open(&path).unwrap();
    for (item, seen) in [(&first, start), (&second, end)] {
        conn.execute(
            "UPDATE tracked_giveaways SET first_seen_utc=?1 WHERE tracking_key=?2",
            params![seen.format(&Rfc3339).unwrap(), item.tracking_key()],
        )
        .unwrap();
    }
    drop(conn);
    let db = Database::open(&path).unwrap();
    let a = offer("a", "strange-antiquities", TITLE, start, end);
    let b = offer(
        "b",
        "strange-antiquities",
        TITLE,
        end,
        end + Duration::days(2),
    );
    assert_eq!(db.reconcile_epic_history(&[a, b]).unwrap(), 0);
    let valid = offer(
        "c",
        "strange-antiquities",
        TITLE,
        start,
        end + Duration::seconds(1),
    );
    assert_eq!(
        db.reconcile_epic_history(&[valid.clone(), valid]).unwrap(),
        1
    );
}

#[test]
fn a_pending_redirect_or_an_empty_epic_target_prevents_title_only_attachment() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db, "RU");
    let first = givee(41);
    let second = gamer_power("50", "strange-antiquities", TITLE);
    let proof = active_offer("promo", "strange-antiquities", TITLE);
    deliver(&mut db, &first);
    drop(db);
    // A waiting post has been tracked but has no notification yet.
    let fixture = Connection::open(&path).unwrap();
    fixture
        .execute_batch(
            "DELETE FROM notification_campaigns;
        UPDATE campaigns SET anchor_history_id=NULL; DELETE FROM notification_history;",
        )
        .unwrap();
    fixture
        .execute(
            "INSERT INTO origin_waits(tracking_key,target_source,target_key,epic_country)
            VALUES(?1,'epicGamesStore','','RU')",
            [first.tracking_key()],
        )
        .unwrap();
    drop(fixture);
    let mut db = Database::open(&path).unwrap();
    assert_eq!(discover(&mut db, &proof).len(), 1);
    assert_eq!(
        db.notifications().unwrap()[0].detected_sources,
        [proof.source]
    );
    db.cache_redirect(&second.url, None, Some("2999-01-01T00:00:00Z"))
        .unwrap();
    assert_eq!(discover(&mut db, &second).len(), 1);
    assert_eq!(db.notifications().unwrap().len(), 2);
    for item in [&first, &second] {
        db.cache_epic_product_link(&item.url, EPIC).unwrap();
        assert!(discover(&mut db, item).is_empty());
    }
    assert_eq!(db.notifications().unwrap().len(), 1);
    assert_eq!(db.notifications().unwrap()[0].detected_sources.len(), 3);
}

#[test]
fn epic_wins_in_both_arrival_orders_and_repeated_polls_preserve_the_link() {
    let origin = active_offer("offer", "strange-antiquities", TITLE);
    let aggregate = gamer_power(
        "45",
        "strange-antiquities",
        "Strange Antiquities (Epic Games) Giveaway",
    );
    let givee = givee(51);
    for aggregate_first in [false, true] {
        let mut database = Database::open_in_memory().unwrap();
        configure(&database, "US");
        let (first, second) = if aggregate_first {
            (&aggregate, &origin)
        } else {
            (&origin, &aggregate)
        };
        let found = discover(&mut database, first);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, TITLE);
        assert_eq!(found[0].tracking_key(), first.tracking_key());
        let id = database.notifications().unwrap()[0].id.clone();
        if aggregate_first {
            assert!(database.record_notification_delivered(&id).unwrap());
        }
        assert!(discover(&mut database, second).is_empty());
        assert!(discover(&mut database, &givee).is_empty());
        for item in [&aggregate, &givee, &origin] {
            assert!(discover(&mut database, item).is_empty());
        }
        let records = database.notifications().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, id);
        assert_eq!(records[0].title, TITLE);
        assert_eq!(records[0].url, EPIC);
        assert_eq!(records[0].expires_at_utc, origin.details);
        assert_eq!(
            records[0].origin_source,
            Some(GiveawaySource::EpicGamesStore)
        );
        assert_eq!(records[0].detected_sources.len(), 3);
        assert_eq!(
            database.pending_notifications().unwrap().len(),
            usize::from(!aggregate_first)
        );
    }
}

#[test]
fn a_revealed_deluxe_edition_unifies_gamer_power_and_givee_club_listings() {
    let title = "Skull and Bones Deluxe Edition";
    let edition = active_offer(
        "641526672f1141f68b0c0d2ae293e523",
        "skull-and-bones--deluxe-edition",
        title,
    );
    let aggregate = gamer_power(
        "120",
        "skull-and-bones-deluxe-edition-epic-games",
        "Skull and Bones Deluxe Edition (Epic Games) Giveaway",
    );
    let mut givee = givee(71);
    givee.title = "Skull and Bones Deluxe Edition Epic Games giveaway".into();

    for [first, second, third] in [
        [&edition, &givee, &aggregate],
        [&aggregate, &edition, &givee],
        [&givee, &aggregate, &edition],
    ] {
        let mut database = Database::open_in_memory().unwrap();
        configure(&database, "US");
        database
            .cache_redirect(&aggregate.url, Some(&edition.url), None)
            .unwrap();
        assert_eq!(discover(&mut database, first).len(), 1);
        let id = database.notifications().unwrap()[0].id.clone();
        assert!(database.mark_notification_read(&id).unwrap());
        assert!(database.record_notification_delivered(&id).unwrap());

        if third.source == GiveawaySource::EpicGamesStore {
            discover(&mut database, second);
        } else {
            assert!(discover(&mut database, second).is_empty());
        }
        assert!(discover(&mut database, third).is_empty());
        for item in [&givee, &edition, &aggregate] {
            assert!(discover(&mut database, item).is_empty());
        }

        let records = database.notifications().unwrap();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.id, id);
        assert_eq!(record.title, title);
        assert_eq!(record.url, edition.url);
        assert_eq!(record.expires_at_utc, edition.details);
        assert_eq!(record.origin_source, Some(GiveawaySource::EpicGamesStore));
        assert_eq!(record.detected_sources.len(), 3);
        assert!(record.read_at_utc.is_some());
        assert!(database.pending_notifications().unwrap().is_empty());
    }
}

#[test]
fn exact_product_urls_can_confirm_an_alias_and_conflicting_links_block_the_title() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database, "US");
    let origin = active_offer("offer", "strange-antiquities", TITLE);
    assert_eq!(discover(&mut database, &origin).len(), 1);
    let differently_named = gamer_power(
        "12",
        "translated-title",
        "Translated title (Epic Games Store) Giveaway",
    );
    database
        .cache_redirect(
            &differently_named.url,
            Some("https://store.epicgames.com/de-DE/p/strange-antiquities/?ref=test#section"),
            None,
        )
        .unwrap();
    assert!(discover(&mut database, &differently_named).is_empty());
    let conflicting = gamer_power(
        "13",
        "another-game",
        "Strange Antiquities (Epic Games) Giveaway",
    );
    database
        .cache_redirect(
            &conflicting.url,
            Some("https://store.epicgames.com/p/not-strange-antiquities"),
            None,
        )
        .unwrap();
    assert_eq!(discover(&mut database, &conflicting).len(), 1);
    let mut conflicting_givee = givee(508);
    conflicting_givee.title = "Strange Antiquities Epic Games giveaway".into();
    database
        .cache_redirect(
            &conflicting_givee.url,
            Some("https://store.epicgames.com/p/strange-antiquities-deluxe"),
            None,
        )
        .unwrap();
    assert_eq!(discover(&mut database, &conflicting_givee).len(), 1);
    let mut raffle = givee(507);
    raffle.kind = GiveawayKind::Raffle;
    assert_eq!(discover(&mut database, &raffle).len(), 1);
    assert_eq!(database.notifications().unwrap().len(), 4);
}

#[test]
fn an_aggregator_can_reuse_a_wrapper_for_another_title_without_rewriting_history() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database, "US");
    let mut alias = givee(51);
    assert_eq!(discover(&mut database, &alias).len(), 1);
    let oldest_id = database.notifications().unwrap()[0].id.clone();
    let original = active_offer("offer", "strange-antiquities", TITLE);
    assert!(discover(&mut database, &original).is_empty());
    let next = active_offer("other", "other-game", "Other game");
    assert_eq!(discover(&mut database, &next).len(), 1);
    alias.title = "Other game".into();
    assert!(discover(&mut database, &alias).is_empty());
    let records = database.notifications().unwrap();
    assert_eq!(records.len(), 2);
    let next_record = records.iter().find(|row| row.url == next.url).unwrap();
    assert!(
        next_record
            .detected_sources
            .contains(&GiveawaySource::GiveeClub)
    );
    let oldest = database.notification(&oldest_id).unwrap().unwrap();
    assert_eq!(oldest.title, original.title);
    assert_eq!(oldest.url, EPIC);
}

#[test]
fn confirmed_wrapper_aliases_survive_epic_canonicalization_and_retargeting() {
    let official = active_offer("offer", "strange-antiquities", TITLE);
    for (wrapper, before_epic) in [
        (givee(41), true),
        (givee(41), false),
        (
            gamer_power(
                "41",
                "strange-antiquities",
                "Strange Antiquities (Epic Games) Giveaway",
            ),
            true,
        ),
        (
            gamer_power(
                "41",
                "strange-antiquities",
                "Strange Antiquities (Epic Games) Giveaway",
            ),
            false,
        ),
    ] {
        let mut database = Database::open_in_memory().unwrap();
        configure(&database, "US");
        let mut free_steam_keys = GiveawayItem {
            source: GiveawaySource::FreeSteamKeys,
            source_id: "42".into(),
            title: "Wrapper title".into(),
            url: "https://www.freesteamkeys.com/open/42/".into(),
            kind: GiveawayKind::Giveaway,
            store: GameStore::Steam,
            mobile_platforms: Default::default(),
            is_dlc: false,
            details: None,
        };
        database
            .cache_redirect(&free_steam_keys.url, Some(&wrapper.url), None)
            .unwrap();
        let mut unrelated = givee(92);
        unrelated.title = "An independent giveaway".into();
        if before_epic {
            assert_eq!(discover(&mut database, &free_steam_keys).len(), 1);
            assert!(discover(&mut database, &wrapper).is_empty());
            assert!(discover(&mut database, &official).is_empty());
        } else {
            assert_eq!(discover(&mut database, &official).len(), 1);
            assert!(discover(&mut database, &wrapper).is_empty());
            assert!(discover(&mut database, &free_steam_keys).is_empty());
        }
        assert!(discover(&mut database, &free_steam_keys).is_empty());
        let records = database.notifications().unwrap();
        assert_eq!(records.len(), 1);
        let id = records[0].id.clone();
        assert_eq!(records[0].url, EPIC);
        assert!(
            records[0]
                .detected_sources
                .contains(&GiveawaySource::FreeSteamKeys)
        );
        assert_eq!(discover(&mut database, &unrelated).len(), 1);
        free_steam_keys.url = "https://www.freesteamkeys.com/open/42-updated/".into();
        database
            .cache_redirect(&free_steam_keys.url, Some(&unrelated.url), None)
            .unwrap();
        assert!(discover(&mut database, &free_steam_keys).is_empty());
        let records = database.notifications().unwrap();
        assert_eq!(records.len(), 2);
        let moved = records.iter().find(|row| row.url == unrelated.url).unwrap();
        assert!(
            moved
                .detected_sources
                .contains(&GiveawaySource::FreeSteamKeys)
        );
        assert_eq!(database.notification(&id).unwrap().unwrap().url, EPIC);
    }
}

#[test]
fn ambiguous_titles_and_a_repeat_of_the_same_product_in_another_period_stay_separate() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database, "US");
    let now = OffsetDateTime::now_utc();
    let archived = offer(
        "same",
        "strange-antiquities",
        TITLE,
        now - Duration::days(8),
        now - Duration::days(2),
    );
    assert_eq!(discover(&mut database, &archived).len(), 1);
    let candidates = [
        offer(
            "same",
            "strange-antiquities",
            TITLE,
            now - Duration::days(1),
            now + Duration::days(4),
        ),
        offer(
            "other",
            "other-product",
            TITLE,
            now - Duration::days(1),
            now + Duration::days(4),
        ),
    ];
    let aggregate = givee(87);
    assert_eq!(discover(&mut database, &aggregate).len(), 1);
    assert_eq!(
        database
            .process_discovered_items(&candidates, &[GiveawaySource::EpicGamesStore])
            .unwrap()
            .new_items
            .len(),
        2
    );
    assert_eq!(database.notifications().unwrap().len(), 4);
    let later = givee(88);
    assert_eq!(discover(&mut database, &later).len(), 1);
    let strong = givee(89);
    database
        .cache_redirect(&strong.url, Some(EPIC), None)
        .unwrap();
    assert!(discover(&mut database, &strong).is_empty());
    assert_eq!(database.notifications().unwrap().len(), 5);
}

#[test]
fn pending_epic_delivery_waits_for_confirmation_in_the_new_country() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database, "US");
    let origin = active_offer("offer", "strange-antiquities", TITLE);
    assert_eq!(discover(&mut database, &origin).len(), 1);
    let original = database.pending_notifications().unwrap().pop().unwrap();
    configure(&database, "RU");
    assert!(database.pending_notifications().unwrap().is_empty());
    assert_eq!(database.notifications().unwrap().len(), 1);
    assert!(discover(&mut database, &origin).is_empty());
    assert_eq!(database.pending_notifications().unwrap()[0].id, original.id);
}

#[test]
fn current_region_must_confirm_the_offer_before_forcing_an_official_link() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database, "US");
    let origin = active_offer("offer", "strange-antiquities", TITLE);
    assert_eq!(discover(&mut database, &origin).len(), 1);
    configure(&database, "FR");
    let aggregate = givee(89);
    assert_eq!(discover(&mut database, &aggregate).len(), 1);
    assert_eq!(database.notifications().unwrap().len(), 2);
    assert!(discover(&mut database, &origin).is_empty());
    assert_eq!(database.notifications().unwrap().len(), 1);
}

#[test]
fn legacy_offer_with_unknown_country_is_linked_only_after_observing_it_again() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    configure(&database, "US");
    let origin = active_offer("offer", "strange-antiquities", TITLE);
    assert_eq!(discover(&mut database, &origin).len(), 1);
    drop(database);
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE campaigns SET epic_country=NULL", [])
        .unwrap();
    let mut database = Database::open(&path).unwrap();
    assert_eq!(discover(&mut database, &givee(44)).len(), 1);
    assert_eq!(database.notifications().unwrap().len(), 2);
    assert!(discover(&mut database, &origin).is_empty());
    assert_eq!(database.notifications().unwrap().len(), 1);
}

#[test]
fn an_epic_offer_already_seen_silently_does_not_notify_via_an_aggregator() {
    let mut database = Database::open_in_memory().unwrap();
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::Silent);
    settings.epic_games_store_enabled = true;
    settings.epic_games_country = Some("US".into());
    database.update_settings(&settings).unwrap();
    database
        .process_discovered_items(&[], &[GiveawaySource::GamerPower])
        .unwrap();
    let origin = active_offer("offer", "strange-antiquities", TITLE);
    assert!(discover(&mut database, &origin).is_empty());
    let alias = gamer_power(
        "44",
        "strange-antiquities",
        "Strange Antiquities (Epic Games) Giveaway",
    );
    assert!(discover(&mut database, &alias).is_empty());
    assert!(database.notifications().unwrap().is_empty());
}

#[test]
fn v20_reconciles_expired_copies_and_preserves_every_activation_id_and_raw_title() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    configure(&database, "US");
    let aggregate = gamer_power(
        "2",
        "strange-antiquities",
        "Strange Antiquities (Epic Games) Giveaway",
    );
    assert_eq!(discover(&mut database, &aggregate).len(), 1);
    let givee = givee(42);
    assert_eq!(discover(&mut database, &givee).len(), 1);
    let now = OffsetDateTime::now_utc();
    let origin = offer(
        "offer",
        "strange-antiquities",
        TITLE,
        now - Duration::days(8),
        now - Duration::days(2),
    );
    assert_eq!(discover(&mut database, &origin).len(), 1);
    let gog_raw = "Overclocked: A History of Violence (GOG) Giveaway";
    let mut gog = gamer_power("3", "overclocked", gog_raw);
    gog.store = GameStore::Gog;
    assert_eq!(
        discover(&mut database, &gog)[0].title,
        "Overclocked: A History of Violence"
    );
    let records = database.notifications().unwrap();
    let id_for = |item: &GiveawayItem| {
        records
            .iter()
            .find(|row| row.tracking_key.as_deref() == Some(item.tracking_key().as_str()))
            .unwrap()
            .id
            .clone()
    };
    let ids = [id_for(&aggregate), id_for(&givee), id_for(&origin)];
    let gog_id = id_for(&gog);
    assert!(database.record_notification_delivered(&ids[0]).unwrap());
    assert!(database.mark_notification_read(&ids[1]).unwrap());
    drop(database);

    let sqlite = Connection::open(&path).unwrap();
    let first_seen = (now - Duration::days(4)).format(&Rfc3339).unwrap();
    sqlite
        .execute(
            "UPDATE tracked_giveaways SET first_seen_utc=?1 WHERE tracking_key=?2",
            params![first_seen, aggregate.tracking_key()],
        )
        .unwrap();
    sqlite
        .execute(
            "DELETE FROM tracked_giveaways WHERE tracking_key=?1",
            [givee.tracking_key()],
        )
        .unwrap();
    sqlite
        .execute(
            "UPDATE notification_history SET received_at_utc=?1 WHERE id=?2",
            params![first_seen, ids[1]],
        )
        .unwrap();
    sqlite
        .execute(
            "UPDATE campaigns SET title=?1 WHERE anchor_history_id=?2",
            params![gog_raw, gog_id],
        )
        .unwrap();
    sqlite
        .execute(
            "UPDATE notification_history SET title=?1 WHERE id=?2",
            params![gog_raw, gog_id],
        )
        .unwrap();
    sqlite.execute_batch("DROP TABLE epic_wrapper_identities; ALTER TABLE campaigns DROP COLUMN epic_country; DELETE FROM schema_migrations WHERE version=21;").unwrap();
    drop(sqlite);

    for _ in 0..2 {
        let database = Database::open(&path).unwrap();
        let records = database.notifications().unwrap();
        assert_eq!(records.len(), 2);
        let epic = records
            .iter()
            .find(|record| record.store == GameStore::EpicGames)
            .unwrap();
        assert_eq!(epic.id, ids[0]);
        assert_eq!(epic.detected_sources.len(), 3);
        for id in &ids {
            let alias = database.notification(id).unwrap().unwrap();
            assert_eq!(alias.campaign_id, epic.campaign_id);
            assert_eq!(alias.title, TITLE);
            assert_eq!(alias.url, EPIC);
            assert_eq!(alias.origin_source, Some(GiveawaySource::EpicGamesStore));
            assert_eq!(alias.expires_at_utc, origin.details);
            assert!(alias.read_at_utc.is_some());
            assert!(database.notification_for_delivery(id).unwrap().is_none());
            assert_eq!(alias.delivery_state, "delivered");
        }
        assert_eq!(
            database.notification(&gog_id).unwrap().unwrap().title,
            "Overclocked: A History of Violence"
        );
    }
    let sqlite = Connection::open(&path).unwrap();
    assert_eq!(
        sqlite
            .query_row(
                "SELECT title FROM campaign_members WHERE tracking_key=?1",
                [gog.tracking_key()],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        gog_raw
    );
    assert_eq!(
        sqlite
            .query_row(
                "SELECT epic_country FROM campaigns WHERE origin_source='epicGamesStore'",
                [],
                |row| row.get::<_, Option<String>>(0)
            )
            .unwrap(),
        None
    );
}

#[test]
fn title_cleaning_preserves_the_actual_title_and_requires_matching_platform_metadata() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database, "US");
    for (id, title) in [
        ("12", "Giveaway: Epic Games Edition"),
        ("13", "Original (GOG) Giveaway"),
        ("14", "Original (Epic Games) Giveaway Edition"),
    ] {
        let item = gamer_power(id, id, title);
        assert_eq!(discover(&mut database, &item)[0].title, title);
    }
}
