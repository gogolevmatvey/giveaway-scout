//! Only the four unfiltered aggregator lists can be reused across runs.
//! A successful parse is staged until the scheduler accepts the source token.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use super::{
    FREE_STEAM_KEYS_DLC_FEED_URL, FREE_STEAM_KEYS_FEED_URL, GAMER_POWER_DLC_FEED_URL,
    GAMER_POWER_FEED_URL, GiveawayItem, GiveawaySource, HttpPageFetcher, SourceCheckResult,
    SourceFailure, dlc_result, feed_result, parse_free_steam_keys, parse_free_steam_keys_dlc,
    parse_gamer_power, parse_gamer_power_dlc, unexpected_not_modified,
};
use http::{HeaderValue, header};

const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub(super) enum Validator {
    Tag(HeaderValue),
    Modified(HeaderValue),
}

impl Validator {
    pub(super) fn from_response(response: &reqwest::Response, url: &str) -> Option<Self> {
        let headers = response.headers();
        // A redirect may point at a different representation on the next poll.
        if response.url().as_str() != url
            || headers.get_all(header::CACHE_CONTROL).iter().any(|value| {
                value
                    .to_str()
                    .unwrap_or_default()
                    .split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("no-store"))
            })
            || headers.get(header::VARY).is_some_and(|v| v == "*")
        {
            return None;
        }
        // Never echo a wildcard or list as If-None-Match: it could hide a newer feed.
        if let Some(tag) = headers.get(header::ETAG)
            && let Some(inner) = tag
                .as_bytes()
                .strip_prefix(b"W/")
                .unwrap_or(tag.as_bytes())
                .strip_prefix(b"\"")
                .and_then(|v| v.strip_suffix(b"\""))
            && inner.iter().all(|&b| b >= 0x21 && b != b'"' && b != 0x7f)
        {
            return Some(Self::Tag(tag.clone()));
        }
        let value = headers.get(header::LAST_MODIFIED)?;
        time::OffsetDateTime::parse(
            value.to_str().ok()?,
            &time::format_description::well_known::Rfc2822,
        )
        .ok()?;
        Some(Self::Modified(value.clone()))
    }

    pub(super) fn apply(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self {
            Self::Tag(value) => request.header(header::IF_NONE_MATCH, value),
            Self::Modified(value) => request.header(header::IF_MODIFIED_SINCE, value),
        }
    }
}

pub(super) enum FeedBody {
    Full {
        text: String,
        bytes: usize,
        validator: Option<Validator>,
    },
    NotModified {
        same_url: bool,
    },
}

struct Snapshot {
    items: Vec<GiveawayItem>,
    validator: Validator,
    downloaded: Instant,
}

#[derive(Default)]
pub struct FeedCache(Mutex<HashMap<&'static str, Arc<Snapshot>>>);

#[derive(Default)]
pub struct FeedUpdate {
    replacement: Option<(&'static str, Option<Snapshot>)>,
    pub bytes: usize,
    pub not_modified: usize,
}

impl FeedUpdate {
    pub fn full(&self) -> bool {
        self.replacement.is_some()
    }
}

type Parser = fn(&str) -> Result<Vec<GiveawayItem>, crate::SourceParseError>;

pub(super) fn endpoint(source: GiveawaySource, dlc: bool) -> Option<(&'static str, Parser)> {
    match (source, dlc) {
        (GiveawaySource::FreeSteamKeys, false) => {
            Some((FREE_STEAM_KEYS_FEED_URL, parse_free_steam_keys))
        }
        (GiveawaySource::FreeSteamKeys, true) => {
            Some((FREE_STEAM_KEYS_DLC_FEED_URL, parse_free_steam_keys_dlc))
        }
        (GiveawaySource::GamerPower, false) => Some((GAMER_POWER_FEED_URL, parse_gamer_power)),
        (GiveawaySource::GamerPower, true) => {
            Some((GAMER_POWER_DLC_FEED_URL, parse_gamer_power_dlc))
        }
        _ => None,
    }
}

impl FeedCache {
    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn accept(&self, update: FeedUpdate) {
        if let Some((url, snapshot)) = update.replacement {
            let mut feeds = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(snapshot) = snapshot {
                feeds.insert(url, Arc::new(snapshot));
            } else {
                feeds.remove(url);
            }
        }
    }

    pub async fn check(
        &self,
        client: &HttpPageFetcher,
        source: GiveawaySource,
        dlc: bool,
        manual: bool,
    ) -> (SourceCheckResult, FeedUpdate) {
        self.poll(client, source, dlc, manual, None).await
    }

    async fn poll(
        &self,
        client: &HttpPageFetcher,
        source: GiveawaySource,
        dlc: bool,
        manual: bool,
        local_url: Option<&str>,
    ) -> (SourceCheckResult, FeedUpdate) {
        let Some((key, parse)) = endpoint(source, dlc) else {
            return Default::default();
        };
        let url = local_url.unwrap_or(key);
        let snapshot = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .filter(|entry| !manual && entry.downloaded.elapsed() < MAX_AGE)
            .cloned();
        let follow = source == GiveawaySource::FreeSteamKeys;
        let mut update = FeedUpdate::default();
        let mut reply = client
            .request_text(url, follow, snapshot.as_ref().map(|s| &s.validator))
            .await;
        if let Ok(FeedBody::NotModified { same_url }) = &reply
            && (snapshot.is_none() || !same_url)
        {
            // Recover from a broken intermediary once, without an unbounded retry.
            update.not_modified += 1;
            reply = client.request_text(url, follow, None).await;
        }
        let parsed = match reply {
            Ok(FeedBody::NotModified { same_url }) => {
                update.not_modified += 1;
                snapshot
                    .filter(|_| same_url && update.not_modified == 1)
                    .map(|entry| entry.items.clone())
                    .ok_or_else(|| SourceFailure::from_fetch(source, unexpected_not_modified(url)))
            }
            Ok(FeedBody::Full {
                text,
                bytes,
                validator,
            }) => {
                update.bytes = bytes;
                parse(&text)
                    .inspect(|items| {
                        update.replacement = Some((
                            key,
                            validator.map(|validator| Snapshot {
                                items: items.clone(),
                                validator,
                                downloaded: Instant::now(),
                            }),
                        ));
                    })
                    .map_err(|error| SourceFailure::from_parse(source, error))
            }
            Err(error) => Err(SourceFailure::from_fetch(source, error)),
        };
        let result = if dlc {
            dlc_result(source, parsed)
        } else {
            feed_result(source, parsed)
        };
        (result, update)
    }
}

#[cfg(test)]
mod tests;
