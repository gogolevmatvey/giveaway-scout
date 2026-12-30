//! Steam developer announcements. The public feed is a discovery hint only.
//! A candidate must reappear in GetNewsForApp under the same app and GID.
mod dates;
mod language;
#[cfg(test)]
mod tests;

use std::{collections::HashSet, sync::LazyLock};

use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use url::Url;

const FEED: &str = "steam_community_announcements";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Announcement {
    pub app_id: u32,
    pub gid: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Page {
    pub candidates: Vec<Announcement>,
    pub next: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    Transition {
        gid: String,
        published: i64,
        /// Calendar date as announced, without inventing a time or offset.
        date: String,
        at_utc: Option<String>,
        tentative: bool,
    },
    Cancelled {
        gid: String,
        published: i64,
    },
    Undated {
        gid: String,
        published: i64,
    },
    /// Discovery only. Steam's API may not have indexed the feed post yet.
    Missing,
    Unknown,
}

static POSTS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.newsPostBlock.steam_community_announcements").unwrap());
static HEADLINE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(".posttitle a[href]").unwrap());
static NEXT: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a#more_posts_url").unwrap());

fn secure_url(s: &str) -> Option<Url> {
    let url = Url::parse(s).ok()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn cursor(link: ElementRef<'_>, before: i64) -> Option<i64> {
    let url = secure_url(link.attr("href")?)?;
    if url.host_str()? != "store.steampowered.com" || url.path() != "/news/posts/" {
        return None;
    }
    let mut feed = None;
    let mut end = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "feed" if feed.is_none() => feed = Some(value),
            "enddate" if end.is_none() => end = Some(value.parse::<i64>().ok()?),
            "feed" | "enddate" => return None,
            _ => {}
        }
    }
    end.filter(|n| feed.as_deref() == Some(FEED) && (1..before).contains(n))
}

fn capsule_app(image: ElementRef<'_>) -> Option<u32> {
    let src = secure_url(image.attr("src")?)?;
    if !src.host_str()?.ends_with(".steamstatic.com") {
        return None;
    }
    let app = src
        .path()
        .strip_prefix("/store_item_assets/steam/apps/")
        .or_else(|| src.path().strip_prefix("/steam/apps/"))?
        .split_once('/')?
        .0;
    app.parse().ok().filter(|&id| id > 0)
}

fn child<'a>(post: ElementRef<'a>, class: &str) -> Option<ElementRef<'a>> {
    post.child_elements()
        .find(|e| e.value().classes().any(|c| c == class))
}

fn valid_gid(value: &str) -> bool {
    value.bytes().all(|c| c.is_ascii_digit())
        && !value.starts_with('0')
        && value.parse::<u64>().is_ok()
}

/// Never follow a URL supplied by the page. Return just a backwards cursor
/// and numeric identifiers. A developer can insert images and links in the
/// body, so only consider direct, Steam-owned siblings of the body.
pub fn parse_page(html: &str, before: i64) -> Result<Page, String> {
    let doc = Html::parse_fragment(html);
    let mut links = doc.select(&NEXT);
    let next = links
        .next()
        .and_then(|el| cursor(el, before))
        .filter(|_| links.next().is_none())
        .ok_or("Steam News returned an invalid pagination cursor")?;
    let mut candidates = Vec::new();
    let mut ids = HashSet::new();
    let mut identified = false;
    for post in doc.select(&POSTS) {
        let gid = post
            .parent()
            .and_then(ElementRef::wrap)
            .and_then(|wrapper| wrapper.attr("id"))
            .and_then(|id| id.strip_prefix("post_"))
            .filter(|gid| valid_gid(gid))
            .ok_or("Steam News post ID is missing or invalid")?;
        let title = child(post, "headline")
            .and_then(|h| h.select(&HEADLINE).next())
            .ok_or("Steam News headline is missing")?;
        let url = title
            .attr("href")
            .and_then(secure_url)
            .ok_or("Steam News headline link is invalid")?;
        if !matches!(
            url.host_str(),
            Some("steamstore-a.akamaihd.net" | "store.steampowered.com")
        ) || url.path() != format!("/news/externalpost/{FEED}/{gid}")
        {
            return Err("Steam News headline and post ID disagree".to_owned());
        }
        let body = child(post, "body").ok_or("Steam News body is missing")?;
        let Some(app_id) = child(post, "capsule").and_then(capsule_app) else {
            // Some legitimate posts have no capsule at all.
            continue;
        };
        identified = true;
        if ids.insert(gid) && language::candidate(title.text().chain(body.text())) {
            candidates.push(Announcement {
                app_id,
                gid: gid.to_owned(),
            });
        }
    }
    if !identified {
        return Err("Steam News returned no identifiable posts".into());
    }
    Ok(Page { candidates, next })
}

#[derive(Deserialize)]
struct Reply {
    appnews: News,
}
#[derive(Deserialize)]
struct News {
    appid: u32,
    newsitems: Vec<Post>,
}
#[derive(Deserialize)]
struct Post {
    appid: u32,
    gid: String,
    feedname: String,
    date: i64,
    title: String,
    contents: String,
}

pub fn verify(json: &str, app_id: u32, gid: &str, game_title: &str) -> Result<Verdict, String> {
    verify_since(json, app_id, gid, game_title, None)
}

/// Recheck a previously authenticated decision even if newer posts have
/// pushed the original GID out of the API's recent window.
pub fn verify_known(
    json: &str,
    app_id: u32,
    gid: &str,
    game_title: &str,
    published: i64,
) -> Result<Verdict, String> {
    if published <= 0 {
        return Err("Invalid Steam News publication date".into());
    }
    verify_since(json, app_id, gid, game_title, Some(published))
}

fn verify_since(
    json: &str,
    app_id: u32,
    gid: &str,
    game_title: &str,
    published: Option<i64>,
) -> Result<Verdict, String> {
    let Reply { appnews: mut news } =
        serde_json::from_str(json).map_err(|_| "Invalid Steam News API response")?;
    if app_id == 0 || !valid_gid(gid) || news.appid != app_id || game_title.trim().is_empty() {
        return Err("Steam News application or post did not match".into());
    }
    let mut ids = HashSet::new();
    for post in &news.newsitems {
        if post.appid != app_id
            || post.feedname != FEED
            || post.date <= 0
            || !valid_gid(&post.gid)
            || !ids.insert(&post.gid)
        {
            return Err("Invalid or conflicting Steam News article metadata".into());
        }
    }
    let Some(start) =
        published.or_else(|| news.newsitems.iter().find(|p| p.gid == gid).map(|p| p.date))
    else {
        return Ok(Verdict::Missing);
    };
    // A newer unrelated release or a reminder without a date must not
    // displace the last explicit decision. Reject conflicting simultaneous
    // decisions instead of using an arbitrary ordering of GIDs.
    news.newsitems.sort_by_key(|p| std::cmp::Reverse(p.date));
    let mut decision = None;
    for post in news.newsitems.iter().take_while(|p| p.date >= start) {
        if decision.as_ref().is_some_and(|(date, _)| *date > post.date) {
            break;
        }
        let result = language::classify(post, game_title);
        if result == Verdict::Unknown {
            continue;
        }
        if let Some((_, previous)) = &decision {
            if previous != &result {
                return Ok(Verdict::Unknown);
            }
        } else {
            decision = Some((post.date, result));
        }
    }
    Ok(decision.map_or(Verdict::Unknown, |(_, verdict)| verdict))
}
