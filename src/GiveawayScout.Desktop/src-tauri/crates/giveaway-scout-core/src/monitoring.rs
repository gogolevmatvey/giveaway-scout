use std::{cell::RefCell, error::Error as _, future::Future, io, time::Duration};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;
use url::Url;

mod feed_cache;
use feed_cache::{FeedBody, Validator};
pub use feed_cache::{FeedCache, FeedUpdate};
mod games_for_farm;
pub use games_for_farm::GamesForFarmCheck;

tokio::task_local! {
    /// Each send future owns its redirect state, even when a shared client is
    /// polled concurrently or several requests run inside the same Tokio task.
    static REDIRECT_STATE: (bool, RefCell<Option<Url>>);
}

use crate::{
    Database, FREE_STEAM_KEYS_DLC_FEED_URL, GAMER_POWER_DLC_FEED_URL, GiveawayItem, GiveawaySource,
    StorageError, parse_free_steam_keys, parse_free_steam_keys_dlc, parse_gamer_power_dlc,
    parse_games_for_farm, parse_givee_club, parse_zeros,
    sources::{
        EPIC_GAMES_STORE_FEED_ENDPOINT, FREE_STEAM_KEYS_FEED_URL, GAMER_POWER_FEED_URL,
        GAMES_FOR_FARM_FEED_URL, GIVEE_CLUB_FEED_URL, STEAM_DB_FEED_URL, STEAM_DB_STORE_REGION_URL,
        ZEROS_FEED_URL, epic_games_store_feed_url, fetch_zeros, parse_epic_games_store,
        parse_gamer_power, parse_steam_db_feed, parse_steam_db_offer, parse_steam_db_store_region,
    },
    storage::FeedCoverage,
};

const MAX_FEED_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_FEED_REDIRECTS: usize = 10;

#[derive(Debug, Error)]
pub enum PageFetchError {
    #[error("{0}")]
    Request(#[from] reqwest::Error),
    #[error("{0}")]
    Message(String),
    #[error("{0}")]
    Timeout(String),
    #[error("{0}")]
    Connection(String),
    #[error("HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("{url}: response exceeds the {limit}-byte feed size limit")]
    ResponseTooLarge { url: Url, limit: usize },
    #[error("Zeros rejected the connection; retry later")]
    ZerosConnectionLimit,
}

pub trait PageFetcher: Sync {
    fn get_text(&self, url: &str) -> impl Future<Output = Result<String, PageFetchError>> + Send;
}

#[derive(Clone)]
pub struct HttpPageFetcher {
    client: reqwest::Client,
    retry_count: u32,
    timeout: Duration,
}

impl HttpPageFetcher {
    pub fn new() -> Result<Self, PageFetchError> {
        Self::with_policy(30, 2)
    }

    pub fn with_policy(timeout_seconds: u32, retry_count: u32) -> Result<Self, PageFetchError> {
        let timeout = Duration::from_secs(u64::from(timeout_seconds));
        Ok(Self {
            client: reqwest::Client::builder()
                .connect_timeout(timeout.min(Duration::from_secs(10)))
                .timeout(timeout)
                .https_only(true)
                .redirect(tracked_redirect_policy())
                .user_agent(concat!("GiveawayScout/", env!("CARGO_PKG_VERSION")))
                .build()?,
            retry_count,
            timeout,
        })
    }
}

impl PageFetcher for HttpPageFetcher {
    async fn get_text(&self, url: &str) -> Result<String, PageFetchError> {
        if url == ZEROS_FEED_URL {
            // Leave retry timing to the next scheduled check for Zeros.
            return fetch_zeros(self.timeout).await;
        }
        if matches!(url, GAMER_POWER_FEED_URL | GAMER_POWER_DLC_FEED_URL)
            || crate::sources::games_for_farm_page_url(url).is_some()
        {
            return self.get_http_text_with_redirects(url, false).await;
        }
        if url.starts_with(EPIC_GAMES_STORE_FEED_ENDPOINT)
            || url == STEAM_DB_FEED_URL
            || url.starts_with("https://api.steampowered.com/IStoreBrowseService/GetItems/")
        {
            return self.get_http_text_with_redirects(url, false).await;
        }
        self.get_http_text(url).await
    }
}

impl HttpPageFetcher {
    async fn get_http_text(&self, url: &str) -> Result<String, PageFetchError> {
        self.get_http_text_with_redirects(url, true).await
    }

    async fn get_http_text_with_redirects(
        &self,
        url: &str,
        follow_redirects: bool,
    ) -> Result<String, PageFetchError> {
        match self.request_text(url, follow_redirects, None).await? {
            FeedBody::Full { text, .. } => Ok(text),
            FeedBody::NotModified { .. } => Err(unexpected_not_modified(url)),
        }
    }

