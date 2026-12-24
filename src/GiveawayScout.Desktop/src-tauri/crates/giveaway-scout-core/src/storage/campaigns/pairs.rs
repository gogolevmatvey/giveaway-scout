//! A product page is not a permanent giveaway ID. Only join a specific pair
//! of near-simultaneous listings when neither has a verified offer identity.
use rusqlite::{OptionalExtension, Transaction, params};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

use super::{merge, steam, synchronize};
use crate::{StorageError, fanatical_game_slug};

#[derive(PartialEq)]
enum Product {
    Steam(u64),
    Fanatical(String),
}

fn product(url: &str, resolved: Option<&str>) -> Option<Product> {
    let direct = fanatical_game_slug(url);
    let slug = resolved.and_then(fanatical_game_slug);
    if direct.is_some() && resolved.is_some() && direct != slug {
        return None;
    }
    if let Some(app) = steam::listing_app(url, resolved) {
        return (slug.is_none() && direct.is_none()).then_some(Product::Steam(app));
    }
    slug.or(direct).map(Product::Fanatical)
}

pub(super) fn same_product(url: &str, resolved: Option<&str>, canonical: &str) -> bool {
    product(url, resolved).is_some_and(|p| Some(p) == product(canonical, None))
}

pub(in crate::storage) enum Check<'a> {
    Discovery,
    Retry(&'a str),
    History,
}

// The feeds can disappear and reappear. Use the original first sighting,
// never the most recent refresh or the time a redirect finally resolved.
const LISTINGS: &str = "
    SELECT m.tracking_key,m.campaign_id,m.source,c.title,m.url,r.resolved_url,
           COALESCE(t.first_seen_utc,h.received_at_utc),c.anchor_history_id IS NOT NULL,m.title,m.is_dlc
    FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
    LEFT JOIN redirect_cache r ON r.original_url=m.url
    LEFT JOIN tracked_giveaways t ON t.tracking_key=m.tracking_key
    LEFT JOIN notification_history h ON h.id=c.anchor_history_id
    WHERE m.source IN ('freeSteamKeys','gamerPower') AND m.kind='giveaway'
      AND m.store='steam' AND m.mobile_platforms='none' AND m.source_id NOT LIKE 'archived:%'
      AND c.expires_at_utc IS NULL AND (c.identity LIKE 'local:%' OR c.identity LIKE 'gamerPower:%'
                                       OR c.identity LIKE 'dlc:gamerPower:%')
      AND NOT EXISTS(SELECT 1 FROM campaign_members x
                     WHERE x.campaign_id=c.id AND x.tracking_key<>m.tracking_key)";

struct Listing {
    key: String,
    campaign: String,
    source: String,
    title: String,
    product: Product,
    seen: OffsetDateTime,
    visible: bool,
    is_dlc: bool,
}

// With the same Steam app and observation window, one feed may omit
// the game's subtitle in "Series: Subtitle - Add-on". Both the series
// and the whole add-on name must still match.
fn same_dlc_title(left: &str, right: &str) -> bool {
    let (Some((series, a)), Some((other_series, b))) =
        (left.split_once(": "), right.split_once(": "))
    else {
        return false;
    };
    if series.is_empty() || series != other_series || a.is_empty() || b.is_empty() {
        return false;
    }
    [" - ", " – ", " — "].iter().any(|separator| {
        a.split_once(separator).is_some_and(|(_, name)| name == b)
            || b.split_once(separator).is_some_and(|(_, name)| name == a)
    })
}

