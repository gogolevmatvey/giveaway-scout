use super::*;
use serde_json::{Value, json};

const PUBLISHED: i64 = 1795883432; // 28 November 2026 UTC
const GID: &str = "1850460852993447";
const NEXT_GID: &str = "1850460853001599";

fn page(title: &str, body: &str) -> String {
    format!(
        r#"<div id="post_{GID}">
    <div class="newsPostBlock steam_community_announcements">
    <img class="capsule" src="https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/4145110/abc/capsule_184x69.jpg">
    <div class="headline"><div class="posttitle"><a href="https://steamstore-a.akamaihd.net/news/externalpost/steam_community_announcements/{GID}">{title}</a></div></div>
    <div class="body">{body}</div></div></div>
    <a id="more_posts_url" href="https://store.steampowered.com/news/posts/?feed=steam_community_announcements&amp;enddate=1795883310">...</a>"#
    )
}

fn post(id: &str, date: i64, text: &str) -> Value {
    json!({"appid":4145110,"feedname":FEED,"gid":id,"date":date,"title":"Announcement","contents":text})
}

fn reply(posts: &[Value]) -> String {
    json!({"appnews":{"appid":4145110,"newsitems":posts}}).to_string()
}

fn check(name: &str, text: &str) -> Verdict {
    verify(&reply(&[post(GID, PUBLISHED, text)]), 4145110, GID, name).unwrap()
}

fn expected(date: &str, at: Option<&str>, tentative: bool) -> Verdict {
    Verdict::Transition {
        gid: GID.into(),
        published: PUBLISHED,
        date: date.into(),
        at_utc: at.map(String::from),
        tentative,
    }
}

#[test]
fn feed_extracts_only_trusted_ids_and_reads_body() {
    let sample = page(
        "Egg v2",
        "<p>We will change from <b>free to paid</b> on December 7.</p>",
    );
    let found = parse_page(&sample, PUBLISHED + 1).unwrap();
    assert_eq!(found.next, 1795883310);
    assert_eq!(
        found.candidates,
        [Announcement {
            app_id: 4145110,
            gid: GID.into()
        }]
    );
    assert!(
        parse_page(
            &page("Update", "A free cosmetic and a paid DLC."),
            PUBLISHED
        )
        .unwrap()
        .candidates
        .is_empty()
    );
    assert!(parse_page(&sample, found.next).is_err());
    for corrupt in [
        sample.replace("store.steampowered.com", "store.steampowered.com.example"),
        sample.replace("enddate=", "enddate=8&amp;enddate="),
        sample.replace("post_185", "post_187"),
        sample.replace("shared.fastly.steamstatic.com", "not-steamstatic.com"),
        sample.replace("steamstore-a.akamaihd.net", "notsteam.example"),
        sample.replace("class=\"body\"", "class=\"unknown\""),
    ] {
        assert!(parse_page(&corrupt, PUBLISHED).is_err());
    }
    assert!(parse_page("<html><title>Error</title></html>", PUBLISHED).is_err());
}

#[test]
fn a_link_in_the_body_cannot_supply_an_app_id() {
    let plain = page("Regular update", "Hello");
    let fake = page(
        "Going paid on December 7",
        r#"<img class="capsule" src="https://shared.fastly.steamstatic.com/steam/apps/5/img.jpg">"#,
    )
    .replacen("class=\"capsule\"", "class=\"missing\"", 1)
    .replace(GID, NEXT_GID);
    let joined = format!("{}{}", fake.split("<a id=").next().unwrap(), plain);
    assert!(
        parse_page(&joined, PUBLISHED)
            .unwrap()
            .candidates
            .is_empty()
    );
}

#[test]
fn authenticates_app_and_post_before_applying_a_newer_revision() {
    let p = post(GID, PUBLISHED, "The game goes paid on December 7.");
    let data = reply(std::slice::from_ref(&p));
    assert!(verify(&data, 23, GID, "Egg").is_err());
    assert!(verify(&data.replace(FEED, "third_party"), 4145110, GID, "Egg").is_err());
    assert_eq!(
        verify(&data, 4145110, NEXT_GID, "Egg"),
        Ok(Verdict::Missing)
    );
    assert!(verify(&reply(&[p.clone(), p.clone()]), 4145110, GID, "Egg").is_err());
    for (newer, result) in [
        (
            "Free-to-paid transition cancelled.",
            Verdict::Cancelled {
                gid: NEXT_GID.into(),
                published: PUBLISHED + 10,
            },
        ),
        (
            "Free-to-paid transition postponed indefinitely.",
            Verdict::Undated {
                gid: NEXT_GID.into(),
                published: PUBLISHED + 10,
            },
        ),
        (
            "Just an update. A new level arrives December 15.",
            expected("2026-12-07", None, false),
        ),
        (
            "Egg goes paid on December 19.",
            Verdict::Transition {
                gid: NEXT_GID.into(),
                published: PUBLISHED + 10,
                date: "2026-12-19".into(),
                at_utc: None,
                tentative: false,
            },
        ),
    ] {
        let data = reply(&[p.clone(), post(NEXT_GID, PUBLISHED + 10, newer)]);
        assert_eq!(
            verify(&data, 4145110, GID, "Egg").unwrap(),
            result,
            "{newer}"
        );
    }
}