    async fn request_text(
        &self,
        url: &str,
        follow_redirects: bool,
        validator: Option<&Validator>,
    ) -> Result<FeedBody, PageFetchError> {
        for attempt in 0..=self.retry_count {
            let response = REDIRECT_STATE
                .scope((follow_redirects, RefCell::new(None)), async {
                    let mut request = self.client.get(url);
                    if let Some(validator) = validator {
                        request = validator.apply(request);
                    }
                    request.send().await.map_err(|error| {
                        // reqwest may attach the initial URL to connection and
                        // timeout errors after a redirect. The callback records
                        // the target within this exact send future's scope.
                        if error.is_redirect() {
                            return error;
                        }
                        let target = REDIRECT_STATE.with(|(_, target)| target.borrow().clone());
                        match target {
                            Some(target) => error.with_url(target),
                            None => error,
                        }
                    })
                })
                .await;
            match response {
                Ok(response) => {
                    let status = response.status();
                    if status == reqwest::StatusCode::NOT_MODIFIED {
                        return Ok(FeedBody::NotModified {
                            same_url: response.url().as_str() == url,
                        });
                    }
                    if !follow_redirects && status.is_redirection() {
                        return Err(PageFetchError::Http {
                            status: status.as_u16(),
                            message: format!("the source endpoint redirected the request: {url}"),
                        });
                    }
                    if should_retry_status(status) && attempt < self.retry_count {
                        wait_before_retry(attempt).await;
                        continue;
                    }

                    let response = response.error_for_status()?;
                    let validator = Validator::from_response(&response, url);
                    if is_empty_free_steam_keys_response(url, status) {
                        return Ok(FeedBody::Full {
                            text: "[]".to_owned(),
                            bytes: 0,
                            validator,
                        });
                    }
                    match read_counted_text(response, MAX_FEED_RESPONSE_BYTES).await {
                        Ok((text, bytes)) => {
                            return Ok(FeedBody::Full {
                                text,
                                bytes,
                                validator,
                            });
                        }
                        Err(PageFetchError::Request(error)) if attempt < self.retry_count => {
                            log::debug!(
                                "HTTP response body failed on attempt {} for {url}: {error}",
                                attempt + 1
                            );
                            wait_before_retry(attempt).await;
                        }
                        Err(error) => return Err(error),
                    }
                }
                Err(error) if should_retry_error(&error) && attempt < self.retry_count => {
                    log::debug!(
                        "HTTP request failed on attempt {} for {url}: {error}",
                        attempt + 1
                    );
                    wait_before_retry(attempt).await;
                }
                Err(error) => return Err(error.into()),
            }
        }

        Err(PageFetchError::Message(
            "HTTP retry loop ended unexpectedly".to_owned(),
        ))
    }
}

fn unexpected_not_modified(url: &str) -> PageFetchError {
    PageFetchError::Http {
        status: 304,
        message: format!("unexpected 304 without a matching feed snapshot: {url}"),
    }
}

#[cfg(test)]
async fn read_http_text(
    response: reqwest::Response,
    limit: usize,
) -> Result<String, PageFetchError> {
    read_counted_text(response, limit)
        .await
        .map(|(text, _)| text)
}

async fn read_counted_text(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<(String, usize), PageFetchError> {
    let response_url = response.url().clone();
    let too_large = || PageFetchError::ResponseTooLarge {
        url: response_url.clone(),
        limit,
    };
    let declared_size = response.content_length().or_else(|| {
        response
            .headers()
            .get(http::header::CONTENT_LENGTH)?
            .to_str()
            .ok()?
            .parse::<u64>()
            .ok()
    });
    if declared_size.is_some_and(|size| size > limit as u64) {
        return Err(too_large());
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| error.with_url(response_url.clone()))?
    {
        if chunk.len() > limit - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }

    // Keep reqwest's Content-Type and BOM decoding for the bounded body.
    let bytes = body.len();
    let mut bounded = http::Response::new(body);
    if let Some(content_type) = response.headers().get(http::header::CONTENT_TYPE) {
        bounded
            .headers_mut()
            .insert(http::header::CONTENT_TYPE, content_type.clone());
    }
    reqwest::Response::from(bounded)
        .text()
        .await
        .map(|text| (text, bytes))
        .map_err(|error| error.with_url(response_url).into())
}

fn tracked_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let Ok(follow) = REDIRECT_STATE.try_with(|(follow, _)| *follow) else {
            return attempt.error("missing feed redirect policy");
        };
        if !follow {
            return attempt.stop();
        }
        if !attempt
            .previous()
            .first()
            .is_some_and(|initial| same_origin_redirect(initial, attempt.url()))
        {
            return attempt.error("feed redirect changes origin or contains credentials");
        }
        if attempt.previous().len() <= MAX_FEED_REDIRECTS {
            REDIRECT_STATE.with(|(_, target)| *target.borrow_mut() = Some(attempt.url().clone()));
        }
        reqwest::redirect::Policy::limited(MAX_FEED_REDIRECTS).redirect(attempt)
    })
}

fn same_origin_redirect(initial: &Url, next: &Url) -> bool {
    next.username().is_empty() && next.password().is_none() && next.origin() == initial.origin()
}

fn should_retry_status(status: reqwest::StatusCode) -> bool {
    status == reqwest::StatusCode::REQUEST_TIMEOUT
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
}

fn is_empty_free_steam_keys_response(url: &str, status: reqwest::StatusCode) -> bool {
    // This API documents 204 as an empty active list. An empty 200 response, or
    // an empty response from any other source, must still fail parsing.
    matches!(url, FREE_STEAM_KEYS_FEED_URL | FREE_STEAM_KEYS_DLC_FEED_URL)
        && status == reqwest::StatusCode::NO_CONTENT
}

fn should_retry_error(error: &reqwest::Error) -> bool {
    error.is_timeout() || is_connection_error(error)
}

fn is_connection_error(error: &reqwest::Error) -> bool {
    error.is_connect()
        || error.is_body()
        // A socket reset while sending a request can happen after connect.
        || std::iter::successors(error.source(), |&cause| cause.source()).any(|cause| {
            cause
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::ConnectionReset)
        })
}

