use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use futures_util::{StreamExt, stream};
use tokio::time::{Instant, timeout, timeout_at};

use super::{PageFetcher, SourceCheckResult, check_feed};
use crate::{
    Database, GameStore, GiveawayItem, GiveawaySource, StorageError,
    sources::{games_for_farm_page_url, parse_games_for_farm_store},
};

// Detail pages are optional. A slow site must not hold up the whole feed
// for the HTTP retry window of every giveaway.
const DETAIL_BUDGET: Duration = Duration::from_secs(12);
const PAGE_TIMEOUT: Duration = Duration::from_secs(4);
const HISTORY_BATCH: usize = 3;

#[derive(Default)]
pub struct GamesForFarmCheck {
    cached: HashMap<String, GameStore>,
    retries: HashMap<String, i64>,
    history: Vec<String>,
    attempted: HashMap<String, GameStore>,
}

fn detail_url(item: &GiveawayItem) -> Option<String> {
    if item.source != GiveawaySource::GamesForFarm || item.is_hidden_games_for_farm_adult() {
        return None;
    }
    games_for_farm_page_url(&item.url)
}

impl GamesForFarmCheck {
    /// Snapshot before network I/O. Only a still-current check may commit its results.
    pub fn from_database(database: &Database) -> Result<Self, StorageError> {
        Ok(Self {
            cached: database.games_for_farm_stores()?,
            retries: database.games_for_farm_retries()?,
            history: database.games_for_farm_history_pages()?,
            attempted: HashMap::new(),
        })
    }

    pub fn apply(&self, database: &mut Database) -> Result<(), StorageError> {
        if self.attempted.is_empty() {
            return Ok(());
        }
        database.apply_games_for_farm_stores(&self.attempted)
    }

    fn pending_pages(&self, items: &[GiveawayItem]) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut uncached =
            |page: &String| !self.cached.contains_key(page) && seen.insert(page.clone());
        let mut pages: Vec<_> = items
            .iter()
            .filter_map(detail_url)
            .filter(&mut uncached)
            .collect();
        pages.extend(
            self.history
                .iter()
                .filter_map(|url| games_for_farm_page_url(url))
                .filter(uncached)
                .take(HISTORY_BATCH),
        );
        // A slow group at the head of the feed can consume the whole budget.
        // Give untried pages the next turn, preserving feed order for ties.
        pages.sort_by_key(|page| self.retries.get(page).copied());
        pages
    }

    pub async fn check(&mut self, fetcher: &impl PageFetcher) -> SourceCheckResult {
        let mut result = check_feed(fetcher, GiveawaySource::GamesForFarm, None).await;
        if !result.failures.is_empty() {
            return result;
        }

        let pages = self.pending_pages(&result.items);
        let deadline = Instant::now() + DETAIL_BUDGET;
        let mut requests = stream::iter(pages)
            .map(|page| async move {
                let store = match timeout(PAGE_TIMEOUT, fetcher.get_text(&page)).await {
                    Ok(Ok(html)) => parse_games_for_farm_store(&html),
                    _ => GameStore::Unknown,
                };
                (page, store)
            })
            .buffer_unordered(2);
        while let Ok(Some((page, store))) = timeout_at(deadline, requests.next()).await {
            self.attempted.insert(page, store);
        }
        for item in &mut result.items {
            if let Some(page) = detail_url(item)
                && let Some(store) = self.cached.get(&page).or_else(|| self.attempted.get(&page))
            {
                item.store = *store;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_games_for_farm;

    #[test]
    fn slow_pages_cannot_permanently_block_later_cards_or_history() {
        let mut db = Database::open_in_memory().unwrap();
        let page = |id| format!("https://give.gamesforfarm.com/game?n={id}");
        let html: String = (1..=7)
            .map(|id| format!(r#"<div class="razdachi__card"><a class="card-content__title" href="/game?n={id}">Game</a></div>"#))
            .collect();
        let items = parse_games_for_farm(&html).unwrap();
        db.apply_games_for_farm_stores(&(1..=6).map(|id| (page(id), GameStore::Unknown)).collect())
            .unwrap();
        let mut check = GamesForFarmCheck::from_database(&db).unwrap();
        check.history = (7..=11).map(page).collect();
        let queue = check.pending_pages(&items);
        assert_eq!(&queue[..4], &[page(7), page(8), page(9), page(10)]);
        assert_eq!(queue.len(), 7 + HISTORY_BATCH);
    }
}
