//! Source scheduling has no network or database locks. Each request carries a
//! generation token so disabling a source or clearing history cancels old work.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use giveaway_scout_core::{
    AppSettings, GiveawaySource, SourceFailure, SourceFailureReason, SourcePhase, SourceStatus,
};
use serde::Serialize;
use tokio::sync::{Notify, Semaphore};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckStartResult {
    pub started_sources: Vec<GiveawaySource>,
    pub already_running_sources: Vec<GiveawaySource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunToken {
    pub source: GiveawaySource,
    pub archive: bool,
    epoch: u64,
    revision: u64,
    id: u64,
    pub batch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PreferredCheck {
    pub token: RunToken,
    pub deadline: Instant,
}

impl PreferredCheck {
    pub(crate) fn shares_batch(self, token: RunToken) -> bool {
        self.token.batch == token.batch
    }
}

pub(crate) struct Launch {
    pub token: RunToken,
    pub cancel: Arc<Notify>,
    pub request_slot: Arc<Semaphore>,
    pub epic_country: Option<String>,
}

pub(crate) enum CheckIssue {
    Warning(SourceFailure),
    Error(SourceFailure),
}

enum EpicSnapshot {
    Collected,
    FollowUpRequested,
}

struct Entry {
    status: SourceStatus,
    enabled: bool,
    interval: Duration,
    revision: u64,
    running: Option<RunToken>,
    cancel: Option<Arc<Notify>>,
    due: Option<Instant>,
    archive_due: Option<Instant>,
    completed: Option<Instant>,
    last_batch: Option<u64>,
    epic_snapshot: Option<EpicSnapshot>,
    request_slot: Arc<Semaphore>,
}

impl Entry {
    fn retrying(&self) -> bool {
        self.status.source == GiveawaySource::Fanatical
            && self.status.last_error.as_ref().is_some_and(|failure| {
                matches!(
                    failure.reason,
                    SourceFailureReason::Timeout | SourceFailureReason::Connection
                )
            })
    }

    fn next_interval(&self) -> Duration {
        if self.retrying() {
            Duration::from_secs(300)
        } else {
            self.interval
        }
    }
}

pub(crate) struct Coordinator {
    entries: Vec<Entry>,
    steam_country: Option<String>,
    pub(crate) steam_notifications: bool,
    pub(crate) epic_notifications: bool,
    dlc_notifications: bool,
    epic_country: Option<String>,
    preferred_checks: [Option<PreferredCheck>; 2],
    http_timeout: Duration,
    ready: bool,
    epoch: u64,
    next_id: u64,
}

/// Effective monitoring state, including store filters and platform requirements.
pub fn enabled(settings: &AppSettings, source: GiveawaySource) -> bool {
    // A neutral locale on Ubuntu supplies no territory. Do not query SteamDB
    // for the VPN exit or clear the preference while waiting for a choice.
    if cfg!(target_os = "linux")
        && source == GiveawaySource::SteamDb
        && settings.steam_country.is_none()
    {
        return false;
    }
    settings.allows_source(source)
}

pub(crate) fn priority(source: GiveawaySource) -> usize {
    match source {
        GiveawaySource::FreeSteamKeys => 0,
        GiveawaySource::GiveeClub => 1,
        GiveawaySource::GamesForFarm => 2,
        GiveawaySource::Zeros => 3,
        GiveawaySource::GamerPower => 4,
        GiveawaySource::EpicGamesStore => 5,
        GiveawaySource::SteamDb => 6,
        GiveawaySource::Fanatical => 7,
        GiveawaySource::SteamNews => 8,
    }
}

impl Coordinator {
    pub(crate) fn has_running(&self) -> bool {
        self.entries.iter().any(|entry| entry.running.is_some())
    }

    pub(crate) fn stop(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        for entry in &mut self.entries {
            Self::cancel(entry);
            entry.due = None;
            entry.status.next_check_at_utc = None;
            entry.status.phase = if !entry.enabled {
                SourcePhase::Disabled
            } else if entry.status.last_error.is_some() {
                SourcePhase::Error
            } else if entry.status.last_successful_check_utc.is_some() {
                SourcePhase::Ok
            } else {
                SourcePhase::Waiting
            };
        }
    }

    pub(crate) fn new(
        settings: &AppSettings,
        saved: Vec<SourceStatus>,
        ready: bool,
        now: Instant,
    ) -> Self {
        let entries = GiveawaySource::ALL
            .into_iter()
            .map(|source| {
                let mut status = saved
                    .iter()
                    .find(|entry| entry.source == source)
                    .cloned()
                    .unwrap_or_else(|| SourceStatus::new(source));
                let source_enabled = enabled(settings, source);
                // Older profiles surfaced individual Epic link checks as feed warnings.
                // Keep the main feed's success time and any actual feed error.
                if source == GiveawaySource::EpicGamesStore {
                    status.last_warning = None;
                }
                // Persisted Checking describes a previous process, never this one.
                status.phase = if !source_enabled {
                    status.last_warning = None;
                    SourcePhase::Disabled
                } else if status.last_error.is_some() {
                    SourcePhase::Error
                } else if status.last_successful_check_utc.is_some() {
                    SourcePhase::Ok
                } else {
                    SourcePhase::Waiting
                };
                status.next_check_at_utc = (source_enabled && ready).then(super::now_utc);
                Entry {
                    status,
                    enabled: source_enabled,
                    interval: Self::interval(settings, source),
                    revision: 0,
                    running: None,
                    cancel: None,
                    due: (source_enabled && ready).then_some(now),
                    archive_due: None,
                    completed: None,
                    last_batch: None,
                    epic_snapshot: None,
                    request_slot: Arc::new(Semaphore::new(1)),
                }
            })
            .collect();
        let mut result = Self {
            entries,
            epic_country: settings.epic_games_country.clone(),
            steam_country: settings.steam_country.clone(),
            steam_notifications: settings.steam_notifications_enabled,
            epic_notifications: settings.epic_games_notifications_enabled,
            dlc_notifications: settings.dlc_notifications_enabled,
            preferred_checks: [None, None],
            http_timeout: Duration::from_secs(u64::from(settings.http_timeout_seconds)),
            ready,
            epoch: 0,
            next_id: 0,
        };
        result
            .entries
            .sort_by_key(|entry| priority(entry.status.source));
        result
    }

    fn interval(settings: &AppSettings, source: GiveawaySource) -> Duration {
        Duration::from_secs(u64::from(settings.check_interval_for(source).max(5)) * 60)
    }

    pub(crate) fn stores_changed(&self, settings: &AppSettings) -> bool {
        self.steam_notifications != settings.steam_notifications_enabled
            || self.epic_notifications != settings.epic_games_notifications_enabled
    }

    pub(crate) fn reconfigure(
        &mut self,
        settings: &AppSettings,
        ready: bool,
        now: Instant,
    ) -> bool {
        let became_ready = ready && !self.ready;
        let epic_region_changed = self.epic_country != settings.epic_games_country;
        let stores_changed = self.stores_changed(settings);
        let steam_changed = self.steam_country != settings.steam_country
            || self.dlc_notifications != settings.dlc_notifications_enabled;
        let mut changed = false;
        for entry in &mut self.entries {
            let interval = Self::interval(settings, entry.status.source);
            let interval_changed = interval != entry.interval;
            entry.interval = interval;
            let source_enabled = enabled(settings, entry.status.source);
            // Mixed feeds remain enabled. Discard in-flight lookups made under
            // the old store filters and fetch a fresh feed for the new selection.
            let check_changed = entry.status.source == GiveawaySource::EpicGamesStore
                && epic_region_changed
                || super::steam_checks::relevant(entry.status.source) && steam_changed
                || entry.status.source == GiveawaySource::SteamNews
                    && self.steam_country != settings.steam_country
                || entry.status.source.exclusive_store().is_none() && stores_changed;
            if !source_enabled && entry.enabled {
                Self::cancel(entry);
                entry.status.phase = SourcePhase::Disabled;
                entry.status.last_warning = None;
                entry.due = None;
                entry.status.next_check_at_utc = None;
                changed = true;
            } else if source_enabled && (!entry.enabled || check_changed) {
                if check_changed {
                    Self::cancel(entry);
                    entry.status = SourceStatus::new(entry.status.source);
                }
                entry.status.phase = SourcePhase::Waiting;
                entry.due = ready.then_some(now);
                // Re-enabling always requests a fresh immediate check, even if
                // an interval edit arrives before the scheduler can start it.
                entry.completed = None;
                entry.status.next_check_at_utc = ready.then(super::now_utc);
                changed = true;
            } else if source_enabled
                && entry.running.is_none()
                && (became_ready || (interval_changed && entry.completed.is_some()))
            {
                let due = if became_ready {
                    now
                } else {
                    entry.completed.unwrap_or(now) + entry.next_interval()
                };
                entry.due = ready.then_some(due);
                entry.status.next_check_at_utc =
                    ready.then(|| timestamp_after(due.saturating_duration_since(now)));
                changed = true;
            }
            entry.enabled = source_enabled;
        }
        self.epic_country.clone_from(&settings.epic_games_country);
        self.steam_country.clone_from(&settings.steam_country);
        self.steam_notifications = settings.steam_notifications_enabled;
        self.epic_notifications = settings.epic_games_notifications_enabled;
        self.dlc_notifications = settings.dlc_notifications_enabled;
        self.http_timeout = Duration::from_secs(u64::from(settings.http_timeout_seconds));
        self.ready = ready;
        changed
    }

    fn cancel(entry: &mut Entry) {
        entry.archive_due = None;
        entry.revision = entry.revision.wrapping_add(1);
        entry.running = None;
        entry.epic_snapshot = None;
        if let Some(cancel) = entry.cancel.take() {
            cancel.notify_one();
        }
    }

    pub(crate) fn start(&mut self, manual: bool, now: Instant) -> (CheckStartResult, Vec<Launch>) {
        let mut report = CheckStartResult::default();
        let mut launches = Vec::new();
        if !self.ready {
            return (report, launches);
        }
        let batch = self.next_id.wrapping_add(1);
        for entry in &mut self.entries {
            if !entry.enabled {
                continue;
            }
            if entry.running.is_some() {
                if manual {
                    report.already_running_sources.push(entry.status.source);
                }
                continue;
            }
            let archive = !manual
                && entry.archive_due.is_some_and(|due| due <= now)
                && entry.due.is_some_and(|due| due > now);
            if !manual && !archive && !entry.due.is_some_and(|due| due <= now) {
                continue;
            }
            self.next_id = self.next_id.wrapping_add(1);
            let token = RunToken {
                source: entry.status.source,
                archive,
                epoch: self.epoch,
                revision: entry.revision,
                id: self.next_id,
                batch,
            };
            if let Some(slot) = match token.source {
                GiveawaySource::EpicGamesStore => self.preferred_checks.get_mut(0),
                GiveawaySource::SteamDb => self.preferred_checks.get_mut(1),
                _ => None,
            } {
                *slot = Some(PreferredCheck {
                    token,
                    deadline: now + self.http_timeout,
                });
            }
            let cancel = Arc::new(Notify::new());
            entry.running = Some(token);
            entry.last_batch = Some(batch);
            entry.epic_snapshot = None;
            entry.cancel = Some(cancel.clone());
            entry.archive_due = None;
            if !archive {
                entry.due = None;
            }
            entry.status.phase = SourcePhase::Checking;
            entry.status.last_started_at_utc = Some(super::now_utc());
            entry.status.next_check_at_utc = None;
            report.started_sources.push(entry.status.source);
            launches.push(Launch {
                token,
                cancel,
                request_slot: entry.request_slot.clone(),
                epic_country: if token.source == GiveawaySource::EpicGamesStore {
                    self.epic_country.clone()
                } else {
                    None
                },
            });
        }
        (report, launches)
    }

    pub(crate) fn accepts(&self, token: RunToken) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.enabled && entry.running == Some(token) && self.epoch == token.epoch)
    }

    /// Called while holding the same coordinator lock as the read of pending
    /// products. Later confirmations cannot be in that request's URL list.
    pub(crate) fn epic_products_collected(&mut self, token: RunToken) {
        if token.source == GiveawaySource::EpicGamesStore
            && let Some(entry) = self.entries.iter_mut().find(|e| e.running == Some(token))
        {
            entry.epic_snapshot.get_or_insert(EpicSnapshot::Collected);
        }
    }

    /// Mixed feeds launched alongside Epic have already supplied their URLs.
    /// A different batch can finish late, even if it started before Epic.
    pub(crate) fn request_confirmation(
        &mut self,
        source: GiveawaySource,
        batch: u64,
        now: Instant,
    ) {
        let Some(entry) = self.entries.iter_mut().find(|e| e.status.source == source) else {
            return;
        };
        if !self.ready || !entry.enabled || entry.retrying() {
            return;
        }
        let late_product = entry.epic_snapshot.is_some() && entry.last_batch != Some(batch);
        if entry.running.is_some() {
            if late_product {
                entry.epic_snapshot = Some(EpicSnapshot::FollowUpRequested);
            }
        } else if (late_product || entry.last_batch.is_none_or(|last| last < batch))
            && entry.due.is_none_or(|due| due > now)
        {
            entry.due = Some(now);
            entry.completed = None;
            entry.status.next_check_at_utc = Some(super::now_utc());
        }
    }

    pub(crate) fn request_retry_confirmation(&mut self, source: GiveawaySource, now: Instant) {
        self.request_confirmation(source, self.next_id.wrapping_add(1), now);
    }

    pub(crate) fn active_preferred_checks(&self) -> [Option<PreferredCheck>; 2] {
        self.preferred_checks
            .map(|check| check.filter(|check| self.accepts(check.token)))
    }

    pub(crate) fn finish(
        &mut self,
        token: RunToken,
        issue: Option<CheckIssue>,
        new_items: u64,
        unresolved_links: u64,
        now: Instant,
    ) -> bool {
        if !self.accepts(token) {
            return false;
        }
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.status.source == token.source)
            .unwrap();
        (entry.status.last_error, entry.status.last_warning) = match issue {
            Some(CheckIssue::Error(error)) => (Some(error), None),
            Some(CheckIssue::Warning(warning)) => (None, Some(warning)),
            None => (None, None),
        };
        let follow_up = matches!(entry.epic_snapshot, Some(EpicSnapshot::FollowUpRequested));
        let interval = if follow_up {
            Duration::ZERO
        } else {
            entry.next_interval()
        };
        entry.running = None;
        entry.cancel = None;
        // A background page never moves the next scheduled front-page poll.
        if !token.archive {
            entry.completed = (!follow_up).then_some(now);
            entry.due = Some(now + interval);
        }
        entry.status.last_completed_at_utc = Some(super::now_utc());
        entry.status.next_check_at_utc = entry
            .due
            .map(|due| timestamp_after(due.saturating_duration_since(now)));
        entry.status.last_new_items = new_items;
        entry.status.unresolved_links = unresolved_links;
        if entry.status.last_error.is_some() {
            entry.status.phase = SourcePhase::Error;
        } else {
            entry.status.phase = SourcePhase::Ok;
            entry.status.last_successful_check_utc = entry.status.last_completed_at_utc.clone();
        }
        true
    }

    pub(crate) fn reset(&mut self, now: Instant) {
        self.epoch = self.epoch.wrapping_add(1);
        for entry in &mut self.entries {
            Self::cancel(entry);
            entry.status = SourceStatus::new(entry.status.source);
            entry.last_batch = None;
            entry.status.phase = if entry.enabled {
                SourcePhase::Waiting
            } else {
                SourcePhase::Disabled
            };
            entry.due = (entry.enabled && self.ready).then_some(now);
            entry.completed = None;
            entry.status.next_check_at_utc = entry.due.map(|_| super::now_utc());
        }
    }

    pub(crate) fn states(&self) -> Vec<SourceStatus> {
        self.entries
            .iter()
            .map(|entry| entry.status.clone())
            .collect()
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.entries
            .iter()
            .filter(|e| e.running.is_none())
            .flat_map(|e| [e.due, e.archive_due])
            .flatten()
            .min()
    }

    pub(crate) fn resume_archive(&mut self, now: Instant) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.status.source == GiveawaySource::SteamNews && e.enabled)
        {
            entry.archive_due = Some(now + Duration::from_secs(30));
        }
    }
}

