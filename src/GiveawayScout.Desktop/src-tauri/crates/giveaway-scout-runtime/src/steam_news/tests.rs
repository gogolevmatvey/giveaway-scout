use super::*;
use giveaway_scout_core::PageFetchError;
use serde_json::json;
use std::sync::Mutex;

const NOW: i64 = 1798503397;
const GID: &str = "1852363463750853";

fn page(next: i64) -> String {
    format!(
        r#"<div id="post_{GID}"><div class="newsPostBlock steam_community_announcements">
    <img class="capsule" src="https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/3751810/abc/capsule_184x69.jpg">
    <div class="headline"><div class="posttitle"><a href="https://steamstore-a.akamaihd.net/news/externalpost/{FEED}/{GID}">CyberArena</a></div></div>
    <div class="body">The game goes paid on December 29.</div></div></div>
    <a id="more_posts_url" href="https://store.steampowered.com/news/posts/?feed={FEED}&amp;enddate={next}">More</a>"#
    )
}
struct Fake {
    code: u8,
    urls: Mutex<Vec<String>>,
}
impl Fake {
    fn new(code: u8) -> Self {
        Self {
            code,
            urls: Mutex::default(),
        }
    }
}
impl PageFetcher for Fake {
    async fn get_text(&self, url: &str) -> Result<String, PageFetchError> {
        self.urls.lock().unwrap().push(url.to_owned());
        if let Some((_, before)) = url.split_once("&enddate=") {
            let t = before.parse::<i64>().unwrap();
            if self.code == 12 && t == NOW - 99 {
                return Ok("<div>archive unavailable</div>".into());
            }
            return Ok(page(if self.code == 9 { t } else { t - 100 }));
        }
        if url.contains("IStoreBrowseService") {
            assert!(url.contains("RU"));
            if self.code == 13 && url.contains("1234567") {
                return Ok("{}".into());
            }
            let mut item = json!({"id":3751810,"appid":3751810,"success":1,"visible":true,"type":0,"item_type":0,"is_free":true,"name":"CyberArena"});
            match self.code {
                1 => item["visible"] = json!(false),
                2 => item["type"] = json!(4),
                3 => item["is_free_temporarily"] = json!(true),
                4 => {
                    item["is_free"] = json!(false);
                    item["best_purchase_option"] = json!({"final_price_in_cents":9900});
                }
                5 => item["purchase_options"] = json!([{"is_free_to_keep":true}]),
                6 => item["is_free"] = json!(null),
                _ => {}
            }
            return Ok(json!({"response":{"store_items":[item]}}).to_string());
        }
        assert!(url.contains("ISteamNews/GetNewsForApp/v2/?appid=3751810"));
        if self.code == 10 {
            return Err(PageFetchError::Timeout("offline".into()));
        }
        if self.code == 11 {
            return Ok(json!({"appnews":{"appid":3751810,"newsitems":[]}}).to_string());
        }
        let mut posts = vec![
            json!({"appid":3751810,"feedname":FEED,"gid":GID,"date":NOW-100,
            "title":"The Future of CyberArena","contents":"I’m tentatively planning to make CyberArena a paid game on December 29, 2026."}),
        ];
        if self.code == 7 {
            posts.push(
                json!({"appid":3751810,"feedname":FEED,"gid":"99","date":NOW-10,"title":"Notice",
                "contents":"The game will remain free."}),
            );
        }
        Ok(json!({"appnews":{"appid":3751810,"newsitems":posts}}).to_string())
    }
}

#[tokio::test]
async fn bounded_backfill_survives_restart_and_prefers_fresh_news() {
    let f = Fake::new(0);
    let mut state = Progress::default();
    state.prepare(NOW, NOW - WEEK, false);
    let mut n = 0;
    state.read(&f, NOW, &mut n).await.unwrap();
    assert_eq!(n, 10);
    assert_eq!(state.pending.len(), 1);
    let checkpoint = state.gaps[0].before;
    let mut restored: Progress =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    restored.prepare(NOW + 120, NOW + 120 - WEEK, false);
    assert_eq!(restored.gaps[0].before, NOW + 121);
    assert_eq!(restored.gaps[1].before, checkpoint);
    assert_eq!(restored.gaps[1].after, NOW + 120 - WEEK);
    restored.prepare(NOW + 150, NOW + 150 - WEEK, true);
    let mut n = 0;
    restored.read(&f, NOW + 150, &mut n).await.unwrap();
    assert_eq!(n, 10);
    assert_eq!(restored.gaps.len(), 1);
    assert!(restored.gaps[0].before < checkpoint);
    let cursor = restored.gaps[0].before;
    assert!(
        restored
            .read(&Fake::new(9), NOW + 150, &mut 0)
            .await
            .is_err()
    );
    assert_eq!(restored.gaps[0].before, cursor);
}

