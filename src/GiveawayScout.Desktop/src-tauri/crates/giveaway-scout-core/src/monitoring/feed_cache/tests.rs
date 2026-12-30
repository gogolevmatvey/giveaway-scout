use super::*;
use crate::{
    AppSettings, Database, InitialSyncMode, SourceFailureReason,
    monitoring::{
        apply_source_check,
        tests::{local_fetcher, local_server, request_with_headers},
    },
};
use GiveawaySource::{FreeSteamKeys, GamerPower};
use std::{io::Write, thread::JoinHandle};

const MODIFIED: &str = "Last-Modified: Sun, 06 Nov 1994 08:49:37 GMT\r\n";
const TAG: &str = "ETag: W/\"version-1\"\r\n";
const GAME: &str = r#"[{"id":7,"type":"Game","title":"One","status":"Active","platforms":"PC, Steam","open_giveaway_url":"https://www.gamerpower.com/open/one","giveaway_url":"https://example.org/one"}]"#;
const UNCHANGED: (&str, &str, &str) = ("304 Not Modified", "", "");

fn responses(
    rows: Vec<(&str, &str, &str)>,
) -> (String, JoinHandle<()>, std::sync::mpsc::Receiver<String>) {
    let (send, received) = std::sync::mpsc::channel();
    let replies: Vec<_> = rows.into_iter().map(|(status, headers, body)| {
        format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{body}",body.len())
    }).collect();
    let (url, server) = local_server(move |listener| {
        for reply in replies {
            let (mut socket, request) = request_with_headers(&listener);
            send.send(request.to_lowercase()).unwrap();
            socket.write_all(reply.as_bytes()).unwrap();
        }
    });
    (url, server, received)
}

#[tokio::test]
async fn changed_feed_replaces_only_after_parse_and_acceptance() {
    let both = format!("{TAG}{MODIFIED}");
    let repost = GAME.replace("One", "Two").replace("\"id\":7", "\"id\":8");
    let other = repost
        .replace("/open/one", "/open/three")
        .replace("\"id\":8", "\"id\":9");
    let (url, server, headers) = responses(vec![
        ("200 OK", &both, GAME),
        UNCHANGED,
        ("200 OK", "ETag: \"corrupt\"\r\n", "{"),
        ("200 OK", "ETag: \"cancelled\"\r\n", "[]"),
        UNCHANGED,
        ("200 OK", MODIFIED, &repost),
        UNCHANGED,
        ("200 OK", MODIFIED, &other),
    ]);
    let client = local_fetcher(Duration::from_secs(2));
    let cache = FeedCache::default();
    let mut db = Database::open_in_memory().unwrap();
    db.update_settings(&AppSettings {
        gamer_power_enabled: true,
        initial_sync_mode: Some(InitialSyncMode::NotifyCurrent),
        ..Default::default()
    })
    .unwrap();
    for index in 0..8 {
        let (mut result, update) = cache
            .poll(&client, GamerPower, false, false, Some(&url))
            .await;
        let request = headers.recv().unwrap();
        assert_eq!(
            request.contains("if-none-match: w/\"version-1\""),
            (1..=5).contains(&index)
        );
        assert_eq!(
            request.contains("if-modified-since: sun, 06 nov 1994"),
            index >= 6
        );
        if index == 2 {
            assert_eq!(result.failures[0].reason, SourceFailureReason::InvalidFeed);
            assert!(!update.full());
        } else if index == 3 {
            // A cancelled worker must never alter another worker's snapshot.
            continue;
        } else {
            assert_eq!(result.items[0].title, if index < 5 { "One" } else { "Two" });
            assert_eq!(update.bytes == 0, matches!(index, 1 | 4 | 6));
            let discovered = apply_source_check(&mut db, result.clone()).unwrap();
            // A new post for the same claim URL is still the old giveaway.
            assert_eq!(
                discovered.new_items.len(),
                usize::from(index == 0 || index == 7),
                "unexpected discovery for response {index}"
            );
            result.items.clear(); // downstream filtering must not edit the cached list
        }
        cache.accept(update);
    }
    server.join().unwrap();
    assert_eq!(db.notifications().unwrap().len(), 2);
}

