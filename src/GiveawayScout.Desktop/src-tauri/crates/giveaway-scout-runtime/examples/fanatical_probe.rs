//! VM diagnostic for scripts/test-windows-vm.ps1 -Suite FanaticalProbe.

#[cfg(all(windows, feature = "fanatical-diagnostics"))]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    use std::{env, time::Duration};

    use giveaway_scout_runtime::{discover_fanatical, lookup_fanatical};
    use serde_json::json;

    let run_id = env::var("GIVEAWAY_SCOUT_VM_PROBE").unwrap_or_default();
    if env::args().nth(1).as_deref() != Some("--vm-probe")
        || run_id.len() != 32
        || !run_id.bytes().all(|c| c.is_ascii_hexdigit())
    {
        eprintln!("Use scripts/test-windows-vm.ps1 -Suite FanaticalProbe on the Hyper-V host.");
        std::process::exit(2);
    }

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
        .map_err(|error| eprintln!("Fanatical HTTPS preflight: {error}"))
        .ok();

    // Neither catalogue pass receives any game name or product URL.
    let mut discovery = Vec::new();
    for _ in 0..2 {
        discovery.push(discover_fanatical().await);
    }

    let slug = "letter-quest-grimms-journey-remastered";
    let direct = lookup_fanatical(slug).await;
    let found_in_both = discovery.iter().all(|pass| {
        pass.as_ref().is_ok_and(|items| {
            items.iter().any(|game| {
                game.url == format!("https://www.fanatical.com/en/game/{slug}")
                    && game.title == "Letter Quest: Grimm's Journey Remastered"
                    && game.details == direct
            })
        })
    });
    println!(
        "{}",
        json!({
            "runId": run_id,
            "httpsStatus": status,
            "discovery": discovery,
            "foundInBoth": found_in_both,
            "directLookup": direct,
        })
    );
}

#[cfg(not(all(windows, feature = "fanatical-diagnostics")))]
fn main() {
    eprintln!("FanaticalProbe requires Windows and the fanatical-diagnostics feature.");
    std::process::exit(2);
}
