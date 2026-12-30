//! Steam developer announcements. A regular check always starts at the head.
//! Remaining half-open time ranges are resumed by the monitor, not by a
//! detached task, so cancellation, generation checks and one-shot CLI checks still apply.
mod http;
#[cfg(test)]
mod tests;

use super::{
    AppSettings, CompletedCheck, Database, EpicStep, GiveawaySource, MonitoringOutcome,
    PageFetcher, RunToken, Runtime, SourceCheckResult, SourceFailure, SourceFailureReason,
    SourceFetcher, SteamCatalog,
};
use giveaway_scout_core::{
    SteamNewsDetails, SteamNewsStatus, SteamNewsUpdate,
    steam_news::{Verdict, parse_page, verify, verify_known},
    steam_offers::NewsGame,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    sync::atomic::Ordering,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const SOURCE: GiveawaySource = GiveawaySource::SteamNews;
const FEED: &str = "steam_community_announcements";
const WEEK: i64 = 7 * 86400;
const PER_PASS: usize = 10;
const MAX_PENDING: usize = 256;

#[derive(Default, Serialize, Deserialize)]
struct Progress {
    head: i64,
    gaps: VecDeque<Window>,
    seen: VecDeque<String>,
    pending: VecDeque<Candidate>,
    #[serde(default)]
    delayed: VecDeque<Candidate>,
    retry_at: i64,
    rotation: usize,
}

#[derive(Serialize, Deserialize)]
struct Window {
    after: i64,
    before: i64,
}

#[derive(Serialize, Deserialize, Clone)]
struct Candidate {
    app: u32,
    gid: String,
    discovered: i64,
    #[serde(default)]
    misses: u8,
}

impl Progress {
    fn prepare(&mut self, now: i64, start: i64, archive: bool) {
        if !archive {
            self.pending.append(&mut self.delayed);
        }
        self.pending.retain(|c| c.discovered >= start);
        self.gaps.retain_mut(|w| {
            w.after = w.after.max(start);
            w.before > w.after && w.before <= now + 1
        });
        if !archive {
            // One minute of overlap catches late indexing and equal-second posts.
            // Merge with a previously interrupted head so repeated errors never
            // accumulate one new range per attempt.
            let mut after = self.head.saturating_sub(60).max(start).min(now);
            while self.gaps.front().is_some_and(|gap| gap.before >= after) {
                after = after.min(self.gaps.pop_front().unwrap().after);
            }
            self.head = now;
            self.gaps.push_front(Window {
                after,
                before: now + 1,
            });
        }
    }

    async fn read(
        &mut self,
        pages: &impl PageFetcher,
        now: i64,
        count: &mut usize,
    ) -> Result<(), SourceFailure> {
        while let Some(window) = self.gaps.front_mut() {
            if *count >= PER_PASS || self.pending.len() >= MAX_PENDING {
                break;
            }
            let url = format!(
                "https://store.steampowered.com/news/posts/?feed={FEED}&enddate={}",
                window.before
            );
            let text = pages
                .get_text(&url)
                .await
                .map_err(|e| SourceFailure::from_fetch(SOURCE, e))?;
            let page = parse_page(&text, window.before).map_err(invalid)?;
            for item in page.candidates {
                if self.seen.contains(&item.gid)
                    || self
                        .pending
                        .iter()
                        .chain(&self.delayed)
                        .any(|c| c.gid == item.gid)
                {
                    continue;
                }
                if self.pending.len() == MAX_PENDING {
                    return Ok(());
                }
                self.pending.push_back(Candidate {
                    app: item.app_id,
                    gid: item.gid,
                    discovered: now,
                    misses: 0,
                });
            }
            *count += 1;
            window.before = page.next;
            if window.before <= window.after {
                self.gaps.pop_front();
            }
        }
        Ok(())
    }
}

fn invalid(message: impl Into<String>) -> SourceFailure {
    SourceFailure {
        source: SOURCE,
        message: message.into(),
        reason: SourceFailureReason::InvalidFeed,
    }
}

pub(super) struct Scan {
    pub country: String,
    activated: i64,
    progress: String,
    updates: Vec<SteamNewsUpdate>,
    pub more: bool,
    pub partial: bool,
}

impl Scan {
    pub fn apply(
        self,
        db: &mut Database,
        failures: Vec<SourceFailure>,
    ) -> Result<MonitoringOutcome, String> {
        if !failures.is_empty() && self.updates.is_empty() {
            db.steam_news_checkpoint(&self.country, self.activated, &self.progress)
                .map_err(|e| e.to_string())?;
            return Ok(MonitoringOutcome {
                check_performed: true,
                failures,
                ..Default::default()
            });
        }
        let new_items = db
            .apply_steam_news(
                &self.country,
                self.activated,
                &self.progress,
                &self.updates,
                &super::now_utc(),
            )
            .map_err(|e| e.to_string())?;
        Ok(MonitoringOutcome {
            check_performed: true,
            new_items,
            failures,
            ..Default::default()
        })
    }
}

struct Context<'a, F> {
    pages: &'a F,
    catalog: &'a SteamCatalog,
    country: &'a str,
    now: OffsetDateTime,
    since: i64,
}

