//! Deterministic, in-memory history for visual comparison. Never create a live
//! monitor, app profile or OS notification when running with --demo.
use super::{Backend, DEFAULT_ORDER};
use giveaway_scout_core::{
    AppSettings, DateFormat, GameStore, GiveawaySource, InitialSyncMode, MobilePlatforms,
    NotificationRecord, SourcePhase, SourceStatus, TimeFormat,
};
use time::{Date, Month, UtcOffset, format_description::well_known::Rfc3339};

impl Backend {
    pub(crate) fn demo_profile(ru: bool, onboarding: bool) -> Self {
        let settings = AppSettings {
            steam_country: Some("RU".into()),
            language_code: Some(if ru { "ru" } else { "en" }.into()),
            date_format: if ru { DateFormat::Dmy } else { DateFormat::Mdy },
            time_format: if ru { TimeFormat::H24 } else { TimeFormat::H12 },
            initial_sync_mode: (!onboarding).then_some(InitialSyncMode::Silent),
            ..AppSettings::defaults_for_epic_country(Some("RU"))
        };
        let mut this = Self::empty(settings);
        this.demo = true;
        this.history_loaded = true;
        this.log_dir = std::path::PathBuf::from(r"%LOCALAPPDATA%\com.giveawayscout.desktop\logs");
        if !onboarding {
            this.populate_demo();
        }
        this.refresh_status().expect("in-memory status");
        this
    }

    pub(super) fn demo_refresh_status(&mut self) {
        self.statuses = DEFAULT_ORDER
            .into_iter()
            .map(|source| {
                let mut status = SourceStatus::new(source);
                status.phase = if !self.settings.allows_source(source) {
                    SourcePhase::Disabled
                } else if self.demo_check_until.is_some() {
                    SourcePhase::Checking
                } else if self.settings.initial_sync_mode.is_none() {
                    SourcePhase::Waiting
                } else {
                    SourcePhase::Ok
                };
                if !self.demo_last_check.is_empty() {
                    status.last_successful_check_utc = Some(self.demo_last_check.clone());
                    status.last_completed_at_utc = status.last_successful_check_utc.clone();
                }
                status
            })
            .collect();
    }

    pub(super) fn populate_demo(&mut self) {
        use GameStore::{EpicGames, Gog, Steam};
        use GiveawaySource::*;
        let offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
        let timestamp = |d: u8, h, m| {
            Date::from_calendar_date(2026, Month::December, d)
                .and_then(|date| date.with_hms(h, m, 0))
                .expect("fixture date")
                .assume_offset(offset)
                .format(&Rfc3339)
                .expect("fixture timestamp")
        };
        self.demo_last_check = timestamp(20, 12, 1);
        let records = [
            ("1000xRESIST", EpicGamesStore, EpicGames, 19, 19, 7, false),
            ("Vampire Party", FreeSteamKeys, Steam, 19, 6, 55, false),
            ("PlateUp!", EpicGamesStore, EpicGames, 18, 19, 24, false),
            ("MEMEOLOGY CLUB", GamesForFarm, Steam, 18, 18, 24, false),
            ("Circle Empires", GamerPower, Gog, 18, 17, 25, false),
            ("Breathedge", Fanatical, Steam, 18, 17, 24, false),
            ("The Dark Meadow", GamerPower, EpicGames, 18, 5, 24, false),
            ("Horror In Santa Land", GiveeClub, Steam, 18, 5, 24, true),
            (
                "My Time at Sandrock",
                EpicGamesStore,
                EpicGames,
                17,
                19,
                11,
                false,
            ),
            (
                "Social Credit Simulator",
                FreeSteamKeys,
                Steam,
                17,
                17,
                11,
                false,
            ),
            (
                "Super Clown Spookyland",
                FreeSteamKeys,
                Steam,
                17,
                17,
                11,
                false,
            ),
            ("Catch the Turtle", GamesForFarm, Steam, 17, 5, 11, false),
            ("PINK ELEPHANT", FreeSteamKeys, Steam, 16, 17, 21, false),
            (
                "Letter Quest: Grimm's Journey Remastered",
                Fanatical,
                Steam,
                14,
                18,
                1,
                false,
            ),
            ("Earth Simulator", GamesForFarm, Steam, 14, 5, 1, true),
            ("Random Game", GiveeClub, Steam, 12, 9, 20, false),
            ("Melstorm game", GiveeClub, Steam, 11, 20, 14, false),
            ("Drunken Goddess Reflux", GiveeClub, Steam, 11, 5, 14, true),
            (
                "Skull and Bones Deluxe Edition",
                GiveeClub,
                EpicGames,
                10,
                23,
                14,
                false,
            ),
        ];
        self.history = records
            .into_iter()
            .enumerate()
            .filter(|(_, (_, source, store, ..))| {
                self.settings.allows_store(*store) && self.settings.allows_source(*source)
            })
            .map(|(i, (name, source, store, day, hour, minute, raffle))| {
                let external = matches!(i, 9 | 10 | 12);
                let received = timestamp(day, hour, minute);
                NotificationRecord {
                    campaign_id: Some(format!("campaign-{i}")),
                    origin_source: (!external).then_some(source),
                    origin_name: external.then(|| "Gleam".into()),
                    detected_sources: if source == Fanatical {
                        vec![FreeSteamKeys, GamerPower]
                    } else {
                        vec![source]
                    },
                    store,
                    mobile_platforms: if i == 6 {
                        MobilePlatforms::Both
                    } else {
                        MobilePlatforms::None
                    },
                    is_dlc: false,
                    id: format!("demo-{i}"),
                    tracking_key: None,
                    source: source.storage_name().into(),
                    kind: if raffle { "raffle" } else { "giveaway" }.into(),
                    title: name.into(),
                    url: format!("https://example.com/demo/{i}"),
                    read_at_utc: (i >= 3).then(|| received.clone()),
                    received_at_utc: received,
                    delivery_state: "delivered".into(),
                    delivery_attempts: 1,
                    last_delivery_error: None,
                    expires_at_utc: (source == EpicGamesStore).then(|| timestamp(day + 1, 19, 0)),
                    claim_page_title: None,
                }
            })
            .collect();
        self.counts.tracked_giveaways = 245;
        self.data_bytes = 1_500_000;
        self.reload_history().expect("in-memory history");
    }
}
