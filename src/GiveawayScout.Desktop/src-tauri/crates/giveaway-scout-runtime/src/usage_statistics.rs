//! Usage reporting is shared by GUI and CLI monitor hosts.
use std::{sync::Arc, time::Duration};

use giveaway_scout_core::storage::UsageStatisticsRequest;
use reqwest::{Client, StatusCode};
use time::OffsetDateTime;

use crate::Runtime;

// Keep reporting paused in every build until the service is available again.
const ENDPOINT: Option<&str> = None;

fn reporting_endpoint(development: bool, ui_tests: bool) -> Option<&'static str> {
    if development || ui_tests {
        return None;
    }
    ENDPOINT
}

fn payload(request: &UsageStatisticsRequest, version: &str) -> Vec<u8> {
    serde_json::to_vec(
        &serde_json::json!({ "installationId": request.installation_id, "appVersion": version }),
    )
    .expect("fixed string payload is serializable")
}

fn build_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .user_agent("GiveawayScout-Usage/1")
        .build()
}

async fn send(
    client: &Client,
    endpoint: &str,
    request: &UsageStatisticsRequest,
    version: &str,
) -> Result<bool, reqwest::Error> {
    let response = client
        .post(endpoint)
        .header("Content-Type", "application/json")
        .body(payload(request, version))
        .send()
        .await?;
    Ok(response.status() == StatusCode::NO_CONTENT)
}

/// With no endpoint, leave the profile untouched and start no background task.
pub fn start(runtime: &Arc<Runtime>, version: &str, development: bool, ui_tests: bool) {
    let Some(endpoint) = reporting_endpoint(development, ui_tests) else {
        return;
    };
    let client = match build_client() {
        Ok(client) => client,
        Err(_) => {
            log::warn!("usage statistics transport is unavailable");
            return;
        }
    };
    let service = runtime.clone();
    let version = version.to_owned();
    runtime.spawn(async move {
        run(service, client, endpoint, version).await;
    });
}

async fn run(runtime: Arc<Runtime>, client: Client, endpoint: &'static str, version: String) {
    while !runtime
        .stop_requested
        .load(std::sync::atomic::Ordering::Acquire)
    {
        let request = runtime.database.lock().ok().and_then(|database| {
            database
                .usage_statistics_request(OffsetDateTime::now_utc())
                .ok()
                .flatten()
        });
        if let Some(request) = request {
            let successful = tokio::select! {
                biased;
                () = runtime.stop_changed.notified() => return,
                result = send(&client, endpoint, &request, &version) => result.unwrap_or(false),
            };
            if successful && let Ok(database) = runtime.database.lock() {
                let _ = database.usage_statistics_succeeded(&request);
            }
        }
        tokio::select! {
            biased;
            () = runtime.stop_changed.notified() => return,
            () = tokio::time::sleep(Duration::from_secs(60)) => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reporting_is_paused_including_production() {
        for development in [false, true] {
            for ui_tests in [false, true] {
                assert_eq!(reporting_endpoint(development, ui_tests), None);
            }
        }
    }

    #[test]
    fn payload_contains_only_random_id_and_app_version() {
        let request = UsageStatisticsRequest {
            installation_id: "random".into(),
            day: "2026-10-25".into(),
        };
        let value: serde_json::Value = serde_json::from_slice(&payload(&request, "1.0.0")).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"installationId":"random","appVersion":"1.0.0"})
        );
    }

    #[tokio::test]
    async fn paused_production_start_preserves_new_and_existing_profiles() {
        use crate::RuntimeDependencies;
        use giveaway_scout_core::Database;
        use rusqlite::{Connection, OptionalExtension};
        use std::sync::Mutex;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile.db");
        let db = Database::open(&path).unwrap();
        let connection = Connection::open(&path).unwrap();
        let state = || {
            connection
                .query_row(
                    "SELECT installation_id, last_attempt_at, last_success_day
                     FROM usage_statistics_state",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .optional()
                .unwrap()
        };
        let runtime = Runtime::new(
            Arc::new(Mutex::new(db)),
            RuntimeDependencies::production(Arc::new(|_, _| Ok(())), Arc::new(|_| {})),
        )
        .unwrap();
        start(&runtime, "1.0.0", false, false);
        assert!(runtime.tasks.lock().unwrap().is_empty());
        assert_eq!(state(), None);

        connection
            .execute(
                "INSERT INTO usage_statistics_state
                     (id, installation_id, last_attempt_at, last_success_day)
                 VALUES (1, 'existing', 123, '2026-01-01')",
                [],
            )
            .unwrap();
        let before = state();
        start(&runtime, "1.1.0", false, false);
        assert!(runtime.tasks.lock().unwrap().is_empty());
        assert_eq!(state(), before);
    }
}
