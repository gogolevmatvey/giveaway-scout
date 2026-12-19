//! VM diagnostic for scripts/test-windows-vm.ps1 -Suite FanaticalProbe.

#[cfg(all(windows, feature = "fanatical-diagnostics"))]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    use std::{
        env,
        time::{Duration, Instant},
    };

    use giveaway_scout_core::fanatical_game_slug;
    use giveaway_scout_runtime::{discover_fanatical, lookup_fanatical};
    use serde_json::json;
    use tokio::time::timeout;

    let run_id = env::var("GIVEAWAY_SCOUT_VM_PROBE").unwrap_or_default();
    if env::args().nth(1).as_deref() != Some("--vm-probe")
        || run_id.len() != 32
        || !run_id.bytes().all(|c| c.is_ascii_hexdigit())
    {
        eprintln!("Use scripts/test-windows-vm.ps1 -Suite FanaticalProbe on the Hyper-V host.");
        std::process::exit(2);
    }

    // Keep WebView diagnostics separate from the JSON receipt. Do not enable
    // logging for the HTTP client, proxy, or other dependencies.
    fern::Dispatch::new()
        .level(log::LevelFilter::Off)
        .level_for(
            "giveaway_scout_runtime::fanatical_page",
            log::LevelFilter::Debug,
        )
        .chain(std::io::stderr())
        .apply()
        .expect("initialize Fanatical diagnostics");

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .user_agent(concat!("GiveawayScout/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("initialize public HTTPS client");
    let status = client
        .get("https://www.fanatical.com/en/")
        .send()
        .await
        .map(|response| response.status().as_u16())
        .map_err(|_| eprintln!("Fanatical HTTPS preflight failed"))
        .ok();

    // Use the same outer budgets as the source and feed checks in Scout.
    // Neither catalogue pass receives a game name, product URL or prior result.
    let mut discovery = Vec::new();
    for pass in 1..=2 {
        let started = Instant::now();
        let result = timeout(Duration::from_secs(90), discover_fanatical())
            .await
            .unwrap_or_else(|_| Err("Fanatical catalogue timed out".into()));
        eprintln!(
            "Fanatical catalogue pass={pass} elapsed_ms={}",
            started.elapsed().as_millis()
        );
        discovery.push(result);
    }

    // Choose a current offer only after both passes. A second promotion
    // on the same game page must not satisfy the match.
    let candidate = match discovery.as_slice() {
        [Ok(first), Ok(second)] => first.iter().find(|item| second.contains(item)),
        _ => None,
    };
    let slug = candidate.and_then(|item| fanatical_game_slug(&item.url));
    let direct = if let Some(slug) = slug.as_deref() {
        timeout(Duration::from_secs(18), lookup_fanatical(slug))
            .await
            .unwrap_or_else(|_| {
                eprintln!("Fanatical direct lookup timed out");
                None
            })
    } else {
        None
    };
    let found_in_both = direct.is_some() && candidate.is_some_and(|item| item.details == direct);
    println!(
        "{}",
        json!({
            "runId": run_id,
            "httpsStatus": status,
            "discovery": discovery,
            "foundInBoth": found_in_both,
            "directSlug": slug,
            "directLookup": direct,
        })
    );
}

#[cfg(not(all(windows, feature = "fanatical-diagnostics")))]
fn main() {
    eprintln!("FanaticalProbe requires Windows and the fanatical-diagnostics feature.");
    std::process::exit(2);
}
