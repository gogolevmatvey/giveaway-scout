//! A GOG product can be free more than once. Keep period evidence on the
//! individual listing, independently of the most recently observed banner.
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

use super::{archive_member, merge, synchronize};
use crate::storage::now_utc;
use crate::{
    AppSettings, Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, StorageError,
};

pub(in crate::storage) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS gog_links (
    original_url TEXT PRIMARY KEY, slug TEXT, checked_at_utc TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS gog_banner (
    id INTEGER PRIMARY KEY CHECK(id=1), slug TEXT NOT NULL, product_id TEXT NOT NULL,
    expires_at_utc TEXT NOT NULL, checked_at_utc TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS gog_offers (
    tracking_key TEXT PRIMARY KEY REFERENCES campaign_members(tracking_key) ON DELETE CASCADE,
    slug TEXT NOT NULL, product_id TEXT NOT NULL, expires_at_utc TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS gog_waits (
    notification_id TEXT PRIMARY KEY REFERENCES notification_history(id) ON DELETE CASCADE,
    partner TEXT NOT NULL, due_utc TEXT NOT NULL
);";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GogOffer {
    pub slug: String,
    pub product_id: String,
    pub expires_at_utc: String,
}

pub struct GogRetry {
    pub id: String,
    pub urls: Vec<String>,
}

pub fn is_listing(item: &GiveawayItem) -> bool {
    item.store == GameStore::Gog
        && item.kind == GiveawayKind::Giveaway
        && matches!(
            item.source,
            GiveawaySource::GiveeClub | GiveawaySource::GamerPower
        )
        && !item.is_dlc
        && !item.mobile_platforms.is_mobile()
        && !key_offer(&item.title)
}

fn key_offer(title: &str) -> bool {
    let title = title.to_ascii_lowercase();
    [
        " key giveaway",
        " keys giveaway",
        " cdkey",
        " code giveaway",
    ]
    .iter()
    .any(|marker| title.contains(marker))
}

pub(in crate::storage) enum Decision {
    Ordinary,
    Merged,
    Wait(String),
}

struct Post {
    key: String,
    campaign: String,
    source: String,
    title: String,
    url: String,
    seen: OffsetDateTime,
    visible: bool,
    slug: Option<String>,
    product: Option<String>,
    end: Option<OffsetDateTime>,
}

impl Post {
    fn compatible(&self, other: &Self) -> bool {
        if self.key == other.key
            || [
                "deluxe",
                "ultimate",
                "edition",
                "remastered",
                "goty",
                "collector's",
                "издание",
            ]
            .iter()
            .any(|label| {
                self.title.split_whitespace().any(|word| word == *label)
                    != other.title.split_whitespace().any(|word| word == *label)
            })
            || self
                .slug
                .as_ref()
                .zip(other.slug.as_ref())
                .is_some_and(|(a, b)| a != b)
            || self
                .product
                .as_ref()
                .zip(other.product.as_ref())
                .is_some_and(|(a, b)| a != b)
            || self
                .end
                .or(other.end)
                .is_some_and(|end| end <= self.seen.max(other.seen))
        {
            return false;
        }
        match (self.end, other.end) {
            (Some(a), Some(b)) => a == b,
            _ => (self.seen - other.seen).abs() <= Duration::hours(24),
        }
    }

    fn instructions(&self) -> String {
        if self.source == "gamerPower"
            && let Ok(url) = url::Url::parse(&self.url)
            && crate::is_gamer_power_redirect(&self.url)
            && let Some(slug) = crate::campaign_identity::gamer_power_giveaway_slug(url.path())
        {
            return format!("https://www.gamerpower.com/{slug}");
        }
        self.url.clone()
    }
}

// Only standalone listings can participate. An expired pair, DLC or a post
// already associated with another campaign can never become a third member.
fn posts(db: &Connection) -> Result<Vec<Post>, StorageError> {
    let mut stmt = db.prepare(
        "SELECT m.tracking_key,c.id,m.source,c.title,m.url,t.first_seen_utc,
                c.anchor_history_id IS NOT NULL,l.slug,o.product_id,o.expires_at_utc,m.title
         FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         JOIN tracked_giveaways t ON t.tracking_key=m.tracking_key
         LEFT JOIN gog_links l ON l.original_url=m.url
         LEFT JOIN gog_offers o ON o.tracking_key=m.tracking_key
         WHERE m.source IN ('giveeClub','gamerPower') AND m.source_id NOT LIKE 'archived:%'
           AND m.store='gog' AND m.kind='giveaway' AND m.mobile_platforms='none' AND NOT m.is_dlc
           AND c.store='gog' AND c.kind='giveaway' AND c.identity NOT LIKE 'pair:%'
           AND (c.anchor_history_id IS NULL OR EXISTS (SELECT 1 FROM notification_history h
                WHERE h.id=c.anchor_history_id AND h.tracking_key=m.tracking_key))
           AND (c.origin_source IS NULL OR c.origin_source=m.source)
           AND (l.slug IS NULL OR l.slug<>'') AND (o.slug IS NULL OR o.slug=l.slug)
           AND NOT EXISTS (SELECT 1 FROM campaign_members x
              WHERE x.campaign_id=m.campaign_id AND x.tracking_key<>m.tracking_key)
         ORDER BY t.rowid",
    )?;
    let mut result = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(seen) = OffsetDateTime::parse(&row.get::<_, String>(5)?, &Rfc3339) else {
            continue;
        };
        if key_offer(&row.get::<_, String>(10)?) {
            continue;
        }
        let end = match row.get::<_, Option<String>>(9)? {
            None => None,
            Some(s) => match OffsetDateTime::parse(&s, &Rfc3339) {
                Ok(at) => Some(at),
                Err(_) => continue,
            },
        };
        result.push(Post {
            key: row.get(0)?,
            campaign: row.get(1)?,
            source: row.get(2)?,
            title: row
                .get::<_, String>(3)?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase(),
            url: row.get(4)?,
            seen,
            visible: row.get(6)?,
            slug: row.get(7)?,
            product: row.get(8)?,
            end,
        });
    }
    Ok(result)
}

fn partner<'a>(post: &Post, all: &'a [Post]) -> Option<&'a Post> {
    let mut matches = all
        .iter()
        .filter(|other| other.slug.is_some() && post.compatible(other));
    let other = matches.next()?;
    (matches.next().is_none() && other.source != post.source).then_some(other)
}