#[tokio::test]
async fn games_and_dlc_are_independent_and_manual_daily_and_reset_force_full_reads() {
    let full = ("200 OK", MODIFIED, GAME);
    let (url, server, headers) = responses(vec![
        full,
        ("200 OK", TAG, "[]"),
        UNCHANGED,
        ("503 Service Unavailable", "", ""),
        UNCHANGED,
        full,
        full,
        full,
        full,
    ]);
    let client = local_fetcher(Duration::from_secs(2));
    let cache = FeedCache::default();
    for index in 0..9 {
        if index == 6 {
            let mut snapshots = cache.0.lock().unwrap();
            Arc::get_mut(snapshots.get_mut(FREE_STEAM_KEYS_FEED_URL).unwrap())
                .unwrap()
                .downloaded -= MAX_AGE;
        }
        if index == 7 {
            cache.clear();
        }
        let dlc = matches!(index, 1 | 3 | 4);
        let (result, update) = cache
            .poll(
                &client,
                if index == 8 {
                    GamerPower
                } else {
                    FreeSteamKeys
                },
                dlc,
                index == 5,
                Some(&url),
            )
            .await;
        let request = headers.recv().unwrap();
        assert_eq!(request.contains("if-modified-since:"), index == 2);
        assert_eq!(request.contains("if-none-match:"), matches!(index, 3 | 4));
        if index == 3 {
            assert_eq!(
                result.failures[0].reason,
                SourceFailureReason::DlcFeedUnavailable
            );
        } else {
            assert!(result.failures.is_empty());
            assert_eq!(result.items.len(), usize::from(!dlc));
        }
        cache.accept(update);
    }
    server.join().unwrap();
}

#[tokio::test]
async fn invalid_validators_missing_snapshot_and_redirects_cannot_replay_stale_items() {
    let (url, server, headers) = responses(vec![
        UNCHANGED,
        ("200 OK", TAG, GAME),
        ("302 Found", "Location: /changed\r\n", ""),
        UNCHANGED,
        ("200 OK", "ETag: *\r\n", "[]"),
        (
            "200 OK",
            "Cache-Control: no-store\r\nETag: \"test\"\r\n",
            GAME,
        ),
        ("200 OK", "", GAME),
        UNCHANGED,
        UNCHANGED,
    ]);
    let client = local_fetcher(Duration::from_secs(2));
    let cache = FeedCache::default();
    for index in 0..5 {
        let (result, update) = cache
            .poll(&client, FreeSteamKeys, false, false, Some(&url))
            .await;
        if index == 4 {
            assert_eq!(
                result.failures[0].reason,
                SourceFailureReason::Http { status: 304 }
            );
        } else {
            assert!(result.failures.is_empty());
            assert_eq!(result.items.len(), usize::from(index != 1));
        }
        cache.accept(update);
    }
    server.join().unwrap();
    let requests: Vec<_> = headers.try_iter().collect();
    assert!(requests[2].contains("if-none-match:"));
    assert!(requests[4..].iter().all(|r| !r.contains("if-none-match:")));
}

fn retained_bytes(cache: &FeedCache) -> usize {
    cache
        .0
        .lock()
        .unwrap()
        .values()
        .map(|s| {
            let validator = match &s.validator {
                Validator::Tag(v) | Validator::Modified(v) => v.len(),
            };
            size_of::<Snapshot>()
                + validator
                + s.items.capacity() * size_of::<GiveawayItem>()
                + s.items
                    .iter()
                    .map(|i| {
                        i.source_id.capacity()
                            + i.url.capacity()
                            + i.title.capacity()
                            + i.details.as_ref().map_or(0, String::capacity)
                    })
                    .sum::<usize>()
        })
        .sum()
}