async fn inspect(code: u8, since: i64, now: i64, open: &[SteamNewsUpdate]) -> Vec<SteamNewsUpdate> {
    let f = Fake::new(code);
    let ctx = Context {
        pages: &f,
        country: "RU",
        catalog: &SteamCatalog::default(),
        now: OffsetDateTime::from_unix_timestamp(now).unwrap(),
        since,
    };
    let mut state = Progress::default();
    state.prepare(now, since, false);
    state.read(&f, now, &mut 0).await.unwrap();
    let mut updates = vec![];
    let result = ctx
        .verify_queue(&mut state, open, false, &mut updates)
        .await;
    assert_eq!(result.is_err(), code == 10);
    assert_eq!(!state.pending.is_empty(), code == 10);
    updates
}

#[tokio::test]
async fn only_current_free_base_game_and_dated_post_after_enable() {
    let first = inspect(0, NOW - 3600, NOW, &[]).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].details.status, SteamNewsStatus::Planned);
    assert!(first[0].details.tentative);
    assert_eq!(first[0].details.date, "2026-12-29");
    for code in [1, 2, 3, 4, 5, 6, 10] {
        assert!(
            inspect(code, NOW - 3600, NOW, &[]).await.is_empty(),
            "{code}"
        );
    }
    assert!(inspect(0, NOW - 50, NOW, &[]).await.is_empty());
    assert_eq!(
        inspect(4, NOW - 1000, NOW, &first).await[0].details.status,
        SteamNewsStatus::Paid
    );
    let cancelled = inspect(7, NOW - 1000, NOW, &first).await;
    assert_eq!(cancelled[0].details.status, SteamNewsStatus::Cancelled);
    assert!(cancelled[0].details.announcement_url.ends_with("/99"));
    assert_eq!(
        inspect(0, NOW - 1000, NOW + 2 * 86400, &[]).await[0]
            .details
            .status,
        SteamNewsStatus::Overdue
    );
}

#[tokio::test]
async fn malformed_game_does_not_stop_the_rest_of_the_batch() {
    let f = Fake::new(13);
    let mut state = Progress::default();
    let ctx = Context {
        pages: &f,
        country: "RU",
        catalog: &SteamCatalog::default(),
        now: OffsetDateTime::from_unix_timestamp(NOW).unwrap(),
        since: NOW - 3600,
    };
    state.prepare(NOW, ctx.since, false);
    state.pending.push_back(Candidate {
        app: 1234567,
        gid: "77".into(),
        discovered: NOW,
        misses: 0,
    });
    let mut updates = vec![];
    let (issue, resume) = ctx
        .scan_batch(&mut state, &[], false, &mut updates, &mut 0)
        .await;
    assert!(matches!(
        issue.unwrap().reason,
        SourceFailureReason::InvalidFeed
    ));
    assert!(resume);
    assert_eq!(updates.len(), 1);
    assert_eq!(state.delayed[0].app, 1234567);
    assert!(state.pending.is_empty());
}

#[tokio::test]
async fn bad_archive_page_does_not_block_a_fresh_post_or_periodic_rechecks() {
    let f = Fake::new(12);
    let mut state = Progress::default();
    let mut open = Vec::new();
    for now in [NOW, NOW + 300] {
        let ctx = Context {
            pages: &f,
            country: "RU",
            catalog: &SteamCatalog::default(),
            now: OffsetDateTime::from_unix_timestamp(now).unwrap(),
            since: NOW - 3600,
        };
        state.prepare(now, ctx.since, false);
        let mut updates = vec![];
        let (issue, resume) = ctx
            .scan_batch(&mut state, &open, false, &mut updates, &mut 0)
            .await;
        assert!(matches!(
            issue.unwrap().reason,
            SourceFailureReason::InvalidFeed
        ));
        assert!(!resume);
        assert_eq!(updates.len(), 1);
        assert_eq!(state.gaps.front().unwrap().before, NOW - 99);
        open = updates;
    }
}

