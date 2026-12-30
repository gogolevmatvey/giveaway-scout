//! A single Epic run accepts the weekly feed immediately, then checks only
//! product links from this batch and unresolved confirmations from earlier runs.
use std::collections::HashSet;

use giveaway_scout_core::{GiveawayItem, storage::EpicProductStatus};
use tokio::sync::{mpsc, oneshot};

use super::{
    AppSettings, CompletedCheck, DeliveryReport, GameStore, GiveawayKind, GiveawaySource,
    MonitoringOutcome, RunToken, Runtime, SourceCheckResult, SourceFetcher, coordinator::Launch,
    epic_region_checks::MAX_BATCH_URLS, epic_regions::canonical_epic_product_url,
};

const EPIC: GiveawaySource = GiveawaySource::EpicGamesStore;

type Listings = (GiveawaySource, Vec<String>);
type ListingSender = mpsc::UnboundedSender<Listings>;
type ListingReceiver = mpsc::UnboundedReceiver<Listings>;

pub(super) struct Weekly {
    pub outcome: MonitoringOutcome,
    pub delivery: DeliveryReport,
}

pub(super) enum EpicStep {
    Single,
    Listings(ListingSender),
    Weekly(oneshot::Sender<Weekly>),
    Products(Weekly, Vec<(String, EpicProductStatus)>),
}

// Each mixed worker owns one sender until its result is accepted or dropped.
// Failed and cancelled workers cannot leave the Epic worker waiting for a count.
pub(super) struct EpicBatch {
    sender: Option<ListingSender>,
    receiver: Option<ListingReceiver>,
}

impl EpicBatch {
    pub fn new(runtime: &Runtime, launches: &[Launch]) -> Self {
        if launches
            .iter()
            .any(|l| l.token.source == EPIC && l.epic_country.is_some())
            && runtime.epic_regions.supports_products()
        {
            let (sender, receiver) = mpsc::unbounded_channel();
            Self {
                sender: Some(sender),
                receiver: Some(receiver),
            }
        } else {
            Self {
                sender: None,
                receiver: None,
            }
        }
    }

    pub fn for_source(
        &mut self,
        source: GiveawaySource,
    ) -> (Option<ListingSender>, Option<ListingReceiver>) {
        match source {
            EPIC => (None, self.receiver.take()),
            GiveawaySource::GamerPower | GiveawaySource::GiveeClub => (self.sender.clone(), None),
            _ => (None, None),
        }
    }
}

pub(super) fn is_listing(item: &GiveawayItem) -> bool {
    matches!(
        item.source,
        GiveawaySource::GamerPower | GiveawaySource::GiveeClub
    ) && item.store == GameStore::EpicGames
        && item.kind == GiveawayKind::Giveaway
        && !item.is_dlc
        && !item.mobile_platforms.is_mobile()
}

impl CompletedCheck {
    fn epic(
        token: RunToken,
        country: &str,
        result: SourceCheckResult,
        epic_step: EpicStep,
    ) -> Self {
        Self {
            feeds: Default::default(),
            token,
            epic_country: Some(country.to_owned()),
            result,
            epic_step,
            supplement: None,
            epic_history: None,
            steam: None,
            gog: None,
            unresolved_links: 0,
            games_for_farm: None,
            ended_fanatical: Vec::new(),
            news: None,
        }
    }
}

impl Runtime {
    pub(super) async fn run_epic_products(
        &self,
        fetcher: &dyn SourceFetcher,
        token: RunToken,
        settings: &AppSettings,
        mut listings: ListingReceiver,
    ) {
        let Some(country) = settings.epic_games_country.as_deref() else {
            return;
        };
        let primary = fetcher.check(EPIC, Some(country.to_owned())).await;
        let mut seen: HashSet<_> = primary
            .items
            .iter()
            .filter_map(|item| canonical_epic_product_url(&item.url))
            .collect();
        let (ack, applied) = oneshot::channel();
        if self
            .completions
            .send(CompletedCheck::epic(
                token,
                country,
                primary,
                EpicStep::Weekly(ack),
            ))
            .is_err()
        {
            return;
        }
        let Ok(weekly) = applied.await else { return };
        let check = async {
            let mut candidates = Vec::new();
            while let Some(group) = listings.recv().await {
                candidates.push(group);
            }
            // Read only after mixed results have been committed. No SQLite
            // lock is held for link resolution or any browser work.
            let urls = {
                let mut coordinator = self
                    .coordinator
                    .lock()
                    .map_err(|_| "monitor status lock is unavailable".to_string())?;
                if !coordinator.accepts(token) {
                    return Ok(None);
                }
                let db = self
                    .database
                    .lock()
                    .map_err(|_| "database lock is unavailable".to_string())?;
                let settings = db.settings().map_err(|e| e.to_string())?;
                if !settings.allows_source(EPIC)
                    || settings.epic_games_country.as_deref() != Some(country)
                {
                    return Ok(None);
                }
                // Later origin confirmations should wake up the next run
                // even when a slower, earlier batch supplied the new URL.
                coordinator.epic_products_collected(token);
                let waits = db
                    .pending_epic_products(country)
                    .map_err(|e| e.to_string())?;
                waits
                    .into_iter()
                    .chain(
                        candidates
                            .into_iter()
                            .filter(|(source, _)| settings.allows_source(*source))
                            .flat_map(|(_, products)| products),
                    )
                    .filter_map(|url| canonical_epic_product_url(&url))
                    .filter(|url| seen.insert(url.clone()))
                    .take(MAX_BATCH_URLS)
                    .collect::<Vec<_>>()
            };
            // A successful empty set initializes the separate silent baseline.
            Ok::<_, String>(Some(self.epic_regions.products(urls, country).await))
        };
        let (products, history) =
            tokio::join!(check, self.epic_history_evidence(fetcher, settings));
        let (supplement, decisions) = match products {
            Ok(Some(feed)) => feed,
            Ok(None) => return,
            Err(error) => {
                log::warn!("Failed to collect Epic product links: {error}");
                (
                    SourceCheckResult {
                        checked_sources: vec![EPIC],
                        failures: vec![super::SourceFailure {
                            source: EPIC,
                            reason: super::SourceFailureReason::Unknown,
                            message: "Failed to collect Epic product links".into(),
                        }],
                        ..Default::default()
                    },
                    Vec::new(),
                )
            }
        };
        let mut completed = CompletedCheck::epic(
            token,
            country,
            supplement,
            EpicStep::Products(weekly, decisions),
        );
        completed.epic_history = history;
        let _ = self.completions.send(completed);
    }
}