#[tokio::test]
#[ignore = "Measure an identical list with and without a cached snapshot"]
async fn compare_fixed_feed_transfers() {
    const RUNS: usize = 20;
    let rows = (1..=100)
        .map(|id| {
            GAME[1..GAME.len() - 1]
                .replace("\"id\":7", &format!("\"id\":{id}"))
                .replace("/one", &format!("/item-{id}"))
        })
        .collect::<Vec<_>>()
        .join(",");
    let text = format!("[{rows}]");
    let expected = parse_free_steam_keys(&text).unwrap();
    assert_eq!(expected.len(), 100);
    let full = ("200 OK", TAG, text.as_str());
    let (url, server, headers) = responses(
        std::iter::once(full)
            .chain([full, UNCHANGED].into_iter().cycle().take(RUNS * 2))
            .collect(),
    );
    let client = local_fetcher(Duration::from_secs(3));
    let cache = FeedCache::default();
    let (_, first) = cache
        .poll(&client, FreeSteamKeys, false, false, Some(&url))
        .await;
    cache.accept(first);
    let mut baseline = Vec::new();
    let mut optimized = Vec::new();
    for _ in 0..RUNS {
        let start = Instant::now();
        let page = client.get_http_text(&url).await.unwrap();
        let items = parse_free_steam_keys(&page).unwrap();
        baseline.push(start.elapsed());
        assert_eq!(items, expected);
        let start = Instant::now();
        let (feed, update) = cache
            .poll(&client, FreeSteamKeys, false, false, Some(&url))
            .await;
        optimized.push(start.elapsed());
        assert_eq!(update.not_modified, 1);
        assert_eq!(update.bytes, 0);
        assert_eq!(feed.items, expected);
        cache.accept(update);
    }
    server.join().unwrap();
    assert_eq!(
        headers
            .try_iter()
            .filter(|h| h.contains("if-none-match:"))
            .count(),
        RUNS
    );
    baseline.sort();
    optimized.sort();
    println!(
        "fixed: runs={RUNS} items=100 bytes={} -> 0 median_us={} -> {} retained_snapshot_bytes=0 -> {}",
        text.len(),
        baseline[RUNS / 2].as_micros(),
        optimized[RUNS / 2].as_micros(),
        retained_bytes(&cache)
    );
}

#[tokio::test]
#[ignore = "Compare real public feed downloads; requires network"]
async fn compare_live_feed_transfers() {
    use crate::PageFetcher;
    let client = HttpPageFetcher::with_policy(18, 0).unwrap();
    let cache = FeedCache::default();
    let feeds = [
        (FreeSteamKeys, false),
        (FreeSteamKeys, true),
        (GamerPower, false),
        (GamerPower, true),
    ];
    for phase in [
        "cold",
        "uncached",
        "warmup",
        "conditional",
        "uncached",
        "conditional",
    ] {
        let mut bytes = 0;
        let mut count = 0;
        let mut elapsed = Duration::ZERO;
        let mut reused = 0;
        for (source, dlc) in feeds {
            let started = Instant::now();
            if matches!(phase, "uncached" | "cold") {
                let (url, parser) = endpoint(source, dlc).unwrap();
                let text = client.get_text(url).await.unwrap();
                bytes += text.len();
                count += parser(&text).unwrap().len();
            } else {
                let (result, update) = cache.check(&client, source, dlc, false).await;
                assert!(result.failures.is_empty(), "{:?}", result.failures);
                bytes += update.bytes;
                reused += update.not_modified;
                count += result.items.len();
                cache.accept(update);
            }
            elapsed += started.elapsed();
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        println!(
            "{phase}: items={count} feed_bytes={bytes} reused={reused} elapsed_ms={} retained_snapshot_bytes={}",
            elapsed.as_millis(),
            retained_bytes(&cache)
        );
    }
}