#[tokio::test]
async fn api_lag_retries_on_the_next_regular_check() {
    let mut state = Progress::default();
    let f = Fake::new(11);
    state.prepare(NOW, NOW - 3600, false);
    state.read(&f, NOW, &mut 0).await.unwrap();
    let ctx = Context {
        pages: &f,
        country: "RU",
        catalog: &SteamCatalog::default(),
        now: OffsetDateTime::from_unix_timestamp(NOW).unwrap(),
        since: NOW - 3600,
    };
    let mut updates = vec![];
    ctx.verify_queue(&mut state, &[], false, &mut updates)
        .await
        .unwrap();
    assert!(updates.is_empty() && state.seen.is_empty());
    state.prepare(NOW + 30, NOW - 3600, true);
    assert!(state.pending.is_empty());
    state.prepare(NOW + 3600, NOW - 3600, false);
    let healthy = Fake::new(0);
    Context {
        pages: &healthy,
        ..ctx
    }
    .verify_queue(&mut state, &[], false, &mut updates)
    .await
    .unwrap();
    assert_eq!(updates.len(), 1);
}

#[test]
fn archive_wakeup_does_not_shift_fresh_schedule() {
    use crate::coordinator::Coordinator;
    use std::time::{Duration, Instant};
    let mut prefs = AppSettings {
        steam_news_enabled: true,
        steam_country: Some("RU".into()),
        ..Default::default()
    };
    let now = Instant::now();
    let mut c = Coordinator::new(&prefs, vec![], true, now);
    for launch in c.start(false, now).1 {
        c.finish(launch.token, None, 0, 0, now);
    }
    c.resume_archive(now);
    let next = now + Duration::from_secs(30);
    assert_eq!(c.next_deadline(), Some(next));
    let launch = c.start(false, next).1.pop().unwrap();
    assert!(launch.token.archive);
    c.finish(launch.token, None, 0, 0, next);
    assert_eq!(c.next_deadline(), Some(now + Duration::from_secs(3600)));
    c.resume_archive(next);
    let launch = c
        .start(false, next + Duration::from_secs(30))
        .1
        .pop()
        .unwrap();
    prefs.steam_country = Some("JP".into());
    c.reconfigure(&prefs, true, next + Duration::from_secs(31));
    assert!(!c.accepts(launch.token));
    prefs.steam_notifications_enabled = false;
    c.reconfigure(&prefs, true, next + Duration::from_secs(32));
    assert!(!c.start(true, next).0.started_sources.contains(&SOURCE));
}

/// Live smoke test of both Steam formats. The catalog is deliberately checked
/// separately: the game may already have gone paid when this is run.
#[tokio::test]
#[ignore = "reads the public Steam News archive and Russian store"]
async fn public_archive_and_regional_catalog() {
    let pages = http::ClientPages::new(20).unwrap();
    let catalog = SteamCatalog::default();
    let mut failures = vec![];
    for (app, gid, before, title, expected) in [
        (3751810, GID, 1797934877, "CyberArena", "2026-12-29"),
        (
            5016420,
            "1852363463741044",
            1797678629,
            "The Witch Trials EP1 The Abyss Gazer",
            "2026-12-29",
        ),
        (
            2585860,
            "1851729137117601",
            1796963921,
            "Ruins To Fortress",
            "2026-12-14",
        ),
        (
            4901850,
            "1849827110425517",
            1795026497,
            "I Missed the Apocalypse",
            "2027-01-12",
        ),
        (
            4145110,
            "1850460852993447",
            1795883434,
            "等一个蛋 / Waiting for an Egg",
            "2026-12-07",
        ),
    ] {
        let html = pages
            .get_text(&format!(
                "https://store.steampowered.com/news/posts/?feed={FEED}&enddate={before}"
            ))
            .await
            .unwrap();
        let data = parse_page(&html, before).unwrap();
        let found = data
            .candidates
            .iter()
            .any(|a| a.app_id == app && a.gid == gid);
        let news=pages.get_text(&format!("https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid={app}&count=40&maxlength=0&feeds={FEED}")).await.unwrap();
        let game = catalog.news_game(&pages, "RU", app).await.unwrap();
        let current = if let NewsGame::Free(current) = &game {
            current.as_str()
        } else {
            title
        };
        let verdict = verify(&news, app, gid, current).unwrap();
        println!("app={app} feed={found} store={game:?} verdict={verdict:?}");
        if !found || !matches!(verdict,Verdict::Transition{date,..} if date==expected) {
            failures.push(app);
        }
    }
    assert!(failures.is_empty(), "unrecognized app IDs {failures:?}");
}
