//! Run profile maintenance only between monitoring batches.
use super::{Arc, Duration, Instant, Ordering, Runtime, RuntimeEvent};

// SQLite owns the persistent weekly deadline and opt-out. Recheck it even if
// Scout sleeps through that deadline or settings change during a long watch.
const RECHECK: Duration = Duration::from_secs(60 * 60);
const BUSY_RETRY: Duration = Duration::from_secs(60);

impl Runtime {
    pub(super) async fn check_cleanup(self: &Arc<Self>) -> Instant {
        let runtime = self.clone();
        let result = tokio::task::spawn_blocking(move || {
            // Same lock order as source commits and manual profile resets.
            // A manual source check may have started since the idle check.
            let _operation = runtime.data_operation.try_acquire()?;
            let coordinator = runtime.coordinator.try_lock().ok()?;
            if coordinator.has_running() || runtime.stop_requested.load(Ordering::Acquire) {
                return None;
            }
            let mut db = runtime.database.try_lock().ok()?;
            // A history lookup started later must read its URLs under this
            // same database lock, so it cannot reinsert a deleted redirect.
            if runtime.redirects.enriching_history() {
                return None;
            }
            Some(db.cleanup_due())
        })
        .await;

        // Observer callbacks may read the profile. All guards are gone here.
        match result {
            Ok(None) => return Instant::now() + BUSY_RETRY,
            Ok(Some(Ok(None))) => {}
            Ok(Some(Ok(Some(report)))) => {
                log::info!(
                    "Automatic cleanup: campaigns={} notifications={} markers_removed={} freed_bytes={}",
                    report.campaigns,
                    report.notifications,
                    report.markers_removed,
                    report.freed_bytes
                );
                log::debug!("Automatic cleanup report: {report:?}");
                self.emit(RuntimeEvent::HistoryChanged);
            }
            Ok(Some(Err(error))) => log::warn!("Automatic cleanup failed: {error}"),
            Err(error) => log::warn!("Automatic cleanup worker failed: {error}"),
        }
        Instant::now() + RECHECK
    }
}