fn timestamp_after(duration: Duration) -> String {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    (OffsetDateTime::now_utc()
        + time::Duration::seconds(duration.as_secs().min(i64::MAX as u64) as i64))
    .format(&Rfc3339)
    .expect("RFC 3339 timestamp formatting should succeed")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn settings() -> AppSettings {
        AppSettings {
            givee_club_enabled: true,
            games_for_farm_enabled: true,
            zeros_enabled: true,
            free_steam_keys_enabled: true,
            gamer_power_enabled: false,
            steam_db_enabled: false,
            fanatical_enabled: false,
            ..AppSettings::default()
        }
    }
    #[test]
    fn fast_source_schedules_again_while_slow_source_is_still_checking() {
        let now = Instant::now();
        let mut coordinator = Coordinator::new(&settings(), vec![], true, now);
        let (report, launches) = coordinator.start(false, now);
        assert_eq!(report.started_sources.len(), 4);
        assert_eq!(report.started_sources[0], GiveawaySource::FreeSteamKeys);
        let fast = launches[0].token;
        assert!(coordinator.finish(fast, None, 1, 0, now));
        let (report, _) = coordinator.start(false, now + Duration::from_secs(60 * 60));
        assert_eq!(report.started_sources, vec![GiveawaySource::FreeSteamKeys]);
        assert!(
            coordinator
                .states()
                .iter()
                .find(|s| s.source == GiveawaySource::GiveeClub)
                .is_some_and(|s| s.phase == SourcePhase::Checking)
        );
    }
    #[test]
    fn repeated_manual_requests_share_running_source_tasks() {
        let now = Instant::now();
        let mut coordinator = Coordinator::new(&settings(), vec![], true, now);
        coordinator.start(true, now);
        let (report, launches) = coordinator.start(true, now);
        assert!(launches.is_empty());
        assert_eq!(report.already_running_sources.len(), 4);
    }

    #[test]
    fn confirmations_advance_only_the_linked_source_and_share_each_batch() {
        let mut settings = AppSettings {
            gamer_power_enabled: true,
            epic_games_store_enabled: true,
            epic_games_country: Some("US".into()),
            fanatical_enabled: true,
            ..settings()
        };
        settings.source_check_intervals.free_steam_keys = 5;
        let start = Instant::now();
        let later = start + Duration::from_secs(300);
        for target in [
            GiveawaySource::GiveeClub,
            GiveawaySource::GamesForFarm,
            GiveawaySource::GamerPower,
            GiveawaySource::EpicGamesStore,
            GiveawaySource::Fanatical,
        ] {
            let mut coordinator = Coordinator::new(&settings, vec![], true, start);
            let (_, initial) = coordinator.start(false, start);
            let first_batch = initial[0].token.batch;
            for launch in initial {
                assert!(coordinator.finish(launch.token, None, 0, 0, start));
            }
            // A destination that finished before its referring feed still counts.
            coordinator.request_confirmation(target, first_batch, start);
            assert_eq!(coordinator.next_deadline(), Some(later));
            let (report, feeds) = coordinator.start(false, later);
            assert_eq!(report.started_sources, [GiveawaySource::FreeSteamKeys]);
            let batch = feeds[0].token.batch;
            coordinator.request_confirmation(target, batch, later);
            coordinator.request_confirmation(target, batch, later);
            let (report, extra) = coordinator.start(false, later);
            if !settings.allows_source(target) {
                assert!(extra.is_empty());
                continue;
            }
            assert_eq!(report.started_sources, [target]);
            assert!(coordinator.accepts(feeds[0].token));
            coordinator.request_confirmation(target, batch, later);
            assert!(coordinator.start(false, later).1.is_empty());
            assert!(coordinator.finish(extra[0].token, None, 0, 0, later));
            coordinator.request_confirmation(target, batch, later);
            assert_eq!(
                coordinator.next_deadline(),
                Some(start + Duration::from_secs(3600))
            );
        }
    }

    #[test]
    fn late_epic_links_from_other_batches_trigger_one_check_after_the_snapshot() {
        let now = Instant::now();
        let source = GiveawaySource::EpicGamesStore;
        let settings = AppSettings {
            epic_games_store_enabled: true,
            epic_games_country: Some("US".into()),
            ..settings()
        };
        for after_finish in [false, true] {
            let mut c = Coordinator::new(&settings, vec![], true, now);
            c.start(false, now);
            let first = c.active_preferred_checks()[0].unwrap().token;
            assert!(c.finish(first, None, 0, 0, now));
            c.request_retry_confirmation(source, now);
            let current = c.start(false, now).1[0].token;
            assert!(first.batch < current.batch);
            c.epic_products_collected(current);
            if after_finish {
                assert!(c.finish(current, None, 0, 0, now));
            }
            // A slower feed from the original batch found a different URL.
            c.request_confirmation(source, first.batch, now);
            c.request_confirmation(source, first.batch, now);
            if !after_finish {
                assert!(c.next_deadline().is_none());
                assert!(c.start(false, now).1.is_empty());
                assert!(c.finish(current, None, 0, 0, now));
            }
            assert_eq!(c.next_deadline(), Some(now));
            let (started, follow_up) = c.start(false, now);
            assert_eq!(started.started_sources, [source]);
            let token = follow_up[0].token;
            // Before the new snapshot all requests are already covered.
            c.epic_products_collected(current);
            c.request_retry_confirmation(source, now);
            c.epic_products_collected(token);
            c.request_confirmation(source, token.batch, now);
            assert!(c.finish(token, None, 0, 0, now));
            assert_eq!(c.next_deadline(), Some(now + Duration::from_secs(3600)));
        }
    }

    #[test]
    fn changing_epic_country_discards_the_queued_product_check() {
        let now = Instant::now();
        let source = GiveawaySource::EpicGamesStore;
        let mut settings = AppSettings {
            epic_games_store_enabled: true,
            epic_games_country: Some("US".into()),
            ..settings()
        };
        let mut c = Coordinator::new(&settings, vec![], true, now);
        c.start(false, now);
        let old = c.active_preferred_checks()[0].unwrap().token;
        c.epic_products_collected(old);
        c.request_retry_confirmation(source, now);
        settings.epic_games_country = Some("RU".into());
        assert!(c.reconfigure(&settings, true, now));
        assert!(!c.finish(old, None, 0, 0, now));
        let current = c.start(false, now).1[0].token;
        assert_eq!(current.source, source);
        c.epic_products_collected(current);
        assert!(c.finish(current, None, 0, 0, now));
        assert_eq!(c.next_deadline(), Some(now + Duration::from_secs(3600)));
    }

    #[test]
    fn confirmations_cannot_start_disabled_or_unconfigured_sources() {
        let now = Instant::now();
        let mut coordinator = Coordinator::new(&settings(), vec![], false, now);
        coordinator.request_confirmation(GiveawaySource::GiveeClub, 1, now);
        assert_eq!(coordinator.next_deadline(), None);
        coordinator.reconfigure(&settings(), true, now);
        coordinator.start(false, now);
        coordinator.request_confirmation(GiveawaySource::GamerPower, 2, now);
        assert_eq!(coordinator.next_deadline(), None);
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn fanatical_transient_errors_retry_at_five_minutes_then_restore_the_interval() {
        let source = GiveawaySource::Fanatical;
        let now = Instant::now();
        let retry = now + Duration::from_secs(300);
        for reason in [
            SourceFailureReason::Timeout,
            SourceFailureReason::Connection,
        ] {
            let mut settings = AppSettings {
                fanatical_enabled: true,
                ..settings()
            };
            let mut coordinator = Coordinator::new(&settings, vec![], true, now);
            let (_, initial) = coordinator.start(false, now);
            for launch in initial {
                let failure = (launch.token.source == source).then(|| SourceFailure {
                    source,
                    reason: reason.clone(),
                    message: "temporary catalogue failure".into(),
                });
                assert!(coordinator.finish(
                    launch.token,
                    failure.map(CheckIssue::Error),
                    0,
                    0,
                    now
                ));
            }
            settings.source_check_intervals.fanatical = 30;
            coordinator.reconfigure(&settings, true, now);
            coordinator.request_confirmation(source, 100, now);
            assert_eq!(coordinator.next_deadline(), Some(retry));
            assert!(
                coordinator
                    .start(false, retry - Duration::from_secs(1))
                    .1
                    .is_empty()
            );
            let (report, launches) = coordinator.start(false, retry);
            assert_eq!(report.started_sources, [source]);
            assert!(coordinator.finish(launches[0].token, None, 0, 0, retry));
            assert_eq!(
                coordinator.next_deadline(),
                Some(retry + Duration::from_secs(1800))
            );
        }
    }

    #[test]
    fn restoring_epic_drops_legacy_link_warning_and_keeps_the_configured_interval() {
        let now = Instant::now();
        let source = GiveawaySource::EpicGamesStore;
        let mut settings = AppSettings {
            epic_games_store_enabled: true,
            epic_games_country: Some("RU".into()),
            ..settings()
        };
        settings.source_check_intervals.epic_games_store = 17;
        let warning = SourceFailure {
            source,
            reason: SourceFailureReason::EpicCatalogUnavailable,
            message: "incomplete catalogue".into(),
        };
        let status = |c: &Coordinator| c.states().into_iter().find(|s| s.source == source).unwrap();
        let mut c = Coordinator::new(&settings, vec![], true, now);
        let token = c
            .start(false, now)
            .1
            .into_iter()
            .find(|l| l.token.source == source)
            .unwrap()
            .token;
        c.epic_products_collected(token);
        let finished = now + Duration::from_secs(8);
        assert!(c.finish(token, None, 0, 0, finished));
        let due = finished + Duration::from_secs(17 * 60);
        assert_eq!(c.next_deadline(), Some(due));
        assert_eq!(c.start(false, due).0.started_sources, [source]);
        let mut checking = status(&c);
        assert_eq!(checking.phase, SourcePhase::Checking);
        checking.last_warning = Some(warning);
        let json = serde_json::to_value(&checking).unwrap();
        assert!(json.get("lastWarning").is_some());
        let saved = serde_json::from_value(json).unwrap();
        c.stop();
        assert_eq!(status(&c).phase, SourcePhase::Ok);
        assert!(status(&c).last_warning.is_none());

        let mut restored = Coordinator::new(&settings, vec![saved], true, due);
        let previous = status(&restored);
        assert_eq!(previous.phase, SourcePhase::Ok);
        assert!(previous.last_warning.is_none());
        assert_eq!(
            previous.last_successful_check_utc,
            checking.last_successful_check_utc
        );
        assert_eq!(restored.next_deadline(), Some(due));
        settings.epic_games_country = Some("RO".into());
        restored.reconfigure(&settings, true, due);
        assert_eq!(status(&restored).phase, SourcePhase::Waiting);
        assert!(status(&restored).last_warning.is_none());
        settings.epic_games_store_enabled = false;
        c.reconfigure(&settings, true, due);
        assert_eq!(status(&c).phase, SourcePhase::Disabled);
        assert!(status(&c).last_warning.is_none());
    }

    #[test]
    fn restoring_status_preserves_epic_feed_errors_and_other_source_warnings() {
        let settings = AppSettings {
            epic_games_store_enabled: true,
            epic_games_country: Some("RU".into()),
            steam_country: Some("RU".into()),
            steam_news_enabled: true,
            ..settings()
        };
        let mut epic = SourceStatus::new(GiveawaySource::EpicGamesStore);
        epic.last_error = Some(SourceFailure {
            source: epic.source,
            reason: SourceFailureReason::Http { status: 503 },
            message: "feed unavailable".into(),
        });
        let mut news = SourceStatus::new(GiveawaySource::SteamNews);
        news.last_successful_check_utc = Some("2026-12-29T12:00:00Z".into());
        news.last_warning = Some(SourceFailure {
            source: news.source,
            reason: SourceFailureReason::Timeout,
            message: "announcement unavailable".into(),
        });
        let restored = Coordinator::new(&settings, vec![epic, news], true, Instant::now());
        let statuses = restored.states();
        let status = |source| statuses.iter().find(|s| s.source == source).unwrap();
        let epic = status(GiveawaySource::EpicGamesStore);
        assert_eq!(epic.phase, SourcePhase::Error);
        assert!(epic.last_error.is_some());
        let news = status(GiveawaySource::SteamNews);
        assert_eq!(news.phase, SourcePhase::Ok);
        assert!(news.last_warning.is_some());
    }

    #[test]
    fn status_without_warning_uses_the_previous_json_format() {
        let status = SourceStatus::new(GiveawaySource::EpicGamesStore);
        let json = serde_json::to_value(&status).unwrap();
        assert!(json.get("lastWarning").is_none());
        assert_eq!(
            serde_json::from_value::<SourceStatus>(json).unwrap(),
            status
        );
    }

    #[test]
    fn invalid_feeds_and_other_sources_do_not_use_the_fanatical_retry() {
        let now = Instant::now();
        let settings = AppSettings {
            fanatical_enabled: true,
            ..settings()
        };
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        for launch in coordinator.start(false, now).1 {
            let failure = SourceFailure {
                source: launch.token.source,
                reason: if launch.token.source == GiveawaySource::Fanatical {
                    SourceFailureReason::InvalidFeed
                } else {
                    SourceFailureReason::Timeout
                },
                message: "fixture".into(),
            };
            assert!(coordinator.finish(launch.token, Some(CheckIssue::Error(failure)), 0, 0, now));
        }
        assert_eq!(
            coordinator.next_deadline(),
            Some(now + Duration::from_secs(3600))
        );
    }

    #[test]
    fn disabled_reenabled_and_cleared_results_are_rejected() {
        let now = Instant::now();
        let mut settings = settings();
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, launches) = coordinator.start(true, now);
        let old = launches[0].token;
        settings.free_steam_keys_enabled = false;
        coordinator.reconfigure(&settings, true, now);
        assert!(!coordinator.accepts(old));
        settings.free_steam_keys_enabled = true;
        coordinator.reconfigure(&settings, true, now);
        let (_, launches) = coordinator.start(false, now);
        let current = launches[0].token;
        assert_ne!(old, current);
        assert!(!coordinator.finish(old, None, 1, 0, now));
        coordinator.reset(now);
        assert!(!coordinator.finish(current, None, 1, 0, now));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn countryless_profile_keeps_working_until_steam_is_configured() {
        let now = Instant::now();
        let mut settings = settings();
        settings.steam_db_enabled = true;
        settings.steam_country = None;
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (first, _) = coordinator.start(false, now);
        assert!(first.started_sources.contains(&GiveawaySource::GiveeClub));
        assert!(!first.started_sources.contains(&GiveawaySource::SteamDb));
        settings.steam_country = Some("RU".into());
        coordinator.reconfigure(&settings, true, now);
        let (next, _) = coordinator.start(false, now);
        assert!(next.started_sources.contains(&GiveawaySource::SteamDb));
    }

    #[test]
    fn store_toggles_cancel_obsolete_checks_and_only_restore_selected_sources() {
        use GiveawaySource::*;
        let now = Instant::now();
        let mut settings = AppSettings {
            steam_country: Some("RU".into()),
            epic_games_country: Some("RU".into()),
            epic_games_store_enabled: true,
            steam_db_enabled: true,
            gamer_power_enabled: true,
            fanatical_enabled: true,
            zeros_enabled: false,
            ..settings()
        };
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, initial) = coordinator.start(false, now);
        settings.steam_notifications_enabled = false;
        assert!(coordinator.reconfigure(&settings, true, now));
        for request in &initial {
            assert_eq!(
                coordinator.accepts(request.token),
                request.token.source == EpicGamesStore
            );
        }
        let mixed = [GiveeClub, GamesForFarm, GamerPower];
        let (report, _) = coordinator.start(false, now);
        assert_eq!(report.started_sources, mixed);
        settings.epic_games_notifications_enabled = false;
        assert!(coordinator.reconfigure(&settings, true, now));
        assert!(
            coordinator
                .active_preferred_checks()
                .into_iter()
                .all(|c| c.is_none())
        );
        for source in [SteamDb, FreeSteamKeys, Fanatical, Zeros, EpicGamesStore] {
            coordinator.request_retry_confirmation(source, now);
        }
        assert_eq!(coordinator.start(true, now).0.started_sources, mixed);
        for status in coordinator.states() {
            if !mixed.contains(&status.source) {
                assert_eq!(status.phase, SourcePhase::Disabled);
                assert!(status.next_check_at_utc.is_none());
            }
        }
        settings.steam_notifications_enabled = true;
        assert!(coordinator.reconfigure(&settings, true, now));
        let (report, _) = coordinator.start(false, now);
        assert!(report.started_sources.contains(&SteamDb));
        assert!(report.started_sources.contains(&FreeSteamKeys));
        assert_eq!(
            report.started_sources.contains(&Fanatical),
            settings.allows_source(Fanatical)
        );
        assert!(!report.started_sources.contains(&Zeros));
        assert!(!report.started_sources.contains(&EpicGamesStore));
        assert!(initial.into_iter().all(|request| !coordinator.finish(
            request.token,
            None,
            1,
            0,
            now
        )));
    }

    #[test]
    fn changing_steam_country_or_dlc_policy_discards_only_affected_checks() {
        let now = Instant::now();
        let mut settings = settings();
        settings.steam_country = Some("RO".into());
        settings.steam_db_enabled = true;
        settings.gamer_power_enabled = true;
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, original) = coordinator.start(false, now);
        settings.steam_country = Some("RU".into());
        assert!(coordinator.reconfigure(&settings, true, now));
        for request in &original {
            assert_eq!(
                coordinator.accepts(request.token),
                !matches!(
                    request.token.source,
                    GiveawaySource::SteamDb
                        | GiveawaySource::FreeSteamKeys
                        | GiveawaySource::GamerPower
                )
            );
        }
        let (_, new) = coordinator.start(false, now);
        assert_eq!(new.len(), 3);
        settings.dlc_notifications_enabled = true;
        assert!(coordinator.reconfigure(&settings, true, now));
        assert!(new.iter().all(|l| !coordinator.accepts(l.token)));
    }

    #[test]
    fn changing_the_epic_region_replaces_only_the_epic_request() {
        let now = Instant::now();
        let mut settings = settings();
        settings.epic_games_store_enabled = true;
        settings.epic_games_country = Some("US".into());
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, launches) = coordinator.start(false, now);
        let epic = launches
            .iter()
            .find(|run| run.token.source == GiveawaySource::EpicGamesStore)
            .unwrap();
        let other = launches[0].token;
        assert_eq!(epic.epic_country.as_deref(), Some("US"));
        settings.epic_games_country = Some("RU".into());
        assert!(coordinator.reconfigure(&settings, true, now));
        assert!(!coordinator.accepts(epic.token));
        assert!(coordinator.accepts(other));
        let (report, new_requests) = coordinator.start(false, now);
        assert_eq!(report.started_sources, [GiveawaySource::EpicGamesStore]);
        assert_eq!(new_requests[0].epic_country.as_deref(), Some("RU"));
    }

    #[test]
    fn sources_use_their_own_intervals_after_completion() {
        let now = Instant::now();
        let mut settings = settings();
        settings.source_check_intervals.free_steam_keys = 5;
        settings.source_check_intervals.givee_club = 90;
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, launches) = coordinator.start(false, now);
        for launch in launches {
            assert!(coordinator.finish(launch.token, None, 0, 0, now));
        }
        assert_eq!(
            coordinator.next_deadline(),
            Some(now + Duration::from_secs(5 * 60))
        );
        let (report, _) = coordinator.start(false, now + Duration::from_secs(5 * 60));
        assert_eq!(report.started_sources, vec![GiveawaySource::FreeSteamKeys]);
        let (report, _) = coordinator.start(false, now + Duration::from_secs(60 * 60));
        assert_eq!(
            report.started_sources,
            vec![GiveawaySource::GamesForFarm, GiveawaySource::Zeros]
        );
        let (report, _) = coordinator.start(false, now + Duration::from_secs(90 * 60));
        assert_eq!(report.started_sources, vec![GiveawaySource::GiveeClub]);
    }
    #[test]
    fn changing_display_order_preserves_source_status_and_deadlines() {
        let now = Instant::now();
        let mut settings = settings();
        settings.source_check_intervals.free_steam_keys = 5;
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, launches) = coordinator.start(false, now);
        for launch in launches {
            assert!(coordinator.finish(launch.token, None, 0, 0, now));
        }
        let previous_deadline = coordinator.next_deadline();
        let previous_states = coordinator.states();

        settings.source_display_order = Some(vec![GiveawaySource::Zeros]);
        assert!(!coordinator.reconfigure(&settings, true, now + Duration::from_secs(1)));
        assert_eq!(coordinator.next_deadline(), previous_deadline);
        assert_eq!(coordinator.states(), previous_states);
    }

    #[test]
    fn changing_one_interval_preserves_other_source_deadlines() {
        let now = Instant::now();
        let mut settings = settings();
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, launches) = coordinator.start(true, now);
        for launch in launches {
            assert!(coordinator.finish(launch.token, None, 0, 0, now));
        }
        let previous_deadlines: Vec<_> = coordinator
            .entries
            .iter()
            .skip(1)
            .map(|entry| (entry.due, entry.status.next_check_at_utc.clone()))
            .collect();
        settings.source_check_intervals.free_steam_keys = 5;
        assert!(coordinator.reconfigure(&settings, true, now + Duration::from_secs(10)));
        let other_deadlines: Vec<_> = coordinator
            .entries
            .iter()
            .skip(1)
            .map(|entry| (entry.due, entry.status.next_check_at_utc.clone()))
            .collect();
        assert_eq!(previous_deadlines, other_deadlines);
        let (report, _) = coordinator.start(false, now + Duration::from_secs(300));
        assert_eq!(report.started_sources, vec![GiveawaySource::FreeSteamKeys]);
    }
    #[test]
    fn changing_a_running_source_interval_applies_after_its_completion() {
        let now = Instant::now();
        let mut settings = settings();
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, launches) = coordinator.start(true, now);
        let token = launches[0].token;
        settings.source_check_intervals.free_steam_keys = 5;
        coordinator.reconfigure(&settings, true, now + Duration::from_secs(10));
        assert!(coordinator.accepts(token));
        let (report, launches) = coordinator.start(true, now + Duration::from_secs(20));
        assert!(launches.is_empty());
        assert_eq!(report.already_running_sources.len(), 4);
        assert!(coordinator.finish(token, None, 0, 0, now + Duration::from_secs(30)));
        let (report, _) = coordinator.start(false, now + Duration::from_secs(329));
        assert!(report.started_sources.is_empty());
        let (report, _) = coordinator.start(false, now + Duration::from_secs(330));
        assert_eq!(report.started_sources, vec![GiveawaySource::FreeSteamKeys]);
    }
    #[test]
    fn interval_edits_preserve_the_first_check_after_enabling_a_source() {
        let now = Instant::now();
        let mut settings = settings();
        settings.free_steam_keys_enabled = false;
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        coordinator.start(false, now);
        settings.free_steam_keys_enabled = true;
        coordinator.reconfigure(&settings, true, now + Duration::from_secs(10));
        settings.source_check_intervals.free_steam_keys = 120;
        coordinator.reconfigure(&settings, true, now + Duration::from_secs(20));
        assert_eq!(
            coordinator.next_deadline(),
            Some(now + Duration::from_secs(10))
        );
        let (report, _) = coordinator.start(false, now + Duration::from_secs(20));
        assert_eq!(report.started_sources, vec![GiveawaySource::FreeSteamKeys]);
    }
    #[test]
    fn interval_edits_preserve_the_immediate_check_when_reenabling_a_source() {
        let now = Instant::now();
        let mut settings = settings();
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        let (_, launches) = coordinator.start(false, now);
        coordinator.finish(launches[0].token, None, 0, 0, now + Duration::from_secs(5));
        let previous_status = coordinator.states()[0].clone();
        settings.free_steam_keys_enabled = false;
        coordinator.reconfigure(&settings, true, now + Duration::from_secs(10));
        settings.free_steam_keys_enabled = true;
        coordinator.reconfigure(&settings, true, now + Duration::from_secs(20));
        settings.source_check_intervals.free_steam_keys = 120;
        coordinator.reconfigure(&settings, true, now + Duration::from_secs(30));
        assert_eq!(
            coordinator.next_deadline(),
            Some(now + Duration::from_secs(20))
        );
        let status = &coordinator.states()[0];
        assert_eq!(
            status.last_successful_check_utc,
            previous_status.last_successful_check_utc
        );
        assert_eq!(
            status.last_completed_at_utc,
            previous_status.last_completed_at_utc
        );
        let (report, _) = coordinator.start(false, now + Duration::from_secs(30));
        assert_eq!(report.started_sources, vec![GiveawaySource::FreeSteamKeys]);
    }
    #[test]
    fn interval_edits_preserve_pending_startup_and_clear_checks() {
        let now = Instant::now();
        let mut settings = settings();
        let mut coordinator = Coordinator::new(&settings, vec![], true, now);
        settings.source_check_intervals.free_steam_keys = 120;
        coordinator.reconfigure(&settings, true, now + Duration::from_secs(10));
        assert!(
            coordinator
                .entries
                .iter()
                .all(|entry| entry.due == entry.enabled.then_some(now))
        );
        assert_eq!(
            coordinator
                .start(false, now + Duration::from_secs(10))
                .1
                .len(),
            4
        );
        let cleared_at = now + Duration::from_secs(20);
        coordinator.reset(cleared_at);
        settings.source_check_intervals.free_steam_keys = 180;
        coordinator.reconfigure(&settings, true, now + Duration::from_secs(30));
        assert!(
            coordinator
                .entries
                .iter()
                .all(|entry| entry.due == entry.enabled.then_some(cleared_at))
        );
        assert_eq!(
            coordinator
                .start(false, now + Duration::from_secs(30))
                .1
                .len(),
            4
        );
    }
    #[test]
    fn persisted_checking_is_not_restored_as_a_live_task() {
        let now = Instant::now();
        let mut status = SourceStatus::new(GiveawaySource::FreeSteamKeys);
        status.phase = SourcePhase::Checking;
        status.last_successful_check_utc = Some("2026-11-07T10:00:00Z".into());
        let mut coordinator = Coordinator::new(&settings(), vec![status], false, now);
        assert!(coordinator.start(true, now).1.is_empty());
        assert_eq!(coordinator.states()[0].phase, SourcePhase::Ok);
        coordinator.reconfigure(&settings(), true, now);
        assert_eq!(coordinator.start(false, now).1.len(), 4);
    }
    #[test]
    fn an_empty_success_clears_error_and_ignores_disabled_failures_in_aggregate() {
        let now = Instant::now();
        let mut coordinator = Coordinator::new(&settings(), vec![], true, now);
        let (_, launches) = coordinator.start(false, now);
        let token = launches[0].token;
        coordinator.finish(
            token,
            Some(CheckIssue::Error(SourceFailure {
                source: token.source,
                message: "timeout".into(),
                reason: giveaway_scout_core::SourceFailureReason::Timeout,
            })),
            0,
            0,
            now,
        );
        let (_, launches) = coordinator.start(true, now);
        coordinator.finish(launches[0].token, None, 0, 0, now);
        assert_eq!(coordinator.states()[0].phase, SourcePhase::Ok);
        assert!(coordinator.states()[0].last_error.is_none());
    }
}
