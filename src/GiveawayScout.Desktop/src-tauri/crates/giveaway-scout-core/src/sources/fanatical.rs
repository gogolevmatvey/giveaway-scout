use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use super::{SourceParseError, normalize_text};
use crate::{GameStore, GiveawayItem, GiveawayKind, GiveawaySource, fanatical_game_slug};

/// Build a card from an active Steam giveaway verified on the product page.
/// A later promotion on the same product gets a distinct tracking key.
pub fn fanatical_giveaway(
    slug: &str,
    title: &str,
    expires_at_utc: &str,
    now: OffsetDateTime,
) -> Result<Option<GiveawayItem>, SourceParseError> {
    let invalid = |message: &str| SourceParseError::InvalidData {
        feed: "Fanatical",
        message: message.to_owned(),
    };
    let url = format!("https://www.fanatical.com/en/game/{slug}");
    if fanatical_game_slug(&url).as_deref() != Some(slug) {
        return Err(invalid("invalid game slug"));
    }
    let deadline = OffsetDateTime::parse(expires_at_utc, &Rfc3339)
        .map_err(|_| invalid("invalid giveaway deadline"))?;
    if deadline <= now {
        return Ok(None);
    }
    let deadline = deadline
        .to_offset(UtcOffset::UTC)
        .format(&Rfc3339)
        .map_err(|_| invalid("invalid UTC deadline"))?;
    let title =
        normalize_text(std::iter::once(title)).ok_or_else(|| invalid("missing game title"))?;
    Ok(Some(GiveawayItem {
        source: GiveawaySource::Fanatical,
        mobile_platforms: Default::default(),
        is_dlc: false,
        source_id: format!("{slug}:{deadline}"),
        title,
        url,
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        details: Some(deadline),
    }))
}
