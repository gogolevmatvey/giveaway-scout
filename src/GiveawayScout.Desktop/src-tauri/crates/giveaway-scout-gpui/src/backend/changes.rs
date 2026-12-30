//! Ordered SQLite work outside the GPUI thread. Read requests are coalesced in Backend.
use super::*;

pub(super) enum Command {
    Read(Option<String>, usize),
    Mark(String, HistoryAction),
    ReadAll,
    Clear,
    Save(Box<AppSettings>),
    Dismiss(String),
}
pub(super) struct Snapshot {
    pub counts: DataCounts,
    pub bytes: u64,
    pub items: Vec<NotificationRecord>,
    pub cursor: Option<String>,
    pub append: bool,
}
fn read(monitor: &Runtime, cursor: Option<String>, loaded: usize) -> Result<Snapshot, String> {
    let db = monitor.database().lock().map_err(message)?;
    let counts = db.counts().map_err(message)?;
    let bytes = db.data_size_bytes().map_err(message)?;
    let append = cursor.is_some();
    let mut next = cursor;
    let mut items = Vec::new();
    loop {
        let page = db
            .notification_history_page(next.as_deref())
            .map_err(message)?;
        items.extend(page.items);
        next = page.next_cursor;
        if next.is_none() || items.len() >= loaded {
            break;
        }
    }
    Ok(Snapshot {
        items,
        counts,
        bytes,
        cursor: next,
        append,
    })
}

fn run(command: Command, monitor: &Arc<Runtime>, installed: bool) -> Result<Event, String> {
    let db = || monitor.database().lock().map_err(message);
    match command {
        Command::Read(cursor, n) => Ok(Event::Page(read(monitor, cursor, n))),
        Command::Clear => monitor.clear_giveaway_data().map(|_| Event::Cleared),
        Command::ReadAll => {
            db()?.mark_all_notifications_read().map_err(message)?;
            Ok(Event::History)
        }
        Command::Mark(id, action) => {
            if action != HistoryAction::MarkRead {
                let row = db()?
                    .notification(&id)
                    .map_err(message)?
                    .ok_or("Notification no longer available")?;
                let url = if action == HistoryAction::Announcement {
                    checked_announcement(&row)?
                } else {
                    checked_url(&row.url)?
                };
                open::that(url.as_str()).map_err(message)?;
            }
            db()?.mark_notification_read(&id).map_err(message)?;
            Ok(Event::History)
        }
        Command::Dismiss(version) => {
            db()?.dismiss_update_banner(&version).map_err(message)?;
            Ok(Event::Update(updates::Change::Dismissed(version)))
        }
        Command::Save(settings) => Ok(Event::Settings((|| {
            monitor.validate_settings(&settings)?;
            {
                let db = db()?;
                if installed {
                    platform::update_settings(&db, &settings, false).map_err(message)?;
                } else {
                    db.update_settings(&settings).map_err(message)?;
                }
                if settings.initial_sync_mode.is_some()
                    && db.startup_setup_pending().map_err(message)?
                {
                    db.record_startup_setup_choice().map_err(message)?;
                }
            }
            monitor.reconfigure()?;
            Ok(settings)
        })())),
    }
}

pub(super) fn start(
    worker: &tokio::runtime::Runtime,
    monitor: &Arc<Runtime>,
    events: &mpsc::Sender<Event>,
    installed: bool,
) -> Result<(mpsc::SyncSender<Command>, std::thread::JoinHandle<()>), String> {
    let handle = worker.handle().clone();
    let monitor = monitor.clone();
    let tx = events.clone();
    let (queue, rx) = mpsc::sync_channel(64);
    let writer = std::thread::Builder::new()
        .name("scout-profile".into())
        .spawn(move || {
            let _entered = handle.enter();
            while let Ok(command) = rx.recv() {
                let opening = matches!(
                    command,
                    Command::Mark(_, HistoryAction::Open | HistoryAction::Announcement)
                );
                let event = run(command, &monitor, installed).unwrap_or_else(Event::Error);
                if opening && matches!(&event, Event::Error(_)) {
                    let _ = tx.send(Event::Show);
                }
                if tx.send(event).is_err() {
                    break;
                }
            }
        })
        .map_err(message)?;
    Ok((queue, writer))
}
