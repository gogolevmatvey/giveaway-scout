// Included only in the Windows unit test binary. The VM runner launches one
// process per GPU mode, with an empty TEMP and a private log directory.
fn init_vm_probe() -> (
    crate::logging::LoggingState,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    use giveaway_scout_core::AppSettings;
    use std::{env, path::PathBuf};

    let run = env::var("GIVEAWAY_SCOUT_VM_PROBE").unwrap();
    assert!(run.len() == 32 && run.bytes().all(|c| c.is_ascii_hexdigit()));
    let mode = env::var("GIVEAWAY_SCOUT_VM_GPU").unwrap();
    assert!(matches!(mode.as_str(), "default" | "off"));
    let workspace = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap())
        .join("GiveawayScoutVmTests")
        .join("runs")
        .join(run);
    let output = workspace.join("reports").join("webview2").join(&mode);
    let temp = workspace.join("temp");
    assert_eq!(env::current_dir().unwrap(), workspace);
    assert_eq!(env::temp_dir(), temp);
    assert_eq!(
        PathBuf::from(env::var_os("GIVEAWAY_SCOUT_VM_REPORT").unwrap()),
        output
    );
    assert_eq!(
        env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default(),
        if mode == "off" { "--disable-gpu" } else { "" }
    );
    let log_file = output.join("Giveaway Scout.log");
    assert!(!log_file.try_exists().unwrap());
    let (state, writer) = crate::logging::initialize(
        &AppSettings::default(),
        output.clone(),
        Some(output.clone()),
    );
    fern::Dispatch::new()
        .level(log::LevelFilter::Debug)
        .filter(state.record_filter())
        .format(|out, message, record| out.finish(format_args!("[{}] {}", record.level(), message)))
        .chain(writer)
        .apply()
        .unwrap();

    (state, temp, log_file)
}

#[tokio::test]
#[ignore = "live store, run WebView2Diagnostics -EpicProductsOnly in VM-for-testing"]
async fn epic_products_vm() {
    let (_logging, temp, _) = init_vm_probe();
    let urls = [
        "together-after-dark-fa0ce0",
        "the-seven-enchantments-374db8",
        "courier-of-the-dead-a4dcd9",
        "bunnyhop-a179fb",
        "pinlody-midnight-gold-0befd9",
        "demonic-mahjong-b2778d",
        "fortnite",
        "monument-valley-3-e8f642",
    ]
    .map(|slug| format!("https://store.epicgames.com/p/{slug}"));
    let mut verified = 0;
    for country in ["RU", "RO"] {
        let started = Instant::now();
        let result = crate::epic_catalog::check(&urls, country).await;
        let elapsed = started.elapsed();
        wait_for_webview_cleanup(&temp).await;
        let checked = match result {
            Ok(checked) => checked,
            Err(error) => {
                println!(
                    "country={country} ms={} failure={:?}",
                    elapsed.as_millis(),
                    error.reason
                );
                // No retry for this country. Respect a challenge or rate
                // limit even when the second independent case is still due.
                if matches!(
                    error.reason,
                    SourceFailureReason::CloudflareChallenge { .. }
                        | SourceFailureReason::Http { status: 429 }
                ) {
                    break;
                }
                continue;
            }
        };
        let blocked = checked
            .restrictions
            .values()
            .filter(|rules| rules.blocks(country))
            .count();
        println!(
            "country={country} ms={} mapped={} blocked={blocked} active={}",
            elapsed.as_millis(),
            checked.restrictions.len(),
            checked.items.len()
        );
        let mut complete = true;
        for url in &urls {
            if !checked.restrictions.contains_key(url) {
                println!("country={country} unverified={url}");
                complete = false;
            }
        }
        for item in &checked.items {
            let url = crate::epic_regions::canonical_epic_product_url(&item.url).unwrap();
            assert!(urls.contains(&url) && !checked.restrictions[&url].blocks(country));
            assert!(!url.ends_with("/fortnite"));
            println!(
                "country={country} confirmed={url} deadline={:?}",
                item.details
            );
        }
        if complete {
            verified += 1;
        }
    }
    assert_eq!(verified, 2, "expected every control page in both countries");
    println!("SCOUT_EPIC_PRODUCTS_OK reads=2");
}

