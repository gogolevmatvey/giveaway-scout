//! A foreign catalogue can establish that two delivered posts covered one
//! promotion. It cannot certify availability in the user's store.
use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, Transaction, params};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{
    Offer, is_listing, merge, notification_title, offer_identity, offers, parse_source,
    product_slug, title_key,
};
use crate::{Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, StorageError};

const LINK_LIMIT: usize = 10;
const PAIR_PREFIX: &str = "pair:epic:";

struct Post {
    campaign: String,
    source: GiveawaySource,
    url: String,
    slug: Option<String>,
    title: String,
    seen: OffsetDateTime,
}

fn posts(db: &Connection) -> Result<Vec<Post>, StorageError> {
    let mut statement = db.prepare(
        "SELECT m.campaign_id,m.source,m.url,r.resolved_url,m.title,t.first_seen_utc,r.retry_after_utc
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         JOIN notification_history h ON h.id=c.anchor_history_id
         JOIN tracked_giveaways t ON t.tracking_key=m.tracking_key
         LEFT JOIN redirect_cache r ON r.original_url=m.url
         WHERE m.source IN ('giveeClub','gamerPower') AND m.source_id NOT LIKE 'archived:%'
           AND m.kind='giveaway' AND m.store='epicGames' AND m.mobile_platforms='none' AND NOT m.is_dlc
           AND h.source=m.source AND h.kind='giveaway' AND h.store='epicGames'
           AND h.delivery_state='delivered' AND (c.origin_source IS NULL OR c.origin_source=m.source)
           AND c.expires_at_utc IS NULL AND c.epic_country IS NULL
           AND NOT EXISTS(SELECT 1 FROM campaign_members other
               WHERE other.campaign_id=c.id AND other.tracking_key<>m.tracking_key)
         ORDER BY r.updated_at_utc, h.rowid DESC",
    )?;
    let mut rows = statement.query([])?;
    let mut posts = Vec::new();
    let now = OffsetDateTime::now_utc();
    while let Some(row) = rows.next()? {
        let Some(source) = parse_source(&row.get::<_, String>(1)?) else {
            continue;
        };
        let Ok(seen) = OffsetDateTime::parse(&row.get::<_, String>(5)?, &Rfc3339) else {
            continue;
        };
        let url: String = row.get(2)?;
        let cached: Option<String> = row.get(3)?;
        let resolved = cached.as_deref().filter(|value| *value != url);
        let direct = product_slug(&url);
        let target = resolved.and_then(product_slug);
        if (resolved.is_some() && target.is_none())
            || direct
                .as_ref()
                .zip(target.as_ref())
                .is_some_and(|(a, b)| a != b)
        {
            continue;
        }
        let slug = direct.or(target);
        if slug.is_none()
            && (crate::known_destination(&url).and_then(|id| id.origin_source) != Some(source)
                || row.get::<_, Option<String>>(6)?.is_some_and(|value| {
                    OffsetDateTime::parse(&value, &Rfc3339).is_ok_and(|retry| now < retry)
                }))
        {
            continue;
        }
        let title: String = row.get(4)?;
        posts.push(Post {
            campaign: row.get(0)?,
            source,
            url,
            slug,
            title: title_key(notification_title(
                source,
                GiveawayKind::Giveaway,
                GameStore::EpicGames,
                &title,
            )),
            seen,
        });
    }
    Ok(posts)
}