fn elapsed(date: &str, at: Option<&str>, now: OffsetDateTime) -> bool {
    if let Some(instant) = at.and_then(|v| OffsetDateTime::parse(v, &Rfc3339).ok()) {
        instant <= now
    } else {
        date < now.date().to_string().as_str()
    }
}

fn article(gid: &str) -> String {
    format!("https://store.steampowered.com/news/externalpost/{FEED}/{gid}")
}

impl<F: PageFetcher> Context<'_, F> {
    // A malformed article or archive page is local to that item. An outage
    // or a server request to pause stops the entire batch.
    async fn scan_batch(
        &self,
        state: &mut Progress,
        open: &[SteamNewsUpdate],
        archive: bool,
        updates: &mut Vec<SteamNewsUpdate>,
        count: &mut usize,
    ) -> (Option<SourceFailure>, bool) {
        let feed_error = state
            .read(self.pages, self.now.unix_timestamp(), count)
            .await
            .err();
        if feed_error
            .as_ref()
            .is_some_and(|e| !matches!(e.reason, SourceFailureReason::InvalidFeed))
        {
            return (feed_error, false);
        }
        let verification = self.verify_queue(state, open, archive, updates).await.err();
        let resume = feed_error.is_none()
            && verification
                .as_ref()
                .is_none_or(|e| matches!(e.reason, SourceFailureReason::InvalidFeed))
            && (!state.gaps.is_empty() || !state.pending.is_empty());
        (feed_error.or(verification), resume)
    }

    async fn verify_one(
        &self,
        app: u32,
        gid: &str,
        known: Option<&SteamNewsUpdate>,
        missing: &mut bool,
    ) -> Result<Option<SteamNewsUpdate>, SourceFailure> {
        let change = |status| {
            known.cloned().map(|mut prev| {
                prev.details.status = status;
                prev
            })
        };
        let title = match self
            .catalog
            .news_game(self.pages, self.country, app)
            .await
            .map_err(invalid)?
        {
            NewsGame::Paid => return Ok(change(SteamNewsStatus::Paid)),
            NewsGame::Unavailable => return Ok(None),
            NewsGame::Free(title) => title,
        };
        let news_url = format!(
            "https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid={app}&count=40&maxlength=0&feeds={FEED}"
        );
        let json = self
            .pages
            .get_text(&news_url)
            .await
            .map_err(|e| SourceFailure::from_fetch(SOURCE, e))?;
        let verdict = if let Some(previous) = known.filter(|previous| previous.gid == gid) {
            verify_known(&json, app, gid, &title, previous.published)
        } else {
            verify(&json, app, gid, &title)
        }
        .map_err(invalid)?;
        let revision = |status, gid: String, published: i64| {
            change(status)
                .filter(|old| published >= old.published && published <= self.now.unix_timestamp())
                .map(|mut u| {
                    u.details.announcement_url = article(&gid);
                    u.gid = gid;
                    u.published = published;
                    u
                })
        };
        match verdict {
            Verdict::Missing => {
                *missing = true;
                Ok(None)
            }
            Verdict::Cancelled { gid, published } => {
                Ok(revision(SteamNewsStatus::Cancelled, gid, published))
            }
            Verdict::Undated { gid, published } => {
                Ok(revision(SteamNewsStatus::Undated, gid, published))
            }
            Verdict::Unknown => {
                if let Some(previous) = known
                    && previous.details.status == SteamNewsStatus::Planned
                    && elapsed(
                        &previous.details.date,
                        previous.details.at_utc.as_deref(),
                        self.now,
                    )
                {
                    return Ok(change(SteamNewsStatus::Overdue));
                }
                Ok(None)
            }
            Verdict::Transition {
                gid,
                published,
                date,
                at_utc,
                tentative,
            } => {
                if published > self.now.unix_timestamp()
                    || known.map_or(published < self.since, |previous| {
                        published < previous.published
                    })
                {
                    return Ok(None);
                }
                let status = if elapsed(&date, at_utc.as_deref(), self.now) {
                    SteamNewsStatus::Overdue
                } else {
                    SteamNewsStatus::Planned
                };
                // Steam's externalpost endpoint translates a feed GID into a
                // Community announcement. The two IDs are never interchangeable.
                let announcement_url = article(&gid);
                Ok(Some(SteamNewsUpdate {
                    app_id: app,
                    gid,
                    published,
                    title,
                    details: SteamNewsDetails {
                        date,
                        at_utc,
                        tentative,
                        announcement_url,
                        status,
                    },
                }))
            }
        }
    }

    async fn verify_queue(
        &self,
        state: &mut Progress,
        open: &[SteamNewsUpdate],
        archive: bool,
        updates: &mut Vec<SteamNewsUpdate>,
    ) -> Result<(), SourceFailure> {
        let mut checked = HashSet::new();
        let mut failure = None;
        for _ in 0..state.pending.len().min(PER_PASS) {
            let mut item = state.pending.pop_front().unwrap();
            let known = open.iter().find(|p| p.app_id == item.app);
            if !checked.insert(item.app) {
                state.pending.push_back(item);
                continue;
            }
            let mut missing = false;
            match self
                .verify_one(item.app, &item.gid, known, &mut missing)
                .await
            {
                Ok(_) if missing && item.misses < 3 && state.delayed.len() < MAX_PENDING => {
                    // The shared feed sometimes leads the per-game API. Do not
                    // spend the retry budget on successive archive chunks.
                    item.misses += 1;
                    state.delayed.push_back(item);
                }
                Ok(update) => {
                    updates.extend(update);
                    state.seen.push_back(item.gid);
                    if state.seen.len() > 512 {
                        state.seen.pop_front();
                    }
                }
                Err(error)
                    if matches!(error.reason, SourceFailureReason::InvalidFeed)
                        && state.delayed.len() < MAX_PENDING =>
                {
                    state.delayed.push_back(item);
                    failure.get_or_insert(error);
                }
                Err(error) => {
                    state.pending.push_back(item);
                    return Err(error);
                }
            }
        }
        if !archive {
            // Round robin limits periodic revalidation independently of the
            // number of open campaigns. Archive batches only verify discoveries.
            for _ in 0..open.len().min(PER_PASS) {
                let item = &open[state.rotation % open.len()];
                state.rotation = state.rotation.wrapping_add(1);
                if checked.insert(item.app_id) {
                    match self
                        .verify_one(item.app_id, &item.gid, Some(item), &mut false)
                        .await
                    {
                        Ok(update) => updates.extend(update),
                        Err(error) if matches!(error.reason, SourceFailureReason::InvalidFeed) => {
                            failure.get_or_insert(error);
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

impl Runtime {
    pub(super) async fn check_steam_news(
        &self,
        fetcher: &dyn SourceFetcher,
        token: RunToken,
        settings: &AppSettings,
        catalog: &SteamCatalog,
    ) -> CompletedCheck {
        let mut result = SourceCheckResult {
            checked_sources: vec![SOURCE],
            ..Default::default()
        };
        let mut news = None;
        if fetcher.steam_pages().is_none() {
            // Offline harnesses own their network. Never create a live client here.
            result = fetcher.check(SOURCE, None).await;
        } else {
            match self.fetch_news(settings, catalog, token.archive).await {
                Ok((scan, issue)) => {
                    news = Some(scan);
                    result.failures.extend(issue);
                }
                Err(failure) => result.failures.push(failure),
            }
        }
        CompletedCheck {
            news,
            token,
            result,
            feeds: Default::default(),
            epic_step: EpicStep::Single,
            steam: None,
            epic_history: None,
            gog: None,
            epic_country: None,
            supplement: None,
            unresolved_links: 0,
            games_for_farm: None,
            ended_fanatical: vec![],
        }
    }

    async fn fetch_news(
        &self,
        settings: &AppSettings,
        catalog: &SteamCatalog,
        archive: bool,
    ) -> Result<(Scan, Option<SourceFailure>), SourceFailure> {
        let country = settings
            .steam_country
            .as_deref()
            .ok_or_else(|| invalid("Steam country not configured"))?;
        let (activated, progress, open) = self
            .database
            .lock()
            .map_err(|_| invalid("profile unavailable"))?
            .steam_news_state()
            .map_err(|e| invalid(e.to_string()))?;
        let mut state: Progress = progress
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| invalid("invalid Steam News checkpoint"))?
            .unwrap_or_default();
        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let epoch = now.unix_timestamp();
        if state.retry_at > epoch {
            return Err(SourceFailure {
                source: SOURCE,
                reason: SourceFailureReason::Http { status: 429 },
                message: format!("Steam News rate-limited until {}", state.retry_at),
            });
        }
        if activated <= 0 || activated > epoch {
            return Err(invalid(
                "Steam News activation time is missing or ahead of the system clock",
            ));
        }
        let since = activated.max(epoch - WEEK);
        let pages = http::ClientPages::new(settings.http_timeout_seconds)
            .map_err(|e| SourceFailure::from_fetch(SOURCE, e))?;
        state.prepare(epoch, since, archive);
        let mut count = 0;
        let mut updates = vec![];
        let ctx = Context {
            pages: &pages,
            catalog,
            country,
            now,
            since,
        };
        let (mut issue, more) = ctx
            .scan_batch(&mut state, &open, archive, &mut updates, &mut count)
            .await;
        state.retry_at = pages.retry.load(Ordering::Relaxed);
        if state.retry_at > 0 {
            issue = Some(SourceFailure {
                source: SOURCE,
                reason: SourceFailureReason::Http { status: 429 },
                message: format!("Steam News requested a pause until {}", state.retry_at),
            });
        }
        let more = more && state.retry_at == 0;
        log::debug!(
            "Steam News archive={archive} pages={count} requests={} bytes={} pending={} windows={} updates={}",
            pages.calls.load(Ordering::Relaxed),
            pages.bytes.load(Ordering::Relaxed),
            state.pending.len(),
            state.gaps.len(),
            updates.len()
        );
        let progress = serde_json::to_string(&state).map_err(|e| invalid(e.to_string()))?;
        Ok((
            Scan {
                country: country.into(),
                activated,
                progress,
                updates,
                more,
                partial: count > 0,
            },
            issue,
        ))
    }
}