async fn wait_before_retry(attempt: u32) {
    let delay_milliseconds = 500_u64.saturating_mul(1_u64 << attempt.min(3));
    tokio::time::sleep(Duration::from_millis(delay_milliseconds)).await;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceFailure {
    pub source: GiveawaySource,
    pub message: String,
    #[serde(default)]
    pub reason: SourceFailureReason,
}

/// Language-neutral contract; `message` remains technical diagnostic text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "camelCase")]
pub enum SourceFailureReason {
    #[default]
    Unknown,
    Timeout,
    Connection,
    Http {
        status: u16,
    },
    CloudflareChallenge {
        status: u16,
    },
    InvalidFeed,
    EpicCatalogUnavailable,
    EpicCatalogRegionUnverified,
    DlcFeedUnavailable,
    ZerosConnectionLimit,
}

impl SourceFailure {
    pub fn from_fetch(source: GiveawaySource, error: PageFetchError) -> Self {
        let reason = match &error {
            PageFetchError::Timeout(_) => SourceFailureReason::Timeout,
            PageFetchError::Connection(_) => SourceFailureReason::Connection,
            PageFetchError::Http { status, .. } => SourceFailureReason::Http { status: *status },
            PageFetchError::ResponseTooLarge { .. } => SourceFailureReason::InvalidFeed,
            PageFetchError::ZerosConnectionLimit => SourceFailureReason::ZerosConnectionLimit,
            PageFetchError::Request(error) if error.is_timeout() => SourceFailureReason::Timeout,
            PageFetchError::Request(error) if error.status().is_some() => {
                SourceFailureReason::Http {
                    status: error.status().expect("checked HTTP status").as_u16(),
                }
            }
            PageFetchError::Request(error) if is_connection_error(error) => {
                SourceFailureReason::Connection
            }
            _ => SourceFailureReason::Unknown,
        };
        Self {
            source,
            message: fetch_error_details(source, error),
            reason,
        }
    }

    fn from_parse(source: GiveawaySource, error: crate::SourceParseError) -> Self {
        Self {
            source,
            message: error.to_string(),
            reason: SourceFailureReason::InvalidFeed,
        }
    }
}

fn fetch_error_details(source: GiveawaySource, error: PageFetchError) -> String {
    let PageFetchError::Request(error) = error else {
        return error.to_string();
    };
    let url = error.url().map(ToString::to_string).or_else(|| {
        // Custom fetchers can return a reqwest error without an attached URL.
        // Zeros uses WebSocket, so its page is not a request endpoint fallback.
        match source {
            GiveawaySource::FreeSteamKeys => Some(FREE_STEAM_KEYS_FEED_URL),
            GiveawaySource::GiveeClub => Some(GIVEE_CLUB_FEED_URL),
            GiveawaySource::GamesForFarm => Some(GAMES_FOR_FARM_FEED_URL),
            GiveawaySource::GamerPower => Some(GAMER_POWER_FEED_URL),
            GiveawaySource::EpicGamesStore => Some(EPIC_GAMES_STORE_FEED_ENDPOINT),
            GiveawaySource::SteamDb => Some(STEAM_DB_FEED_URL),
            GiveawaySource::Zeros | GiveawaySource::Fanatical | GiveawaySource::SteamNews => None,
        }
        .map(str::to_owned)
    });
    // reqwest's Display omits its cause. Keep every distinct level, including
    // DNS/TLS/HTTP transport and the final operating-system error if available.
    let error = error.without_url();
    let mut details = vec![error.to_string()];
    let mut cause = error.source();
    while let Some(error) = cause {
        let message = error.to_string();
        if details.last() != Some(&message) {
            details.push(message);
        }
        cause = error.source();
    }
    let details = details.join(": ");
    match url {
        Some(url) => format!("{url}: {details}"),
        None => details,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCheckResult {
    pub checked_sources: Vec<GiveawaySource>,
    pub items: Vec<GiveawayItem>,
    pub failures: Vec<SourceFailure>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitoringOutcome {
    pub check_performed: bool,
    pub is_initial_synchronization: bool,
    pub baseline_deferred: bool,
    pub new_items: Vec<GiveawayItem>,
    pub failures: Vec<SourceFailure>,
    /// Scheduling hints from new, eligible links. Never part of CLI JSON.
    #[serde(skip)]
    pub confirmation_checks: Vec<GiveawaySource>,
}

pub async fn check_source(fetcher: &impl PageFetcher, source: GiveawaySource) -> SourceCheckResult {
    check_source_in_region(fetcher, source, None).await
}

pub async fn check_source_in_region(
    fetcher: &impl PageFetcher,
    source: GiveawaySource,
    epic_country: Option<&str>,
) -> SourceCheckResult {
    if source == GiveawaySource::GamesForFarm {
        return GamesForFarmCheck::default().check(fetcher).await;
    }
    check_feed(fetcher, source, epic_country).await
}

/// Additional feeds have independent success markers. A failed request must
/// never initialize a baseline or discard a healthy game feed.
pub async fn check_dlc_feed(
    fetcher: &impl PageFetcher,
    source: GiveawaySource,
) -> SourceCheckResult {
    let Some((url, parse)) = feed_cache::endpoint(source, true) else {
        return SourceCheckResult::default();
    };
    dlc_result(source, fetch_parsed(fetcher, url, source, parse).await)
}

fn dlc_result(
    source: GiveawaySource,
    response: Result<Vec<GiveawayItem>, SourceFailure>,
) -> SourceCheckResult {
    feed_result(
        source,
        response.map_err(|mut failure| {
            failure.message = format!("DLC: {}", failure.message);
            failure.reason = SourceFailureReason::DlcFeedUnavailable;
            failure
        }),
    )
}

async fn check_feed(
    fetcher: &impl PageFetcher,
    source: GiveawaySource,
    epic_country: Option<&str>,
) -> SourceCheckResult {
    feed_result(source, source_items(fetcher, source, epic_country).await)
}

fn feed_result(
    source: GiveawaySource,
    parsed: Result<Vec<GiveawayItem>, SourceFailure>,
) -> SourceCheckResult {
    let mut result = SourceCheckResult {
        checked_sources: vec![source],
        ..Default::default()
    };
    match parsed {
        Ok(items) => result.items = items,
        Err(failure) => result.failures.push(failure),
    }
    result
}

async fn source_items(
    fetcher: &impl PageFetcher,
    source: GiveawaySource,
    epic_country: Option<&str>,
) -> Result<Vec<GiveawayItem>, SourceFailure> {
    type Parser = fn(&str) -> Result<Vec<GiveawayItem>, crate::SourceParseError>;
    let (url, parse): (&str, Parser) = match source {
        GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower => {
            feed_cache::endpoint(source, false).expect("known aggregator")
        }
        GiveawaySource::GiveeClub => (GIVEE_CLUB_FEED_URL, parse_givee_club),
        GiveawaySource::GamesForFarm => (GAMES_FOR_FARM_FEED_URL, parse_games_for_farm),
        GiveawaySource::Zeros => (ZEROS_FEED_URL, parse_zeros),
        GiveawaySource::SteamNews => {
            return Err(SourceFailure {
                source,
                message: "Steam News requires a regional monitor and a saved cursor".into(),
                reason: SourceFailureReason::Unknown,
            });
        }
        GiveawaySource::Fanatical => {
            return Err(SourceFailure {
                source,
                message: "Fanatical checks require the isolated browser reader".into(),
                reason: SourceFailureReason::Unknown,
            });
        }
        GiveawaySource::EpicGamesStore => {
            let country = epic_country.ok_or_else(|| SourceFailure {
                source,
                message: "select an Epic Games Store country in settings".into(),
                reason: SourceFailureReason::Unknown,
            })?;
            let url = epic_games_store_feed_url(country);
            return fetch_parsed(fetcher, &url, source, |page| {
                parse_epic_games_store(page, OffsetDateTime::now_utc())
            })
            .await;
        }
        GiveawaySource::SteamDb => {
            return steam_db_items(fetcher, None, &Default::default(), &Default::default()).await;
        }
    };
    fetch_parsed(fetcher, url, source, parse).await
}

/// Return verified game listings and DLC candidates for the selected Steam
/// market. Only a separate package proof can promote a DLC to a game.
pub async fn check_steam_db_with_dlc(
    fetcher: &impl PageFetcher,
    country: &str,
) -> SourceCheckResult {
    check_steam_db_in_batch(fetcher, country, &Default::default(), &Default::default()).await
}

pub async fn check_steam_db_in_batch(
    fetcher: &impl PageFetcher,
    country: &str,
    catalog: &crate::steam_offers::SteamCatalog,
    saved: &std::sync::atomic::AtomicUsize,
) -> SourceCheckResult {
    feed_result(
        GiveawaySource::SteamDb,
        steam_db_items(fetcher, Some(country), catalog, saved).await,
    )
}

async fn steam_db_items(
    fetcher: &impl PageFetcher,
    country: Option<&str>,
    catalog: &crate::steam_offers::SteamCatalog,
    saved: &std::sync::atomic::AtomicUsize,
) -> Result<Vec<GiveawayItem>, SourceFailure> {
    let source = GiveawaySource::SteamDb;
    if country.is_some_and(|code| !crate::models::valid_store_country(code)) {
        return Err(SourceFailure {
            source,
            message: "select a valid Steam country in settings".into(),
            reason: SourceFailureReason::Unknown,
        });
    }
    let candidates = fetch_parsed(fetcher, STEAM_DB_FEED_URL, source, |page| {
        parse_steam_db_feed(page, OffsetDateTime::now_utc())
    })
    .await?;
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    // The legacy, game-only helper can still be used by callers without a
    // settings profile. Never consult the IP-derived country for a user choice.
    let include_dlc = country.is_some();
    let country = match country {
        Some(code) => code.to_owned(),
        None => {
            fetch_parsed(
                fetcher,
                STEAM_DB_STORE_REGION_URL,
                source,
                parse_steam_db_store_region,
            )
            .await?
        }
    };
    let mut items = Vec::new();
    for candidate in candidates {
        let mut slot = catalog.entry(&country, candidate.app_id).lock_owned().await;
        let app = if let Some(app) = &*slot {
            saved.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            app.clone()
        } else {
            let url = candidate.verification_url(&country);
            std::sync::Arc::new(
                fetch_parsed(fetcher, &url, source, crate::steam_offers::single_app).await?,
            )
        };
        let offer = parse_steam_db_offer(&candidate, &app, OffsetDateTime::now_utc(), include_dlc)
            .map_err(|error| SourceFailure::from_parse(source, error))?;
        *slot = Some(app);
        if let Some(item) = offer {
            items.push(item);
        }
    }
    Ok(items)
}

async fn fetch_parsed<T>(
    fetcher: &impl PageFetcher,
    url: &str,
    source: GiveawaySource,
    parse: impl FnOnce(&str) -> Result<T, crate::SourceParseError>,
) -> Result<T, SourceFailure> {
    fetcher
        .get_text(url)
        .await
        .map_err(|error| SourceFailure::from_fetch(source, error))
        .and_then(|body| parse(&body).map_err(|error| SourceFailure::from_parse(source, error)))
}

/// Compatibility helper for diagnostics and fixtures. The desktop coordinator
/// calls `check_source` independently and applies each completed result at once.
pub async fn check_sources(
    fetcher: &impl PageFetcher,
    givee_club_enabled: bool,
    games_for_farm_enabled: bool,
    zeros_enabled: bool,
    free_steam_keys_enabled: bool,
) -> SourceCheckResult {
    let mut result = SourceCheckResult::default();
    for source in GiveawaySource::ALL {
        let enabled = match source {
            GiveawaySource::FreeSteamKeys => free_steam_keys_enabled,
            GiveawaySource::GiveeClub => givee_club_enabled,
            GiveawaySource::GamesForFarm => games_for_farm_enabled,
            GiveawaySource::Zeros => zeros_enabled,
            GiveawaySource::GamerPower
            | GiveawaySource::EpicGamesStore
            | GiveawaySource::Fanatical
            | GiveawaySource::SteamDb
            | GiveawaySource::SteamNews => false,
        };
        if enabled {
            let checked = check_source(fetcher, source).await;
            result.checked_sources.extend(checked.checked_sources);
            result.items.extend(checked.items);
            result.failures.extend(checked.failures);
        }
    }
    result
}

pub fn apply_source_check(
    database: &mut Database,
    source_result: SourceCheckResult,
) -> Result<MonitoringOutcome, StorageError> {
    apply_source_check_in_batch(database, source_result, None)
}

pub fn apply_source_check_in_batch(
    database: &mut Database,
    source_result: SourceCheckResult,
    batch: Option<u64>,
) -> Result<MonitoringOutcome, StorageError> {
    if source_result.checked_sources.is_empty() {
        return Ok(MonitoringOutcome::default());
    }

    // A partially loaded Fanatical catalogue can contain independently
    // verified offers. Preserve those and still report the failed sort.
    let partial = source_result.checked_sources == [GiveawaySource::Fanatical]
        && !source_result.failures.is_empty()
        && !source_result.items.is_empty()
        && source_result
            .items
            .iter()
            .all(|i| i.source == GiveawaySource::Fanatical);
    if !database.tracking_initialized()? && !source_result.failures.is_empty() && !partial {
        return Ok(MonitoringOutcome {
            check_performed: true,
            is_initial_synchronization: true,
            baseline_deferred: true,
            failures: source_result.failures,
            ..MonitoringOutcome::default()
        });
    }

    let successful_sources: Vec<_> = source_result
        .checked_sources
        .iter()
        .copied()
        .filter(|source| {
            partial
                || !source_result
                    .failures
                    .iter()
                    .any(|failure| failure.source == *source)
        })
        .collect();
    let mut confirmation_checks = Vec::new();
    let discovery = database.process_discovered_items_in_batch(
        &source_result.items,
        &successful_sources,
        batch,
        Some(&mut confirmation_checks),
        if partial {
            FeedCoverage::Partial
        } else {
            FeedCoverage::Primary
        },
    )?;
    Ok(MonitoringOutcome {
        check_performed: true,
        is_initial_synchronization: discovery.is_initial_synchronization,
        baseline_deferred: partial
            && !database.source_tracking_initialized(GiveawaySource::Fanatical)?,
        new_items: discovery.new_items,
        failures: source_result.failures,
        confirmation_checks,
    })
}

/// Combine independently fetched feeds while retaining the existing source
/// schedule. The primary feed has priority when both report the same offer.
pub fn apply_source_feeds_in_batch(
    database: &mut Database,
    primary: SourceCheckResult,
    extra: Option<SourceCheckResult>,
    batch: u64,
) -> Result<MonitoringOutcome, StorageError> {
    let Some(extra) = extra else {
        return apply_source_check_in_batch(database, primary, Some(batch));
    };
    if extra.checked_sources != primary.checked_sources || extra.checked_sources.len() != 1 {
        return Err(StorageError::InvalidDiscoveryBatch);
    }
    let source = primary.checked_sources[0];
    let outcome = apply_source_check_in_batch(database, primary, Some(batch))?;
    apply_supplement_in_batch(database, outcome, extra, source, batch)
}

/// Finish a previously applied primary check without replaying its discoveries
/// or consuming its baseline a second time.
pub fn apply_supplement_in_batch(
    database: &mut Database,
    mut outcome: MonitoringOutcome,
    extra: SourceCheckResult,
    source: GiveawaySource,
    batch: u64,
) -> Result<MonitoringOutcome, StorageError> {
    if extra.checked_sources != [source]
        || extra.items.iter().any(|item| item.source != source)
        || extra
            .failures
            .iter()
            .any(|failure| failure.source != source)
    {
        return Err(StorageError::InvalidDiscoveryBatch);
    }
    let coverage = if extra.failures.is_empty() {
        FeedCoverage::Supplement(source)
    } else {
        outcome.failures.extend(extra.failures);
        if source != GiveawaySource::EpicGamesStore || extra.items.is_empty() {
            return Ok(outcome);
        }
        // A later GraphQL batch can fail after earlier offers were verified.
        // Retain those offers without marking a silent first sync complete.
        FeedCoverage::PartialSupplement(source)
    };
    let discovered = database.process_discovered_items_in_batch(
        &extra.items,
        &extra.checked_sources,
        Some(batch),
        Some(&mut outcome.confirmation_checks),
        coverage,
    )?;
    outcome.new_items.extend(discovered.new_items);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        sync::{Arc, mpsc},
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };

    use super::{
        HttpPageFetcher, MAX_FEED_RESPONSE_BYTES, is_empty_free_steam_keys_response,
        read_http_text, same_origin_redirect, should_retry_status, tracked_redirect_policy,
    };
    use crate::{
        FREE_STEAM_KEYS_FEED_URL, GIVEE_CLUB_FEED_URL, GiveawaySource, PageFetchError,
        SourceFailure, SourceFailureReason,
    };

    pub(super) fn local_fetcher(timeout: Duration) -> HttpPageFetcher {
        HttpPageFetcher {
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(timeout)
                .redirect(tracked_redirect_policy())
                .build()
                .unwrap(),
            retry_count: 0,
            timeout,
        }
    }

    pub(super) fn local_server(
        serve: impl FnOnce(TcpListener) + Send + 'static,
    ) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        (url, thread::spawn(move || serve(listener)))
    }

    fn accept_request(listener: &TcpListener) -> TcpStream {
        request_with_headers(listener).0
    }

    pub(super) fn request_with_headers(listener: &TcpListener) -> (TcpStream, String) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // Windows accepted sockets can inherit the listener's mode.
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let mut request = Vec::new();
                    let mut buffer = [0; 1024];
                    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                        let count = stream.read(&mut buffer).unwrap();
                        assert_ne!(count, 0, "request ended before its HTTP headers");
                        request.extend_from_slice(&buffer[..count]);
                    }
                    return (stream, String::from_utf8(request).unwrap());
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "local HTTP request not received");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("could not accept local HTTP request: {error}"),
            }
        }
    }

    fn last_cause(error: &reqwest::Error) -> String {
        let mut cause: &(dyn std::error::Error + 'static) = error;
        while let Some(source) = cause.source() {
            cause = source;
        }
        cause.to_string()
    }

    #[test]
    fn only_documented_free_steam_keys_no_content_is_an_empty_feed() {
        assert!(is_empty_free_steam_keys_response(
            FREE_STEAM_KEYS_FEED_URL,
            reqwest::StatusCode::NO_CONTENT
        ));
        assert!(!is_empty_free_steam_keys_response(
            FREE_STEAM_KEYS_FEED_URL,
            reqwest::StatusCode::OK
        ));
        assert!(!is_empty_free_steam_keys_response(
            GIVEE_CLUB_FEED_URL,
            reqwest::StatusCode::NO_CONTENT
        ));
    }

    #[test]
    fn feed_redirects_stay_on_the_initial_origin_without_credentials() {
        let initial = url::Url::parse("https://feed.example/initial").unwrap();
        assert!(same_origin_redirect(
            &initial,
            &initial.join("/current").unwrap()
        ));
        for destination in [
            "http://feed.example/current",
            "https://other.example/current",
            "https://feed.example:8443/current",
            "https://reader@feed.example/current",
        ] {
            let destination = url::Url::parse(destination).unwrap();
            assert!(!same_origin_redirect(&initial, &destination));
        }
    }

    #[tokio::test]
    async fn bounded_body_accepts_the_limit_and_preserves_reqwest_text_decoding() {
        let response = http::Response::builder()
            .header(
                http::header::CONTENT_TYPE,
                "text/plain; charset=windows-1252",
            )
            .body(b"caf\xe9".to_vec())
            .unwrap();
        let text = read_http_text(reqwest::Response::from(response), 4)
            .await
            .unwrap();
        assert_eq!(text, "café");

        let response = http::Response::new(vec![0xff, 0xfe, b'A', 0]);
        let text = read_http_text(reqwest::Response::from(response), 4)
            .await
            .unwrap();
        assert_eq!(text, "A");
    }

    #[tokio::test]
    async fn oversized_declared_body_is_a_feed_error_without_retries() {
        let (url, server) = local_server(|listener| {
            write!(
                accept_request(&listener),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                MAX_FEED_RESPONSE_BYTES + 1
            )
            .unwrap();
        });
        let mut fetcher = local_fetcher(Duration::from_secs(2));
        fetcher.retry_count = 1;
        let error = fetcher.get_http_text(&url).await.unwrap_err();
        server.join().unwrap();
        assert!(matches!(
            &error,
            PageFetchError::ResponseTooLarge { url: response_url, limit }
                if response_url.as_str() == url && *limit == MAX_FEED_RESPONSE_BYTES
        ));
        let failure = SourceFailure::from_fetch(GiveawaySource::GiveeClub, error);
        assert_eq!(failure.reason, SourceFailureReason::InvalidFeed);
    }

    #[tokio::test]
    async fn streaming_body_is_limited_without_a_content_length() {
        let (url, server) = local_server(|listener| {
            accept_request(&listener)
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\none\r\n3\r\ntwo\r\n0\r\n\r\n")
                .unwrap();
        });
        let response = local_fetcher(Duration::from_secs(2))
            .client
            .get(&url)
            .send()
            .await
            .unwrap();
        assert_eq!(response.content_length(), None);
        let error = read_http_text(response, 5).await.unwrap_err();
        server.join().unwrap();
        assert!(matches!(
            error,
            PageFetchError::ResponseTooLarge { url: response_url, limit: 5 }
                if response_url.as_str() == url
        ));
    }

    #[test]
    fn retries_only_transient_http_statuses() {
        assert!(should_retry_status(reqwest::StatusCode::REQUEST_TIMEOUT));
        assert!(should_retry_status(reqwest::StatusCode::TOO_MANY_REQUESTS));
        assert!(should_retry_status(reqwest::StatusCode::BAD_GATEWAY));
        assert!(!should_retry_status(reqwest::StatusCode::NOT_FOUND));
        assert!(!should_retry_status(reqwest::StatusCode::UNAUTHORIZED));
    }

    #[tokio::test]
    async fn refused_connection_preserves_the_actual_url_and_operating_system_cause() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/unavailable", listener.local_addr().unwrap());
        drop(listener);
        let error = local_fetcher(Duration::from_secs(10))
            .get_http_text(&url)
            .await
            .unwrap_err();
        let PageFetchError::Request(request_error) = &error else {
            panic!("expected real HTTP request error");
        };
        let cause = last_cause(request_error);
        assert_ne!(cause, request_error.to_string());
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert_eq!(failure.reason, SourceFailureReason::Connection);
        assert!(failure.message.starts_with(&url), "{failure:?}");
        assert!(failure.message.contains(&cause));
    }

    #[tokio::test]
    async fn dns_failure_preserves_the_resolver_cause_without_a_live_dns_request() {
        struct FailingResolver;
        impl reqwest::dns::Resolve for FailingResolver {
            fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
                Box::pin(async {
                    Err(std::io::Error::other("controlled DNS resolver failure").into())
                })
            }
        }
        let timeout = Duration::from_secs(2);
        let fetcher = HttpPageFetcher {
            client: reqwest::Client::builder()
                .no_proxy()
                .dns_resolver(Arc::new(FailingResolver))
                .timeout(timeout)
                .build()
                .unwrap(),
            retry_count: 0,
            timeout,
        };
        let error = fetcher
            .get_http_text("http://controlled-source.invalid/")
            .await
            .unwrap_err();
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert_eq!(failure.reason, SourceFailureReason::Connection);
        assert!(
            failure
                .message
                .starts_with("http://controlled-source.invalid/:")
        );
        assert!(failure.message.contains("controlled DNS resolver failure"));
    }

    #[tokio::test]
    async fn tls_handshake_failure_preserves_the_tls_cause() {
        let (url, server) = local_server(|listener| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(1)))
                            .unwrap();
                        let mut client_hello = [0; 8192];
                        assert_ne!(stream.read(&mut client_hello).unwrap(), 0);
                        stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                            .unwrap();
                        stream.shutdown(std::net::Shutdown::Write).unwrap();
                        let _ = stream.read(&mut client_hello);
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "TLS connection not received");
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("could not accept TLS connection: {error}"),
                }
            }
        });
        let url = url.replacen("http:", "https:", 1);
        let error = local_fetcher(Duration::from_secs(2))
            .get_http_text(&url)
            .await
            .unwrap_err();
        server.join().unwrap();
        let PageFetchError::Request(request_error) = &error else {
            panic!("expected real TLS request error");
        };
        let cause = last_cause(request_error);
        assert_ne!(cause, request_error.to_string());
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert_eq!(failure.reason, SourceFailureReason::Connection);
        assert!(failure.message.starts_with(&url));
        assert!(failure.message.contains(&cause));
    }

    #[tokio::test]
    async fn connection_closed_without_response_preserves_the_transport_cause() {
        let (url, server) = local_server(|listener| {
            drop(accept_request(&listener));
        });
        let error = local_fetcher(Duration::from_secs(2))
            .get_http_text(&url)
            .await
            .unwrap_err();
        server.join().unwrap();
        let PageFetchError::Request(request_error) = &error else {
            panic!("expected real HTTP request error");
        };
        let cause = last_cause(request_error);
        assert_ne!(cause, request_error.to_string());
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert!(failure.message.starts_with(&url));
        assert!(failure.message.contains(&cause));
        assert!(!failure.message.contains("freeanywhere.net"));
    }

    #[tokio::test]
    async fn reset_after_request_headers_is_classified_and_retried() {
        for retry_count in [0, 1] {
            let runtime = tokio::runtime::Handle::current();
            let (url, server) = local_server(move |listener| {
                let stream = accept_request(&listener);
                stream.set_nonblocking(true).unwrap();
                let _runtime = runtime.enter();
                let stream = tokio::net::TcpStream::from_std(stream).unwrap();
                stream.set_zero_linger().unwrap();
                drop(stream);
                if retry_count > 0 {
                    accept_request(&listener)
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]",
                        )
                        .unwrap();
                }
            });
            let mut fetcher = local_fetcher(Duration::from_secs(2));
            fetcher.retry_count = retry_count;
            let result = fetcher.get_http_text(&url).await;
            server.join().unwrap();

            if retry_count == 0 {
                let error = result.unwrap_err();
                let PageFetchError::Request(request_error) = &error else {
                    panic!("expected a real HTTP request error");
                };
                assert!(!request_error.is_connect());
                assert!(!request_error.is_body());
                let cause = last_cause(request_error);
                let failure = SourceFailure::from_fetch(GiveawaySource::GiveeClub, error);
                assert_eq!(failure.reason, SourceFailureReason::Connection);
                assert!(failure.message.starts_with(&url));
                assert!(failure.message.contains(&cause));
            } else {
                assert_eq!(result.unwrap(), "[]");
            }
        }
    }

    #[tokio::test]
    async fn timeout_retains_the_actual_transport_cause() {
        let (release_server, wait_for_client) = mpsc::channel::<()>();
        let (url, server) = local_server(move |listener| {
            let _stream = accept_request(&listener);
            let _ = wait_for_client.recv_timeout(Duration::from_secs(3));
        });
        let error = local_fetcher(Duration::from_millis(500))
            .get_http_text(&url)
            .await
            .unwrap_err();
        release_server.send(()).unwrap();
        server.join().unwrap();
        let PageFetchError::Request(request_error) = &error else {
            panic!("expected real HTTP request error");
        };
        let cause = last_cause(request_error);
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert_eq!(failure.reason, SourceFailureReason::Timeout);
        assert!(failure.message.starts_with(&url));
        assert!(failure.message.contains(&cause));
    }

    #[tokio::test]
    async fn real_http_status_and_failed_redirect_url_are_preserved() {
        for status in [429, 503] {
            let (url, server) = local_server(move |listener| {
                accept_request(&listener)
                    .write_all(b"HTTP/1.1 302 Found\r\nLocation: /failed-target\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
                write!(
                    accept_request(&listener),
                    "HTTP/1.1 {status} Failure\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            });
            let error = local_fetcher(Duration::from_secs(2))
                .get_http_text(&url)
                .await
                .unwrap_err();
            server.join().unwrap();
            let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
            assert_eq!(failure.reason, SourceFailureReason::Http { status });
            assert!(failure.message.starts_with(&format!("{url}failed-target:")));
            assert!(failure.message.contains(&status.to_string()));
        }
    }

    #[tokio::test]
    async fn cross_origin_redirect_fails_with_the_last_requested_url() {
        let other_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let other_origin = other_listener.local_addr().unwrap();
        let (url, server) = local_server(move |listener| {
            write!(
                accept_request(&listener),
                "HTTP/1.1 302 Found\r\nLocation: http://{other_origin}/current\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        });
        let error = local_fetcher(Duration::from_secs(2))
            .get_http_text(&url)
            .await
            .unwrap_err();
        server.join().unwrap();
        let PageFetchError::Request(request_error) = &error else {
            panic!("expected reqwest redirect policy error");
        };
        assert!(request_error.is_redirect());
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert!(failure.message.starts_with(&format!("{url}:")));
        assert!(failure.message.contains("feed redirect changes origin"));
    }

    #[tokio::test]
    async fn redirected_timeout_reports_the_target_instead_of_the_initial_url() {
        let (release_server, wait_for_client) = mpsc::channel::<()>();
        let (url, server) = local_server(move |listener| {
            accept_request(&listener)
                .write_all(b"HTTP/1.1 302 Found\r\nLocation: /slow-target\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            let _stream = accept_request(&listener);
            let _ = wait_for_client.recv_timeout(Duration::from_secs(3));
        });
        let initial_url = format!("{url}initial-timeout");
        let error = local_fetcher(Duration::from_millis(500))
            .get_http_text(&initial_url)
            .await
            .unwrap_err();
        release_server.send(()).unwrap();
        server.join().unwrap();
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert_eq!(failure.reason, SourceFailureReason::Timeout);
        assert!(failure.message.starts_with(&format!("{url}slow-target:")));
        assert!(!failure.message.contains(&initial_url));
    }

    #[tokio::test]
    async fn concurrent_redirects_in_the_same_task_keep_their_error_targets_isolated() {
        fn stalling_redirect(
            path: &'static str,
        ) -> (
            String,
            JoinHandle<()>,
            tokio::sync::oneshot::Receiver<()>,
            mpsc::Sender<()>,
        ) {
            let (reached_target, wait_for_target) = tokio::sync::oneshot::channel();
            let (release_target, wait_for_release) = mpsc::channel();
            let (url, server) = local_server(move |listener| {
                write!(
                    accept_request(&listener),
                    "HTTP/1.1 302 Found\r\nLocation: /{path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                let _stream = accept_request(&listener);
                reached_target.send(()).unwrap();
                let _ = wait_for_release.recv_timeout(Duration::from_secs(3));
            });
            (url, server, wait_for_target, release_target)
        }

        let (first_url, first_server, first_reached, first_release) =
            stalling_redirect("first-target");
        let (second_url, second_server, second_reached, second_release) =
            stalling_redirect("second-target");
        let fetcher = local_fetcher(Duration::from_secs(2));
        let first_initial = format!("{first_url}initial-first");
        let second_initial = format!("{second_url}initial-second");
        let release_both = async {
            // Both redirect callbacks have run before either connection fails.
            first_reached.await.unwrap();
            second_reached.await.unwrap();
            first_release.send(()).unwrap();
            second_release.send(()).unwrap();
        };
        let (first, second, ()) = tokio::join!(
            fetcher.get_http_text(&first_initial),
            fetcher.get_http_text(&second_initial),
            release_both
        );
        first_server.join().unwrap();
        second_server.join().unwrap();
        let first = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, first.unwrap_err());
        let second = SourceFailure::from_fetch(GiveawaySource::GiveeClub, second.unwrap_err());
        assert!(
            first
                .message
                .starts_with(&format!("{first_url}first-target:"))
        );
        assert!(
            second
                .message
                .starts_with(&format!("{second_url}second-target:"))
        );
        assert!(!first.message.contains("second-target"));
        assert!(!second.message.contains("first-target"));
        assert!(!first.message.contains(&first_initial));
        assert!(!second.message.contains(&second_initial));
    }

    #[tokio::test]
    async fn default_redirect_limit_retains_the_last_requested_url_not_the_rejected_target() {
        let (url, server) = local_server(|listener| {
            for next_hop in 1..=11 {
                write!(
                    accept_request(&listener),
                    "HTTP/1.1 302 Found\r\nLocation: /hop/{next_hop}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        let error = local_fetcher(Duration::from_secs(2))
            .get_http_text(&url)
            .await
            .unwrap_err();
        server.join().unwrap();
        let PageFetchError::Request(request_error) = &error else {
            panic!("expected reqwest redirect policy error");
        };
        assert!(request_error.is_redirect());
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert!(failure.message.starts_with(&format!("{url}hop/10:")));
        assert!(!failure.message.contains("hop/11"));
    }

    #[tokio::test]
    async fn interrupted_redirect_response_body_retains_the_final_url_and_cause() {
        let (url, server) = local_server(|listener| {
            accept_request(&listener)
                .write_all(b"HTTP/1.1 302 Found\r\nLocation: /truncated-body\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            accept_request(&listener)
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort",
                )
                .unwrap();
        });
        let error = local_fetcher(Duration::from_secs(2))
            .get_http_text(&url)
            .await
            .unwrap_err();
        server.join().unwrap();
        let PageFetchError::Request(request_error) = &error else {
            panic!("expected real HTTP request error");
        };
        let cause = last_cause(request_error);
        let failure = SourceFailure::from_fetch(GiveawaySource::GamesForFarm, error);
        assert!(
            failure
                .message
                .starts_with(&format!("{url}truncated-body:"))
        );
        assert!(failure.message.contains(&cause));
    }
}
