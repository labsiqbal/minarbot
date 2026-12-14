//! Machines pair while browser sign-in guards the remote machine.

use crate::pr_support::{call, command, peer_call, port, send};
use minarbot_testkit::{prelude::*, Servers};

const SIGN_IN: &str = "device_pairing_required";

#[tokio::test]
async fn machines_pair_with_a_machine_that_requires_browser_sign_in() -> Result<()> {
    let root_a = TestRoot::new()?;
    let root_b = TestRoot::new()?;
    let servers = Servers::reserve(2).await?;
    // Requests reach A and B as from another machine, not from loopback.
    let remote = |config: ServerConfig| config.real_clock().option("testRemotePairing", true);
    let a = root_a
        .start_in(&servers, remote(ServerConfig::new()))
        .await?;
    let mut b = root_b
        .start_in(&servers, ServerConfig::new().real_clock())
        .await?;
    call(
        &b,
        "/api/device-pairing",
        Some(json!({"required": true})),
        200,
    )
    .await?;
    let code = call(&b, "/api/pairing-codes", Some(command()), 200).await?;
    let config = remote(b.config().clone()).option("port", port(&b)?);
    b.restart_with(config).await?;

    // B still asks a browser to sign in, even on a machine route.
    for path in ["/api/agents", "/api/environment"] {
        let (status, body) = send(&b, path, None, None, true).await?;
        ensure!(
            status == 401 && body["code"] == SIGN_IN,
            "browser reached {path}: {status} {body}"
        );
    }

    // A browser whose device cookie B no longer admits is shown the pairing
    // page and keeps none of the owner's saved data. One that sent no cookie,
    // as a paired browser does when a link on another site opens Minarbot,
    // keeps its data.
    for (cookie, cleared) in [(Some("a".repeat(43)), true), (None, false)] {
        let mut request = b
            .client()?
            .get(format!("{}/", b.origin()))
            .header("Origin", b.origin());
        if let Some(token) = &cookie {
            request = request.header("Cookie", format!("__Host-minarbot-device={token}"));
        }
        let page = request.send().await?;
        let clears = page
            .headers()
            .get("clear-site-data")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        ensure!(
            page.status().as_u16() == 401 && clears.as_deref() == cleared.then_some("\"storage\""),
            "pairing page with cookie {}: {} {clears:?}",
            cookie.is_some(),
            page.status()
        );
    }

    // Another machine reaches B's machine routes, which check it themselves.
    peer_call(&b, "/api/environment", None, None, 200).await?;
    let (status, script) = send(&b, "/api/install/script", None, None, false).await?;
    ensure!(
        status == 200 && script.as_str().is_some_and(|s| s.starts_with("#!")),
        "install script: {status}"
    );
    for (path, body) in [
        ("/api/peer/agents", None),
        ("/api/peer/updates", None),
        ("/api/install/pairing-code", Some(json!({}))),
        (
            "/mcp",
            Some(json!({"jsonrpc": "2.0", "id": 0, "method": "ping"})),
        ),
    ] {
        let (status, answer) =
            send(&b, path, body.as_ref(), Some("not-a-peer-token"), false).await?;
        ensure!(
            [401, 403].contains(&status) && answer["code"] != SIGN_IN,
            "{path}: {status} {answer}"
        );
    }
    let wrong = json!({"code": "222222222222", "returnPairing": call(&a, "/api/environment", None, 200).await?});
    peer_call(&b, "/api/pairing/redeem", Some(wrong), None, 400).await?;

    // A pairs with B through B's sign-in, and B confirms the return pairing.
    let request = json!({"id": new_id(), "origin": b.origin(), "code": code["code"]});
    let paired = call(&a, "/api/machines", Some(request), 200).await?;
    ensure!(paired["pairingState"] == "paired", "A paired B: {paired}");
    ensure!(paired["status"] == "online", "B status: {paired}");
    Ok(())
}