// Titles prioritize requests, but never exclude translated or renamed posts.
// Only verified product links and the promotion period can establish a pair.
fn lookup_links(db: &Connection) -> Result<Option<Vec<String>>, StorageError> {
    let posts = posts(db)?;
    if !posts.iter().any(|post| post.source != posts[0].source) {
        return Ok(None);
    }
    let titles = posts
        .iter()
        .map(|p| (p.source, p.title.as_str()))
        .collect::<HashSet<_>>();
    let mut products = HashMap::new();
    let mut needs_catalogue = false;
    let mut links = Vec::new();
    let mut other_titles = Vec::new();
    for post in &posts {
        if let Some(slug) = &post.slug {
            needs_catalogue |= *products.entry(slug).or_insert(post.source) != post.source;
            continue;
        }
        let opposite = if post.source == GiveawaySource::GamerPower {
            GiveawaySource::GiveeClub
        } else {
            GiveawaySource::GamerPower
        };
        if links.contains(&post.url) || other_titles.contains(&post.url) {
            continue;
        }
        if !post.title.is_empty() && titles.contains(&(opposite, post.title.as_str())) {
            links.push(post.url.clone());
            if links.len() == LINK_LIMIT {
                break;
            }
        } else if other_titles.len() < LINK_LIMIT {
            other_titles.push(post.url.clone());
        }
    }
    links.extend(other_titles.into_iter().take(LINK_LIMIT - links.len()));
    Ok((needs_catalogue || !links.is_empty()).then_some(links))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Period {
    start: OffsetDateTime,
    end: OffsetDateTime,
}

impl Period {
    fn contains(self, seen: OffsetDateTime) -> bool {
        self.start <= seen && seen < self.end
    }

    fn key(self, slug: &str, campaign: &str) -> String {
        format!(
            "{PAIR_PREFIX}{slug}:{}:{}:{campaign}",
            self.start.unix_timestamp_nanos(),
            self.end.unix_timestamp_nanos()
        )
    }
}

fn periods(
    db: &Connection,
    evidence: &[GiveawayItem],
) -> Result<HashMap<String, HashSet<Period>>, StorageError> {
    let mut periods = HashMap::<String, HashSet<Period>>::new();
    for offer in offers(db, None, None)? {
        if offer
            .country
            .as_deref()
            .is_some_and(crate::models::valid_store_country)
        {
            periods.entry(offer.slug).or_default().insert(Period {
                start: offer.start,
                end: offer.end,
            });
        }
    }
    for item in evidence {
        if item.source == GiveawaySource::EpicGamesStore
            && item.kind == GiveawayKind::Giveaway
            && item.store == GameStore::EpicGames
            && !item.is_dlc
            && !item.mobile_platforms.is_mobile()
            && let Some((_, slug, start)) = offer_identity(&item.source_id, &item.url)
            && let Some(end) = item
                .details
                .as_deref()
                .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
            && start < end
        {
            periods
                .entry(slug)
                .or_default()
                .insert(Period { start, end });
        }
    }
    Ok(periods)
}

impl Database {
    /// None means there is no pair to investigate. An empty list means the
    /// links already match, so only the official period still needs checking.
    pub fn epic_history_lookup(&self) -> Result<Option<Vec<String>>, StorageError> {
        lookup_links(&self.connection)
    }

    /// Reconcile visible aliases only. Never import foreign offers, create
    /// notifications or set the user's store, canonical link or deadline.
    pub fn reconcile_epic_history(&self, evidence: &[GiveawayItem]) -> Result<usize, StorageError> {
        let tx = self.connection.unchecked_transaction()?;
        let mut by_slug: HashMap<String, Vec<Post>> = HashMap::new();
        for mut post in posts(&tx)? {
            if let Some(slug) = post.slug.take() {
                by_slug.entry(slug).or_default().push(post);
            }
        }
        by_slug.retain(|_, posts| posts.iter().any(|post| post.source != posts[0].source));
        if by_slug.is_empty() {
            tx.commit()?;
            return Ok(0);
        }
        let mut merged = 0;
        for (slug, periods) in periods(&tx, evidence)? {
            let Some(posts) = by_slug.get(&slug) else {
                continue;
            };
            for &period in &periods {
                let mut candidates = posts.iter().filter(|post| period.contains(post.seen));
                let (Some(a), Some(b), None) =
                    (candidates.next(), candidates.next(), candidates.next())
                else {
                    continue;
                };
                if a.source == b.source
                    || periods.iter().any(|&other| {
                        other != period && (other.contains(a.seen) || other.contains(b.seen))
                    })
                {
                    continue;
                }
                let campaign = merge(&tx, &a.campaign, &b.campaign)?;
                tx.execute(
                    "UPDATE campaigns SET identity=?1 WHERE id=?2",
                    params![period.key(&slug, &campaign), campaign],
                )?;
                merged += 1;
            }
        }
        tx.commit()?;
        Ok(merged)
    }
}

// A refresh must not detach the second wrapper or replace the anchor metadata.
pub(in crate::storage::campaigns) fn retains(
    identity: Option<&str>,
    item: &GiveawayItem,
    previous_url: &str,
    resolved: Option<&str>,
) -> bool {
    let Some((slug, _)) = identity
        .and_then(|key| key.strip_prefix(PAIR_PREFIX))
        .and_then(|key| key.split_once(':'))
    else {
        return false;
    };
    if !is_listing(item) {
        return false;
    }
    let direct = product_slug(&item.url);
    let target = resolved.filter(|url| *url != item.url);
    let resolved_slug = target.and_then(product_slug);
    if target.is_some() && resolved_slug.is_none() {
        return false;
    }
    if direct.is_none() && resolved_slug.is_none() {
        // A locale switch does not change the numeric Givee Club event ID.
        return item.url == previous_url
            || (item.source == GiveawaySource::GiveeClub
                && crate::known_destination(previous_url)
                    .zip(crate::known_destination(&item.url))
                    .is_some_and(|(previous, current)| {
                        previous.origin_source == Some(GiveawaySource::GiveeClub)
                            && previous.key == current.key
                    }));
    }
    direct.as_deref().is_none_or(|value| value == slug)
        && resolved_slug.as_deref().is_none_or(|value| value == slug)
}

// One member alone cannot promote the pair to an unrelated local campaign.
pub(super) fn permits_offer(
    tx: &Transaction<'_>,
    campaign: &str,
    offer: &Offer,
) -> Result<bool, StorageError> {
    let identity: Option<String> = tx.query_row(
        "SELECT identity FROM campaigns WHERE id=?1",
        [campaign],
        |row| row.get(0),
    )?;
    let Some(key) = identity.filter(|key| key.starts_with(PAIR_PREFIX)) else {
        return Ok(true);
    };
    let period = Period {
        start: offer.start,
        end: offer.end,
    };
    Ok(key == period.key(&offer.slug, campaign))
}