fn pair(tx: &Transaction<'_>, a: &Post, b: &Post) -> Result<(), StorageError> {
    let first = if a.seen < b.seen || (a.seen == b.seen && a.visible) {
        a
    } else {
        b
    };
    let id = merge(tx, &a.campaign, &b.campaign)?;
    // Imported profiles can have a different insertion order.
    if a.visible && b.visible {
        tx.execute("UPDATE campaigns SET anchor_history_id=COALESCE((
            SELECT h.id FROM notification_history h JOIN notification_campaigns n ON n.notification_id=h.id
            WHERE n.campaign_id=?1 AND h.tracking_key=?2 LIMIT 1),anchor_history_id) WHERE id=?1",params![id,first.key])?;
    }
    let end = a
        .end
        .or(b.end)
        .map(|time| time.format(&Rfc3339))
        .transpose()?;
    tx.execute(
        "UPDATE campaigns SET identity='pair:gog:' || ?1 || ':' || id,url=?2,
         origin_source=NULL,origin_name=NULL,expires_at_utc=?3 WHERE id=?4",
        params![a.slug, first.instructions(), end, id],
    )?;
    tx.execute(
        "DELETE FROM gog_waits WHERE notification_id IN
        (SELECT notification_id FROM notification_campaigns WHERE campaign_id=?1)",
        [&id],
    )?;
    synchronize(tx, &id)
}

pub(in crate::storage) fn reconcile(
    tx: &Transaction<'_>,
    key: &str,
    can_wait: bool,
) -> Result<Decision, StorageError> {
    let all = posts(tx)?;
    let Some(post) = all.iter().find(|p| p.key == key) else {
        return Ok(Decision::Ordinary);
    };
    if post.slug.is_some()
        && let Some(other) = partner(post, &all)
        && partner(other, &all).is_some_and(|back| back.key == key)
    {
        pair(tx, post, other)?;
        return Ok(Decision::Merged);
    }
    // A name can postpone a second alert, never establish equality.
    if can_wait && !post.title.is_empty() {
        let mut candidates = all.iter().filter(|other| {
            other.visible
                && other.source != post.source
                && other.title == post.title
                && (post.slug.is_none() || other.slug.is_none())
                && post.compatible(other)
        });
        if let Some(other) = candidates.next()
            && candidates.next().is_none()
        {
            return Ok(Decision::Wait(other.key.clone()));
        }
    }
    Ok(Decision::Ordinary)
}