#[test]
fn an_authenticated_decision_can_leave_the_recent_api_window() {
    let data = reply(&[
        post(NEXT_GID, PUBLISHED + 10, "The game will remain free."),
        post("123", PUBLISHED + 20, "Patch 1.1"),
    ]);
    assert_eq!(verify(&data, 4145110, GID, "Egg"), Ok(Verdict::Missing));
    assert_eq!(
        verify_known(&data, 4145110, GID, "Egg", PUBLISHED),
        Ok(Verdict::Cancelled {
            gid: NEXT_GID.into(),
            published: PUBLISHED + 10,
        })
    );
    assert_eq!(
        verify_known(&data, 4145110, GID, "Egg", PUBLISHED + 11),
        Ok(Verdict::Unknown)
    );
    assert_eq!(
        verify_known(&reply(&[]), 4145110, GID, "Egg", PUBLISHED),
        Ok(Verdict::Unknown)
    );
    assert!(verify_known(&data, 23, GID, "Egg", PUBLISHED).is_err());
    assert!(verify_known(&data, 4145110, GID, "Egg", 0).is_err());
}

#[test]
fn revisions_must_refer_to_the_same_game() {
    for text in [
        "Our other game's free-to-paid transition is cancelled.",
        "Crinimal Land's paid transition was postponed.",
        "Crinimal Land will remain free.",
        "The game will remain free until December 7.",
        "The DLC will remain free.",
        "Egg DLC free-to-paid transition cancelled.",
    ] {
        assert_eq!(check("Egg", text), Verdict::Unknown, "{text}");
    }
    for text in [
        "The game will remain free.",
        "Egg will not go paid.",
        "We have cancelled our switch to paid.",
        "The free-to-paid transition has been cancelled.",
    ] {
        assert_eq!(
            check("Egg", text),
            Verdict::Cancelled {
                gid: GID.into(),
                published: PUBLISHED,
            },
            "{text}"
        );
    }
}

#[test]
fn matches_calendar_days_without_guessing_an_instant() {
    for (game, text, date, tentative) in [
        (
            "CyberArena",
            "I’m tentatively planning to make CyberArena a paid game on December 29, 2026.",
            "2026-12-29",
            true,
        ),
        (
            "Ruins To Fortress",
            "Version 1.0 drops 15 December – grab it before it goes paid. On 14 December Ruins To Fortress goes from free to paid.",
            "2026-12-14",
            false,
        ),
        (
            "Ruins To Fortress",
            "Free until 13 December 2026. On 14 December Steam switches Ruins to Fortress to paid, and 1.0 follows on 15 December.",
            "2026-12-14",
            false,
        ),
        (
            "I Missed the Apocalypse",
            "On January 12th, 2027, the first game changes from free to 4.99 EUR.",
            "2027-01-12",
            false,
        ),
        (
            "Farmer Pug Dash",
            "Farmer Pug Dash is going paid on December 24th 2026.",
            "2026-12-24",
            false,
        ),
        (
            "HideNProp",
            "Starting December 19, HideNProp will become a paid game.",
            "2026-12-19",
            false,
        ),
        (
            "Egg",
            "The game goes paid on December 7, 10:00 AM.",
            "2026-12-07",
            false,
        ),
        (
            "Egg",
            "The game goes paid on January 4.",
            "2027-01-04",
            false,
        ),
    ] {
        assert_eq!(check(game, text), expected(date, None, tentative), "{text}");
    }
}

#[test]
fn known_zones_and_revised_dates() {
    for (text, date, utc) in [
        (
            "The game is scheduled to transition from free to paid on December 29, 2026, at 10:00 AM PST.",
            "2026-12-29",
            "2026-12-29T18:00:00Z",
        ),
        (
            "Egg V2 Free-to-Paid Schedule Update | Switching Mon, Dec 7 @ 8:00 AM PST. Originally planned for December 12.",
            "2026-12-07",
            "2026-12-07T16:00:00Z",
        ),
        (
            "[p]Egg will become a paid game on December 7 at 1:15 AM UTC+03:00.[/p]",
            "2026-12-07",
            "2026-12-06T22:15:00Z",
        ),
    ] {
        assert_eq!(
            check("Egg", text),
            expected(date, Some(utc), false),
            "{text}"
        );
    }
}

#[test]
fn localized_announcement_text_when_provided_by_steam() {
    for text in [
        "14 декабря Ruins To Fortress станет платной.",
        "12 月 14 日起，Ruins To Fortress 将从免费转为付费。",
        "12月14日、Ruins To Fortressは無料から有料になります。",
        "12월 14일, Ruins To Fortress는 무료에서 유료로 바뀝니다.",
    ] {
        assert!(
            !parse_page(&page("1.0", text), PUBLISHED)
                .unwrap()
                .candidates
                .is_empty()
        );
        assert_eq!(
            check("Ruins To Fortress", text),
            expected("2026-12-14", None, false),
            "{text}"
        );
    }
}

