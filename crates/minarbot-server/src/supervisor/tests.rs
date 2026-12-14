use super::{services::Policy, *};
use crate::sync::Mutex;
use axum::{body::Body, http::Request, routing::get};
use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};

type Result<T> = crate::db::Result<T>;

static REPORTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The panic hook's lines, kept so tests can read what it logged.
pub(super) fn record(line: String) {
    REPORTS.lock().push(line);
}

/// The logged lines that mention `marker`, which each test makes unique.
fn reports(marker: &str) -> Vec<String> {
    REPORTS
        .lock()
        .iter()
        .filter(|line| line.contains(marker))
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_task_panic_is_logged_once_with_the_task_and_its_place() -> Result<()> {
    install_hook();
    let marker = "task panic 0b7d";
    let joined = spawn_for("probe", "item-1".to_owned(), async move {
        panic!("{marker}");
    })
    .await;
    assert!(joined.is_err_and(|error| error.is_panic()));
    let blocking = spawn_blocking("blocking probe", || panic!("blocking panic 0b7d")).await;
    assert!(blocking.is_err());
    let lines = reports(marker);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("Minarbot: panic while running probe item-1 at "));
    assert!(lines[0].contains("src/supervisor/tests.rs:"));
    assert!(lines[0].ends_with(": task panic 0b7d"));
    let lines = reports("blocking panic 0b7d");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("while running blocking probe at "));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_service_that_panics_is_started_again() -> Result<()> {
    install_hook();
    let mut services = Services::new(Policy::default());
    let runs = Arc::new(AtomicU32::new(0));
    let (restarted, mut running) = tokio::sync::watch::channel(0);
    let counter = runs.clone();
    services.start("restart probe", move || {
        let run = counter.fetch_add(1, Ordering::SeqCst) + 1;
        let restarted = restarted.clone();
        async move {
            if run == 1 {
                panic!("service panic 41aa");
            }
            restarted.send_replace(run);
            std::future::pending::<()>().await;
        }
    });
    running.wait_for(|run| *run == 2).await?;
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    let lines = reports("service panic 41aa");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("while running restart probe at "));
    services.stop();
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_service_that_keeps_panicking_is_started_again_ever_more_slowly() -> Result<()> {
    install_hook();
    let policy = Policy::default();
    let mut services = Services::new(policy);
    let (ran, mut seen) = tokio::sync::watch::channel(0);
    let (recovered, mut running) = tokio::sync::watch::channel(false);
    let runs = Arc::new(AtomicU32::new(0));
    let counter = runs.clone();
    let started = tokio::time::Instant::now();
    services.start("failing probe", move || {
        let run = counter.fetch_add(1, Ordering::SeqCst) + 1;
        ran.send_replace(run);
        let recovered = recovered.clone();
        async move {
            if run <= 9 {
                panic!("repeated panic 5c21");
            }
            recovered.send_replace(true);
            std::future::pending::<()>().await;
        }
    });
    // Pauses of 1, 2, 4, 8, 16 and 32 seconds come before the seventh run.
    seen.wait_for(|run| *run == 7).await?;
    assert_eq!(started.elapsed().as_secs(), 63);
    // From then on the service is tried once a minute, and it runs again as
    // soon as what made it panic is gone.
    seen.wait_for(|run| *run == 9).await?;
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(63) + policy.longest * 2
    );
    running.wait_for(|running| *running).await?;
    assert_eq!(runs.load(Ordering::SeqCst), 10);
    assert_eq!(reports("repeated panic 5c21").len(), 9);
    services.stop();
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_service_that_runs_long_between_panics_is_restarted_at_once() -> Result<()> {
    install_hook();
    let policy = Policy::default();
    let mut services = Services::new(policy);
    let (ran, mut seen) = tokio::sync::watch::channel(0);
    let runs = Arc::new(AtomicU32::new(0));
    let counter = runs.clone();
    let started = tokio::time::Instant::now();
    services.start("healthy probe", move || {
        let run = counter.fetch_add(1, Ordering::SeqCst) + 1;
        ran.send_replace(run);
        async move {
            tokio::time::sleep(policy.healthy).await;
            panic!("occasional panic 9e02");
        }
    });
    seen.wait_for(|run| *run == 8).await?;
    // Each of the seven panics came after a healthy run, so each cost the
    // first pause and none of the longer ones.
    assert_eq!(started.elapsed(), (policy.healthy + policy.pause) * 7);
    services.stop();
    Ok(())
}

