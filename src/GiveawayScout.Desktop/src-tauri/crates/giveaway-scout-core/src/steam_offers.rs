//! Regional Steam Store lookup and verification of Free to Keep DLC packages.
//! PICS describes a package, while the Store selects which package and parent
//! game are currently available in the requested country.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use serde::Deserialize;
use time::OffsetDateTime;
use url::Url;

use crate::{
    GameStore, GiveawayItem, GiveawayKind, GiveawaySource, PageFetcher, SourceParseError,
    is_free_steam_keys_redirect, is_gamer_power_redirect, models::valid_store_country,
    sources::normalize_text, steam_store_app_id,
};

const STORE_ITEMS_URL: &str = "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/";
const MAX_APPS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamOffer {
    pub app_id: u32,
    pub package_id: u32,
    pub parent_id: u32,
    pub dlc_title: String,
    /// Absent when Steam explicitly marks the parent unavailable in this country.
    pub parent_title: Option<String>,
    pub deadline: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PicsPackage {
    pub id: u32,
    pub change_number: u32,
    pub appids: Vec<u32>,
    pub start: i64,
    pub expiry: i64,
    pub promotion: bool,
}

impl SteamOffer {
    /// Some(true) grants the game, Some(false) is eligible as DLC only.
    /// No decision means the package proof is missing or inconsistent.
    pub fn verify(&self, pics: &PicsPackage, now: i64) -> Option<bool> {
        if self.package_id == 0
            || self.app_id == 0
            || self.parent_id == 0
            || self.parent_id == self.app_id
            || pics.id != self.package_id
            || !pics.promotion
            || pics.change_number == 0
            || pics.start <= 0
            || pics.start > now
            || pics.expiry <= now
            || pics.expiry != self.deadline
            || pics.appids.contains(&0)
            || !pics.appids.contains(&self.app_id)
        {
            return None;
        }
        Some(self.parent_title.is_some() && pics.appids.contains(&self.parent_id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamStoreResult {
    Active(SteamOffer),
    /// The DLC itself is unavailable in the requested market.
    Unavailable,
    /// No current Free to Keep DLC package. Preserve normal key giveaways.
    Other,
    /// Incomplete or ambiguous response. Do not infer a grant or an absence.
    Unknown,
}

/// Trust only an actual Steam product URL or the result of a supported redirect.
/// The URL points to the DLC that must be claimed, never to its parent.
pub fn candidate_app_id(item: &GiveawayItem, resolved: Option<&str>) -> Option<u32> {
    if !item.is_dlc
        || item.kind != GiveawayKind::Giveaway
        || item.store != GameStore::Steam
        || item.mobile_platforms.is_mobile()
        || !matches!(
            item.source,
            GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower | GiveawaySource::SteamDb
        )
    {
        return None;
    }
    let id = if let Some(app) = steam_store_app_id(&item.url) {
        if resolved.is_some_and(|url| steam_store_app_id(url) != Some(app)) {
            return None;
        }
        app
    } else {
        if !is_free_steam_keys_redirect(&item.url) && !is_gamer_power_redirect(&item.url) {
            return None;
        }
        steam_store_app_id(resolved?)?
    };
    u32::try_from(id).ok()
}

pub(crate) fn catalog_url(apps: &[impl serde::Serialize], country: &str) -> String {
    let ids = apps
        .iter()
        .map(|app| serde_json::json!({"appid": app}))
        .collect::<Vec<_>>();
    let query = serde_json::json!({
        "ids": ids,
        "context": { "language": "english", "country_code": country },
        "data_request": { "include_all_purchase_options": true, "include_basic_info": true },
    });
    let mut url = Url::parse(STORE_ITEMS_URL).expect("valid Steam catalog endpoint");
    url.query_pairs_mut()
        .append_pair("input_json", &query.to_string());
    url.into()
}

#[derive(Deserialize)]
struct StoreResponse {
    response: StoreItems,
}

#[derive(Deserialize)]
struct StoreItems {
    // Decode rows separately. A broken response for one DLC must not invalidate
    // an unrelated offer returned in the same batch.
    store_items: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
pub(crate) struct StoreItem {
    id: u32,
    item_type: u32,
    appid: Option<u32>,
    success: u32,
    visible: Option<bool>,
    #[serde(rename = "type")]
    app_type: Option<u32>,
    name: Option<String>,
    #[serde(default)]
    unavailable_for_country_restriction: bool,
    #[serde(default)]
    unvailable_for_country_restriction: bool,
    #[serde(default)]
    is_coming_soon: bool,
    is_free: Option<bool>,
    #[serde(default)]
    is_free_temporarily: bool,
    related_items: Option<RelatedItems>,
    best_purchase_option: Option<PurchaseOption>,
    #[serde(default)]
    purchase_options: Vec<PurchaseOption>,
}

#[derive(Deserialize)]
struct RelatedItems {
    parent_appid: Option<u32>,
}

#[derive(Deserialize)]
struct PurchaseOption {
    packageid: Option<u32>,
    #[serde(default)]
    is_free_to_keep: bool,
    free_to_keep_ends: Option<i64>,
    final_price_in_cents: Option<StorePrice>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StorePrice {
    Integer(i64),
    Text(String),
}

impl StorePrice {
    fn is_zero(&self) -> bool {
        match self {
            Self::Integer(price) => *price == 0,
            Self::Text(price) => price == "0",
        }
    }
}

fn invalid(message: impl Into<String>) -> SourceParseError {
    SourceParseError::InvalidData {
        feed: "Steam",
        message: message.into(),
    }
}

pub(crate) fn single_app(page: &str) -> Result<StoreItem, SourceParseError> {
    let reply: StoreResponse = serde_json::from_str(page)
        .map_err(|error| invalid(format!("unexpected Steam catalog response: {error}")))?;
    let [app] = <[_; 1]>::try_from(reply.response.store_items)
        .map_err(|_| invalid("expected one Steam catalog item"))?;
    serde_json::from_value(app)
        .map_err(|error| invalid(format!("unexpected Steam catalog item: {error}")))
}

impl StoreItem {
    pub(crate) fn available_type(&self, expected: u64) -> Result<Option<u32>, SourceParseError> {
        if self.item_type != 0
            || u64::from(self.id) != expected
            || self.appid.is_some_and(|id| id != self.id)
        {
            return Err(invalid("Steam catalog item did not match the announcement"));
        }
        if self.unavailable_for_country_restriction
            || self.unvailable_for_country_restriction
            || (self.success == 15 && self.visible != Some(true))
        {
            return Ok(None);
        }
        if self.success != 1 || self.appid != Some(self.id) || self.visible.is_none() {
            return Err(invalid("Steam did not return the announced application"));
        }
        if self.visible == Some(false) || self.is_coming_soon {
            return Ok(None);
        }
        self.app_type
            .map(Some)
            .ok_or_else(|| invalid("Steam did not report an application type"))
    }

    pub(crate) fn title(&self) -> Result<String, SourceParseError> {
        self.name
            .as_deref()
            .and_then(|name| normalize_text(std::iter::once(name)))
            .ok_or_else(|| invalid("Steam did not report a title"))
    }

    pub(crate) fn free_to_keep(
        &self,
        now: OffsetDateTime,
    ) -> Result<Option<(u32, OffsetDateTime)>, SourceParseError> {
        let mut active = None;
        for option in self
            .purchase_options
            .iter()
            .chain(self.best_purchase_option.iter())
        {
            if !option.is_free_to_keep {
                continue;
            }
            let deadline = option
                .free_to_keep_ends
                .and_then(|epoch| OffsetDateTime::from_unix_timestamp(epoch).ok())
                .ok_or_else(|| invalid("Steam did not report a valid Free to Keep deadline"))?;
            if deadline <= now {
                continue;
            }
            if !option
                .final_price_in_cents
                .as_ref()
                .is_some_and(StorePrice::is_zero)
            {
                return Err(invalid(
                    "Steam Free to Keep package does not have a zero price",
                ));
            }
            let package_id = option
                .packageid
                .filter(|&id| id > 0)
                .ok_or_else(|| invalid("Steam did not identify the Free to Keep package"))?;
            let offer = (package_id, deadline);
            if active.is_some_and(|previous| previous != offer) {
                return Err(invalid("conflicting active Steam Free to Keep packages"));
            }
            active = Some(offer);
        }
        Ok(active)
    }

    fn dlc(&self, now: OffsetDateTime) -> Result<SteamStoreResult, SourceParseError> {
        match self.available_type(self.id.into())? {
            None => return Ok(SteamStoreResult::Unavailable),
            Some(4) => {}
            Some(_) => return Ok(SteamStoreResult::Other),
        }
        let Some((package_id, deadline)) = self.free_to_keep(now)? else {
            return Ok(SteamStoreResult::Other);
        };
        let parent_id = self
            .related_items
            .as_ref()
            .and_then(|items| items.parent_appid)
            .filter(|&id| id != 0 && id != self.id)
            .ok_or_else(|| invalid("invalid Steam parent"))?;
        Ok(SteamStoreResult::Active(SteamOffer {
            app_id: self.id,
            parent_id,
            package_id,
            deadline: deadline.unix_timestamp(),
            dlc_title: self.title()?,
            parent_title: None,
        }))
    }
}

type Entry = Arc<tokio::sync::Mutex<Option<Arc<StoreItem>>>>;

/// One coordinator batch only. Callers interpret the same catalog rows as
/// games, DLC, or parents and re-evaluate their deadlines on each use.
#[derive(Default)]
pub struct SteamCatalog {
    entries: Mutex<HashMap<(String, u64), Entry>>,
}

impl SteamCatalog {
    /// Price changes use the game's own licence, never a promotional sub.
    pub async fn news_game(
        &self,
        fetcher: &impl PageFetcher,
        country: &str,
        id: u32,
    ) -> Result<NewsGame, String> {
        let rows = self
            .lookup(fetcher, country, &[id], &AtomicUsize::new(0))
            .await?;
        let item = rows.get(&id).ok_or("missing Steam catalog row")?;
        if item.available_type(id.into()).map_err(|e| e.to_string())? != Some(0)
            || item.is_free_temporarily
            || item
                .purchase_options
                .iter()
                .chain(&item.best_purchase_option)
                .any(|p| p.is_free_to_keep)
        {
            return Ok(NewsGame::Unavailable);
        }
        let paid = item
            .best_purchase_option
            .as_ref()
            .and_then(|p| p.final_price_in_cents.as_ref())
            .is_some_and(|price| match price {
                StorePrice::Integer(n) => *n > 0,
                StorePrice::Text(s) => s.parse::<u64>().is_ok_and(|n| n > 0),
            });
        match (item.is_free, paid) {
            (Some(true), false) => Ok(NewsGame::Free(item.title().map_err(|e| e.to_string())?)),
            (Some(true), true) => Err("conflicting Steam prices".into()),
            (_, true) => Ok(NewsGame::Paid),
            _ => Ok(NewsGame::Unavailable),
        }
    }

    pub(crate) fn entry(&self, country: &str, app: u64) -> Entry {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((country.to_owned(), app))
            .or_default()
            .clone()
    }

    async fn lookup(
        &self,
        fetcher: &impl PageFetcher,
        country: &str,
        ids: &[u32],
        saved: &AtomicUsize,
    ) -> Result<HashMap<u32, Arc<StoreItem>>, String> {
        // All callers reserve distinct IDs in ascending order. Only unfilled
        // slots stay locked over I/O. Cancelling a request releases them, so
        // another worker can fetch the missing rows without waiting forever.
        debug_assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        let mut results = HashMap::new();
        let mut missing = Vec::new();
        let mut slots = Vec::new();
        for &id in ids {
            let slot = self.entry(country, id.into()).lock_owned().await;
            if let Some(app) = &*slot {
                results.insert(id, app.clone());
            } else {
                missing.push(id);
                slots.push(slot);
            }
        }
        if missing.is_empty() {
            saved.fetch_add(1, Ordering::Relaxed);
        } else {
            let mut rows = match catalog(fetcher, country, &missing).await {
                Ok(rows) => rows,
                // A failed request for unrelated IDs cannot invalidate known
                // rows. The caller treats every missing ID as unknown.
                Err(error) if !results.is_empty() => {
                    log::warn!("Steam catalog lookup incomplete: {error}");
                    return Ok(results);
                }
                Err(error) => return Err(error),
            };
            for (id, mut slot) in missing.into_iter().zip(slots) {
                if let Some(row) = rows.remove(&id) {
                    let app = Arc::new(row);
                    if app.available_type(id.into()).is_ok() {
                        *slot = Some(app.clone());
                    }
                    results.insert(id, app);
                }
            }
        }
        Ok(results)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NewsGame {
    Free(String),
    Paid,
    Unavailable,
}

async fn catalog(
    fetcher: &impl PageFetcher,
    country: &str,
    apps: &[u32],
) -> Result<HashMap<u32, StoreItem>, String> {
    let page = fetcher
        .get_text(&catalog_url(apps, country))
        .await
        .map_err(|error| error.to_string())?;
    let reply: StoreResponse =
        serde_json::from_str(&page).map_err(|_| "invalid Steam catalog response".to_owned())?;
    let mut results = HashMap::new();
    let mut seen = HashSet::new();
    for row in reply.response.store_items {
        let Some(id) = row["id"].as_u64().and_then(|id| u32::try_from(id).ok()) else {
            continue;
        };
        if !apps.contains(&id) {
            continue;
        }
        if !seen.insert(id) {
            results.remove(&id);
        } else if let Ok(app) = serde_json::from_value(row) {
            results.insert(id, app);
        }
    }
    Ok(results)
}

/// Query one small batch, then validate the distinct parent games in the
/// same country. Never rely on the Store's truncated package contents.
pub async fn store_offers(
    fetcher: &impl PageFetcher,
    country: &str,
    apps: &[u32],
) -> Result<HashMap<u32, SteamStoreResult>, String> {
    store_offers_in_batch(
        fetcher,
        country,
        apps,
        &SteamCatalog::default(),
        &AtomicUsize::default(),
    )
    .await
}

pub async fn store_offers_in_batch(
    fetcher: &impl PageFetcher,
    country: &str,
    apps: &[u32],
    batch: &SteamCatalog,
    saved: &AtomicUsize,
) -> Result<HashMap<u32, SteamStoreResult>, String> {
    if !valid_store_country(country) || apps.len() > MAX_APPS || apps.contains(&0) {
        return Err("invalid Steam country or app batch".to_owned());
    }
    if apps.is_empty() {
        return Ok(HashMap::new());
    }
    let mut ids = apps.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let items = batch.lookup(fetcher, country, &ids, saved).await?;
    let now = OffsetDateTime::now_utc();
    let mut results = HashMap::new();
    let mut parent_ids = Vec::new();
    for id in ids {
        let result = items
            .get(&id)
            .and_then(|app| app.dlc(now).ok())
            .unwrap_or(SteamStoreResult::Unknown);
        if let SteamStoreResult::Active(offer) = &result {
            parent_ids.push(offer.parent_id);
        }
        results.insert(id, result);
    }
    if !parent_ids.is_empty() {
        parent_ids.sort_unstable();
        parent_ids.dedup();
        // A failed parent lookup only affects offers that still need a
        // parent check. Keep explicit DLC restrictions from the first batch.
        let parents = batch
            .lookup(fetcher, country, &parent_ids, saved)
            .await
            .unwrap_or_else(|error| {
                log::warn!("Steam parent game lookup failed: {error}");
                HashMap::new()
            });
        for entry in results.values_mut() {
            let SteamStoreResult::Active(offer) = entry else {
                continue;
            };
            let Some(parent) = parents.get(&offer.parent_id) else {
                *entry = SteamStoreResult::Unknown;
                continue;
            };
            // A grant can itself make the base game appear free. Its is_free
            // flag is neither proof of inclusion nor a reason to reject it.
            match parent.available_type(offer.parent_id.into()) {
                Ok(Some(0)) => match parent.title() {
                    Ok(name) => offer.parent_title = Some(name),
                    Err(_) => *entry = SteamStoreResult::Unknown,
                },
                Ok(None) => {}
                _ => *entry = SteamStoreResult::Unknown,
            }
        }
    }
    Ok(results)
}