#[test]
fn insufficient_and_conflicting_evidence_does_not_notify() {
    for (game, text) in [
        (
            "Crinimal Land",
            "After December 31 I will try to turn Crinimal Land into a paid game.",
        ),
        (
            "Crinimal Land",
            "Crinimal Land should turn into a paid game in a few days.",
        ),
        ("RAT MEMORY", "Crinimal Land goes paid on December 31."),
        (
            "RAT MEMORY",
            "Other Game goes from free to paid on December 31.",
        ),
        ("Egg", "Egg DLC goes paid on December 31."),
        ("Egg", "Egg will be removed from Steam on December 7."),
        (
            "Egg",
            "Egg goes paid on December 7. Egg goes paid on December 12.",
        ),
        ("Egg", "Egg switched from free to paid on December 7."),
        ("Egg", "Egg goes paid on February 30."),
        (
            "Egg",
            "Free weekend starting December 7. DLC is going paid on December 10.",
        ),
        ("Egg", "Egg goes paid on 12/07/2026."),
        ("Egg", "The survey about going paid closes on January 9."),
        ("Egg", "Egg goes paid after December 7."),
        (
            "Egg",
            "The next update is planned for December 7. Egg is going paid.",
        ),
        (
            "Ruins To Fortress",
            "Ruins To Fortress 1.0 drops 15 December – grab it free before it goes paid",
        ),
        (
            "Ruins To Fortress",
            "12月15日リリース――有料化の前に無料でゲットしよう",
        ),
        (
            "Ruins To Fortress",
            "Ruins To Fortress останется бесплатной после 15 декабря.",
        ),
        (
            "Ruins To Fortress",
            "Ruins To Fortress不会转为付费。12月15日推出。",
        ),
        (
            "Ruins To Fortress",
            "12월 15일 출시 – 유료 전환 전에 무료로 받아 가세요",
        ),
    ] {
        assert_eq!(check(game, text), Verdict::Unknown, "{text}");
    }
}

#[test]
fn additional_api_examples_use_their_own_publication_year_and_game() {
    // Regression examples shortened from developer announcements.
    for (app, gid, published, game, text, date, tentative) in [
        (
            2989720,
            "1849458702689414",
            1794833520,
            "Item Tower",
            "Item Tower will change from free to paid on November 24, 2026, subject to Valve's approval.",
            "2026-11-24",
            true,
        ),
        (
            4319430,
            "1844751498235227",
            1790708831,
            "JAYWALK: An Endless Arcade Hopper Game",
            "JAYWALK Is Moving From Free to Paid on October 13",
            "2026-10-13",
            false,
        ),
        (
            3594170,
            "1845383656377048",
            1790763651,
            "Endor Awakens: Roguelike DRPG",
            "Endor Awakens is becoming a paid game on October 8",
            "2026-10-08",
            false,
        ),
    ] {
        let mut item = post(gid, published, text);
        item["appid"] = json!(app);
        let data = json!({"appnews":{"appid":app,"newsitems":[item]}}).to_string();
        assert_eq!(
            verify(&data, app, gid, game),
            Ok(Verdict::Transition {
                gid: gid.to_owned(),
                published,
                date: date.to_owned(),
                at_utc: None,
                tentative
            }),
            "{game}"
        );
    }
    for (game, text) in [
        ("Wartime Glory", "Change from Free to Play to Paid"),
        (
            "Magic Madness VR",
            "Magic Madness VR will transition from free Early Access to a paid title with the upcoming release.",
        ),
        (
            "Hyper Hitmans",
            "One week from now, Hyper Hitmans will move from Free to Play to a premium game.",
        ),
    ] {
        assert_eq!(check(game, text), Verdict::Unknown);
    }
}

#[test]
fn independent_archive_fragments_do_not_invent_a_calendar_day() {
    // Separate 2024–26 examples checked after the phrase rules were written.
    for (app, gid, published, game, text) in [
        (
            3261010,
            "1783238125178368",
            1731500379,
            "East Trade Tycoon: Inheritance",
            "I will apply to Steam to change the game from free to paid in 7 days.",
        ),
        (
            1970590,
            "1798454487626790",
            1746165312,
            "Fearless Rider",
            "Fearless Rider Will Be Moving from Free to Paid",
        ),
        (
            3435450,
            "1808061939347491",
            1755194224,
            "Hardest",
            "Hardest will become a Paid Game! It has to be tested by 12 players on 14 consecutive days.",
        ),
        (
            3192880,
            "1834602721200419",
            1780962326,
            "Nettle",
            "The next update is scheduled to release sometime in September of this year.",
        ),
        (
            2179490,
            "1794102528103489",
            1741946946,
            "Ravenous Horde",
            "May 9th marks the day the Demo will be released!",
        ),
    ] {
        let mut item = post(gid, published, text);
        item["appid"] = json!(app);
        let data = json!({"appnews":{"appid":app,"newsitems":[item]}}).to_string();
        assert_eq!(
            verify(&data, app, gid, game),
            Ok(Verdict::Unknown),
            "{game}"
        );
    }
}