fn listing(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Listing>> {
    // Older profiles may lack device metadata even on a labelled mobile offer.
    if crate::sources::mobile_title(&row.get::<_, String>(8)?).is_some() {
        return Ok(None);
    }
    let url = row.get::<_, String>(4)?;
    let resolved = row.get::<_, Option<String>>(5)?;
    let Some(product) = product(&url, resolved.as_deref()) else {
        return Ok(None);
    };
    let Some(seen) = row
        .get::<_, Option<String>>(6)?
        .and_then(|at| OffsetDateTime::parse(&at, &Rfc3339).ok())
    else {
        return Ok(None);
    };
    Ok(Some(Listing {
        key: row.get(0)?,
        campaign: row.get(1)?,
        source: row.get(2)?,
        title: row
            .get::<_, String>(3)?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase(),
        product,
        seen,
        visible: row.get(7)?,
        is_dlc: row.get(9)?,
    }))
}

pub(in crate::storage) fn reconcile(
    tx: &Transaction<'_>,
    tracking: &str,
    check: Check<'_>,
) -> Result<bool, StorageError> {
    let Some(current) = tx
        .prepare(&format!("{LISTINGS} AND m.tracking_key=?1"))?
        .query_row([tracking], listing)
        .optional()?
        .flatten()
    else {
        return Ok(false);
    };
    if current.title.is_empty()
        || (matches!(check, Check::History) && !current.visible)
        || ((current.is_dlc || matches!(check, Check::Discovery))
            && matches!(current.product, Product::Fanatical(_)))
    {
        return Ok(false);
    }
    // Narrow the search in SQLite and compare exact timestamps in Rust so
    // rounding to milliseconds cannot change the inclusive one-hour boundary.
    let mut statement = tx.prepare(&format!("{LISTINGS}
        AND c.anchor_history_id IS NOT NULL AND m.tracking_key<>?1 AND m.is_dlc=?3
        AND ABS(julianday(COALESCE(t.first_seen_utc,h.received_at_utc))-julianday(?2))*86400 < 3601"))?;
    let mut candidate = None;
    for row in statement.query_map(
        params![tracking, current.seen.format(&Rfc3339)?, current.is_dlc],
        listing,
    )? {
        let Some(other) = row? else { continue };
        if current.product != other.product
            || (current.title != other.title
                && !(current.is_dlc && same_dlc_title(&current.title, &other.title)))
            || (current.seen - other.seen).abs() > Duration::hours(1)
        {
            continue;
        }
        if candidate.is_some() || current.source == other.source {
            return Ok(false);
        }
        candidate = Some(other);
    }
    let Some(other) = candidate else {
        return Ok(false);
    };
    if let Check::Retry(partner) = check
        && partner != other.key
    {
        return Ok(false);
    }
    let (url, origin) = match current.product {
        Product::Steam(app) => {
            // Consult the observed interval, including packages since removed
            // from SteamDB. A later offer cannot invalidate an older pair.
            let ambiguous: bool = tx.query_row(
                "SELECT COUNT(*)>1 OR COUNT(CASE WHEN julianday(c.expires_at_utc)<=julianday(?3) THEN 1 END)>0
                 FROM campaigns c JOIN campaign_members m ON m.campaign_id=c.id
                 JOIN steam_campaign_observations o ON o.tracking_key=m.tracking_key
                 WHERE c.identity GLOB ?1 AND m.source='steamDb'
                   AND julianday(o.observed_since_utc)<=julianday(?3)
                   AND (o.absent_at_utc IS NULL OR julianday(o.absent_at_utc)>=julianday(?2))
                   AND julianday(c.expires_at_utc)>julianday(?2)",
                params![
                    format!("steam:freeToKeep:{app}:*"),
                    current.seen.min(other.seen).format(&Rfc3339)?,
                    current.seen.max(other.seen).format(&Rfc3339)?
                ],
                |r| r.get(0),
            )?;
            if ambiguous {
                return Ok(false);
            }
            (format!("https://store.steampowered.com/app/{app}/"), None)
        }
        Product::Fanatical(slug) => (
            format!("https://www.fanatical.com/en/game/{slug}"),
            Some("Fanatical"),
        ),
    };
    let id = merge(tx, &current.campaign, &other.campaign)?;
    tx.execute(
        "UPDATE campaigns SET identity='pair:' || id, url=?1,origin_source=NULL,origin_name=?2,
            direct_metadata=0 WHERE id=?3",
        params![url, origin, id],
    )?;
    synchronize(tx, &id)?;
    Ok(true)
}

pub(in crate::storage) fn migrate(tx: &Transaction<'_>) -> Result<(), StorageError> {
    let keys = {
        let mut stmt = tx.prepare(&format!(
            "{LISTINGS} AND m.source='freeSteamKeys' AND c.anchor_history_id IS NOT NULL"
        ))?;
        stmt.query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
    };
    for key in keys {
        reconcile(tx, &key, Check::History)?;
    }
    Ok(())
}