pub(in crate::storage) fn observe(
    tx: &Transaction<'_>,
    key: &str,
    now: &str,
) -> Result<(), StorageError> {
    // A newly observed banner cannot assign today's deadline to old history.
    tx.execute(
        "INSERT OR IGNORE INTO gog_offers(tracking_key,slug,product_id,expires_at_utc)
         SELECT m.tracking_key,b.slug,b.product_id,b.expires_at_utc
         FROM campaign_members m JOIN tracked_giveaways t ON t.tracking_key=m.tracking_key
         JOIN gog_links l ON l.original_url=m.url JOIN gog_banner b ON b.slug=l.slug
         JOIN campaigns c ON c.id=m.campaign_id
         WHERE m.tracking_key=?1 AND julianday(t.first_seen_utc)>=julianday(?2,'-24 hours')
           AND julianday(b.checked_at_utc)>=julianday(?2,'-10 minutes')
           AND julianday(b.expires_at_utc)>julianday(?2)
           AND (c.expires_at_utc IS NULL OR c.expires_at_utc=b.expires_at_utc)",
        params![key, now],
    )?;
    tx.execute("UPDATE campaigns SET expires_at_utc=(SELECT expires_at_utc FROM gog_offers WHERE tracking_key=?1)
        WHERE id=(SELECT campaign_id FROM campaign_members WHERE tracking_key=?1)
          AND identity LIKE 'pair:gog:%' AND expires_at_utc IS NULL", [key])?;
    Ok(())
}

impl Database {
    /// URLs are immutable event references for historical repair. A failed
    /// request has a short negative cache; it must not starve older pairs.
    pub fn gog_history_urls(&self) -> Result<Vec<String>, StorageError> {
        let mut stmt = self.connection.prepare(
            "SELECT DISTINCT m.url FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
             LEFT JOIN gog_links l ON l.original_url=m.url
             WHERE m.store='gog' AND m.kind='giveaway' AND NOT m.is_dlc AND m.mobile_platforms='none'
               AND m.source IN ('giveeClub','gamerPower') AND m.source_id NOT LIKE 'archived:%'
               AND c.anchor_history_id IS NOT NULL AND c.identity NOT LIKE 'pair:%'
               AND l.slug IS NULL AND (l.checked_at_utc IS NULL OR julianday(l.checked_at_utc)<=julianday('now','-15 minutes'))
               AND EXISTS(SELECT 1 FROM campaign_members x JOIN campaigns o ON o.id=x.campaign_id
                   WHERE x.store='gog' AND x.kind='giveaway' AND NOT x.is_dlc AND x.mobile_platforms='none'
                   AND x.source IN ('giveeClub','gamerPower') AND x.source<>m.source
                   AND o.identity NOT LIKE 'pair:%' AND o.anchor_history_id IS NOT NULL)
             ORDER BY l.checked_at_utc, m.rowid DESC LIMIT 6")?;
        Ok(stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }

    pub fn gog_lookup_due(&self, url: &str) -> Result<bool, StorageError> {
        Ok(self.connection.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM gog_links WHERE original_url=?1
              AND julianday(checked_at_utc)>julianday('now',CASE WHEN slug IS NULL THEN '-15 minutes' ELSE '-24 hours' END))",
            [url],|r|r.get(0))?)
    }

    pub fn record_gog_checks(
        &self,
        links: &[(String, Option<String>)],
        active: Option<&GogOffer>,
    ) -> Result<(), StorageError> {
        let tx = self.connection.unchecked_transaction()?;
        let now = now_utc()?;
        for (url, slug) in links {
            tx.execute(
                "INSERT INTO gog_links(original_url,slug,checked_at_utc) VALUES(?1,?2,?3)
                ON CONFLICT(original_url) DO UPDATE SET checked_at_utc=excluded.checked_at_utc,
                slug=CASE WHEN gog_links.slug IS NOT NULL AND gog_links.slug<>excluded.slug THEN ''
                          ELSE COALESCE(excluded.slug,gog_links.slug) END",
                params![url, slug, now],
            )?;
        }
        tx.execute("DELETE FROM gog_banner", [])?;
        if let Some(offer) = active
            && OffsetDateTime::parse(&offer.expires_at_utc, &Rfc3339)
                .is_ok_and(|at| at > OffsetDateTime::now_utc())
        {
            tx.execute(
                "INSERT INTO gog_banner(id,slug,product_id,expires_at_utc,checked_at_utc)
                VALUES(1,?1,?2,?3,?4)",
                params![offer.slug, offer.product_id, offer.expires_at_utc, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn reconcile_gog_history(&self) -> Result<usize, StorageError> {
        let tx = self.connection.unchecked_transaction()?;
        let now = now_utc()?;
        for post in posts(&tx)?
            .iter()
            .filter(|post| post.visible && post.slug.is_some() && post.end.is_none())
        {
            observe(&tx, &post.key, &now)?;
        }
        let all = posts(&tx)?;
        let mut count = 0;
        for post in all
            .iter()
            .filter(|p| p.visible && p.source == "gamerPower" && p.slug.is_some())
        {
            if let Some(other) = partner(post, &all)
                && other.visible
                && partner(other, &all).is_some_and(|back| back.key == post.key)
            {
                pair(&tx, post, other)?;
                count += 1;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn next_gog_retry(&self) -> Result<Option<OffsetDateTime>, StorageError> {
        let due: Option<String> =
            self.connection
                .query_row("SELECT MIN(due_utc) FROM gog_waits", [], |r| r.get(0))?;
        Ok(due.and_then(|s| OffsetDateTime::parse(&s, &Rfc3339).ok()))
    }

    pub fn due_gog_retries(&self) -> Result<Vec<GogRetry>, StorageError> {
        let mut stmt = self.connection.prepare(
            "SELECT w.notification_id,a.url,CASE WHEN (b.source='giveeClub' AND prefs.givee_club_enabled)
                OR (b.source='gamerPower' AND prefs.gamer_power_enabled) THEN b.url END
             FROM gog_waits w JOIN settings prefs ON prefs.id=1
             JOIN notification_history h ON h.id=w.notification_id
             LEFT JOIN campaign_members a ON a.tracking_key=h.tracking_key
             LEFT JOIN campaign_members b ON b.tracking_key=w.partner
             WHERE julianday(w.due_utc)<=julianday('now') ORDER BY w.due_utc LIMIT 4",
        )?;
        Ok(stmt
            .query_map([], |r| {
                Ok(GogRetry {
                    id: r.get(0)?,
                    urls: [r.get::<_, Option<String>>(1)?, r.get(2)?]
                        .into_iter()
                        .flatten()
                        .collect(),
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn finish_gog_retry(&self, id: &str) -> Result<bool, StorageError> {
        let tx = self.connection.unchecked_transaction()?;
        let pending = tx
            .query_row(
                "SELECT h.tracking_key,w.partner FROM gog_waits w
            JOIN notification_history h ON h.id=w.notification_id
            WHERE w.notification_id=?1 AND julianday(w.due_utc)<=julianday('now')",
                [id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((key, partner_key)) = pending else {
            return Ok(false);
        };
        let now = now_utc()?;
        observe(&tx, &partner_key, &now)?;
        observe(&tx, &key, &now)?;
        let released = if matches!(reconcile(&tx, &key, false)?, Decision::Merged) {
            false
        } else {
            tx.execute("DELETE FROM gog_waits WHERE notification_id=?1", [id])?;
            tx.execute(
                "UPDATE campaigns SET anchor_history_id=?1 WHERE anchor_history_id IS NULL
                AND id=(SELECT campaign_id FROM notification_campaigns WHERE notification_id=?1)",
                [id],
            )? == 1
        };
        tx.commit()?;
        Ok(released)
    }
}

pub(in crate::storage) fn roll_over(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
    now: &str,
) -> Result<(), StorageError> {
    let key = item.tracking_key();
    let id: Option<String> = tx
        .query_row(
            "SELECT c.id FROM campaign_members m JOIN campaigns c ON c.id=m.campaign_id
         JOIN gog_links l ON l.original_url=?2 JOIN gog_banner b ON b.slug=l.slug
         LEFT JOIN gog_offers o ON o.tracking_key=m.tracking_key
         WHERE m.tracking_key=?1 AND m.store='gog'
           AND julianday(COALESCE(c.expires_at_utc,o.expires_at_utc))<=julianday(?3)
           AND julianday(b.checked_at_utc)>=julianday(?3,'-10 minutes')
           AND julianday(b.expires_at_utc)>julianday(?3)",
            params![key, item.url, now],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = id {
        let (archived, source_id) = archive_member(tx, item, &id)?;
        tx.execute(
            "UPDATE tracked_giveaways SET tracking_key=?1,source_id=?2 WHERE tracking_key=?3",
            params![archived, source_id, key],
        )?;
        tx.execute("UPDATE campaigns SET identity='archived:' || id WHERE id=?1 AND identity NOT LIKE 'pair:gog:%'",[id])?;
    }
    Ok(())
}

pub(in crate::storage) fn defer(
    tx: &Transaction<'_>,
    id: &str,
    partner: &str,
    now: &str,
) -> Result<(), StorageError> {
    tx.execute(
        "INSERT INTO gog_waits(notification_id,partner,due_utc)
        VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ',?3,'+15 minutes'))",
        params![id, partner, now],
    )?;
    Ok(())
}

pub(in crate::storage) fn cancel_disabled(
    tx: &Transaction<'_>,
    settings: &AppSettings,
) -> Result<(), StorageError> {
    tx.execute(
        "DELETE FROM notification_history WHERE id IN (SELECT notification_id FROM gog_waits)
        AND (?1 OR (source='giveeClub' AND ?2) OR (source='gamerPower' AND ?3))",
        params![
            !settings.gog_notifications_enabled,
            !settings.givee_club_enabled,
            !settings.gamer_power_enabled
        ],
    )?;
    Ok(())
}