#[tokio::test]
#[ignore = "run scripts/test-windows-vm.ps1 -Suite WebView2Diagnostics"]
async fn webview2_vm_diagnostics() {
    use giveaway_scout_core::LogLevels;
    use std::{fs, net::TcpListener};
    let (state, temp, log_file) = init_vm_probe();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let (stop, shutdown) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        while matches!(shutdown.try_recv(), Err(TryRecvError::Empty)) {
            match listener.accept() {
                Ok((socket, _)) => {
                    // A speculative connection may close without sending a request.
                    let _ = serve_webview_fixture(socket);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("fixture listener: {e}"),
            }
        }
    });
    let request = |path: &str, script: &str, seconds| {
        read(
            format!("http://{addr}/scout-private-fixture/{path}"),
            script.to_owned(),
            tokio::time::Instant::now() + Duration::from_secs(seconds),
        )
    };
    let started = Instant::now();
    for _ in 0..50 {
        let value = request("ok", "document.title || ({pending:'document'})", 15)
            .await
            .unwrap();
        assert_eq!(value, "\"scout-private-fixture\"");
    }
    wait_for_webview_cleanup(&temp).await;
    println!(
        "successful_reads=50 elapsed_ms={}",
        started.elapsed().as_millis()
    );
    state.set_levels(LogLevels {
        debug: false,
        warn: true,
        ..Default::default()
    });
    let log = fs::read_to_string(&log_file).unwrap();
    assert!(log.contains("event=sent") && log.contains("event=callback"));
    for (path, status, challenge) in [
        ("challenge", 403, true),
        ("forbidden", 403, false),
        ("limited", 429, false),
    ] {
        assert_eq!(
            request(path, "document.title", 15).await,
            Err(ReadError::Http { status, challenge }),
            "{path}"
        );
    }
    assert_eq!(
        request("grid", "({pending:'grid'})", 5).await,
        Err(ReadError::Deadline)
    );
    // Keep the renderer busy past the deadline, but never leave an infinite loop.
    let slow =
        "(() => {const end=performance.now()+8000; while(performance.now()<end){} return 1})()";
    assert_eq!(request("slow", slow, 5).await, Err(ReadError::Deadline));
    wait_for_webview_cleanup(&temp).await;
    state.set_levels(LogLevels {
        warn: false,
        debug: false,
        ..Default::default()
    });
    let saved = fs::read_to_string(&log_file).unwrap();
    let warnings = saved.strip_prefix(&log).unwrap();
    assert!(!warnings.contains("[DEBUG]"));
    assert!(!saved.contains("scout-private-fixture") && !saved.contains("127.0.0.1"));
    for detail in [
        "http=403 cf=challenge",
        "http=403 cf=absent",
        "http=429 cf=absent",
        "last_pending=grid",
        "stage=script-callback",
    ] {
        assert!(
            warnings.lines().any(|line| line.starts_with("[WARN]")
                && line.contains("check=")
                && line.contains(detail)),
            "missing diagnostic field {detail}"
        );
    }
    assert_eq!(
        request("forbidden", "document.title", 15).await,
        Err(ReadError::Http {
            status: 403,
            challenge: false
        })
    );
    wait_for_webview_cleanup(&temp).await;
    assert_eq!(fs::read_to_string(log_file).unwrap(), saved);
    drop(stop);
    server.join().unwrap();
    println!("SCOUT_WEBVIEW2_OK reads=50");
}

async fn wait_for_webview_cleanup(temp: &Path) {
    let root = temp.join("GiveawayScout").join("WebView2");
    tokio::time::timeout(Duration::from_secs(20), async {
        while FANATICAL_BROWSER.available_permits() == 0
            || EPIC_BROWSER.available_permits() == 0
            || std::fs::read_dir(&root).unwrap().next().is_some()
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("profiles or leases remain after WebView2 shutdown");
}

fn serve_webview_fixture(mut socket: std::net::TcpStream) -> std::io::Result<()> {
    use std::io::{BufRead, BufReader, Read, Write};
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_millis(500)))?;
    socket.set_write_timeout(Some(Duration::from_secs(1)))?;
    let mut lines = BufReader::new((&socket).take(16 * 1024)).lines();
    let Some(line) = lines.next().transpose()? else {
        return Ok(());
    };
    for header in lines {
        if header?.is_empty() {
            break;
        }
    }
    let (status, extra) = match line.split_whitespace().nth(1) {
        Some("/scout-private-fixture/challenge") => {
            ("403 Forbidden", "cf-mitigated: challenge\r\n")
        }
        Some("/scout-private-fixture/forbidden") => ("403 Forbidden", ""),
        Some("/scout-private-fixture/limited") => ("429 Too Many Requests", ""),
        Some(
            "/scout-private-fixture/ok"
            | "/scout-private-fixture/grid"
            | "/scout-private-fixture/slow",
        ) => ("200 OK", ""),
        _ => ("404 Not Found", ""),
    };
    let body = "<!doctype html><title>scout-private-fixture</title><link rel=icon href=data:,>";
    write!(
        socket,
        "HTTP/1.1 {status}\r\n{extra}Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}