async fn panicking_handler() -> &'static str {
    panic!("request panic 3d9f")
}

async fn hosted_panicking_handler() -> &'static str {
    panic!("hosted request panic 8a40")
}

/// The server's own router with three probe routes added: one that panics,
/// one that answers after a pause and one that answers at once.
async fn serve_probes() -> Result<(crate::turns::test_support::Fixture, String)> {
    let mut fixture = crate::turns::test_support::Fixture::open()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    fixture.state.origin = format!("http://{address}");
    let routes = crate::routes()
        .route("/api/probe/panic", get(panicking_handler))
        .route(
            "/api/probe/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                "slow"
            }),
        )
        .route("/api/probe/ok", get(|| async { "ok" }));
    let app = crate::app(routes, fixture.state.clone(), false);
    spawn("test server", async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    Ok((fixture, address))
}

async fn connect(address: &str) -> Result<hyper::client::conn::http1::SendRequest<Body>> {
    let stream = tokio::net::TcpStream::connect(address).await?;
    let (sender, connection) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await?;
    spawn("test connection", connection);
    Ok(sender)
}

async fn get_text(
    sender: &mut hyper::client::conn::http1::SendRequest<Body>,
    address: &str,
    path: &str,
) -> Result<(u16, String)> {
    sender.ready().await?;
    let request = Request::get(path)
        .header("host", address)
        .body(Body::empty())?;
    let response = sender.send_request(request).await?;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(Body::new(response.into_body()), 1 << 20).await?;
    Ok((status, String::from_utf8(bytes.to_vec())?))
}

#[tokio::test]
async fn a_request_that_panics_gets_a_500_and_leaves_the_rest_alone() -> Result<()> {
    install_hook();
    let (_fixture, address) = serve_probes().await?;
    let mut slow = connect(&address).await?;
    let slow_address = address.clone();
    let in_flight = spawn("slow request", async move {
        get_text(&mut slow, &slow_address, "/api/probe/slow")
            .await
            .map_err(|e| e.to_string())
    });

    let mut connection = connect(&address).await?;
    let (status, body) = get_text(
        &mut connection,
        &address,
        "/api/probe/panic?token=hidden-7c1",
    )
    .await?;
    assert_eq!(status, 500);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body)?,
        serde_json::json!({"error": INTERNAL_ERROR})
    );
    // The same connection carries the next request.
    assert_eq!(
        get_text(&mut connection, &address, "/api/probe/ok").await?,
        (200, "ok".to_owned())
    );
    // A request that was running meanwhile finishes normally.
    assert_eq!(in_flight.await??, (200, "slow".to_owned()));

    let lines = reports("request panic 3d9f");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("Minarbot: panic while answering GET /api/probe/panic at "));
    assert!(!lines[0].contains("hidden-7c1"));
    Ok(())
}

#[test]
fn a_logged_request_path_names_no_record() {
    let uri: axum::http::Uri =
        "/api/agents/3f2a9c1e-2b7d-4c4f-9a1e-1d2c3b4a5f6e/files/Notes.md?x=1"
            .parse()
            .unwrap_or_default();
    let activity = activity::Activity::Request(axum::http::Method::POST, uri);
    assert_eq!(
        activity.to_string(),
        "answering POST /api/agents/{}/files/{}"
    );
}

#[tokio::test]
async fn a_hosted_request_that_panics_gets_the_hosted_error_shape() -> Result<()> {
    install_hook();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    let app = axum::Router::new()
        .route("/api/probe/panic", get(hosted_panicking_handler))
        .layer(CatchPanicsLayer::new(true));
    spawn("test server", async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut connection = connect(&address).await?;
    let (status, body) = get_text(&mut connection, &address, "/api/probe/panic").await?;
    assert_eq!(status, 500);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body)?,
        serde_json::json!({"ok": false, "error": {"code": "internal_error",
            "message": INTERNAL_ERROR, "retryable": false, "requestId": ""}})
    );
    Ok(())
}
