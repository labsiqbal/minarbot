//! A paired browser keeps what it opened only while its device stays paired.

use minarbot_testkit::{prelude::*, protocol::sha256_hex, socket::JsonSocket};
use std::time::Duration;

const COOKIE: &str = "__Host-minarbot-device";

/// A device row for `token`, as pairing stores it.
fn pair(db: &minarbot_testkit::db::Fixture, id: &str, token: &str) -> Result<()> {
    db.execute(
        "INSERT INTO browser_devices VALUES(?,?,?,0,?)",
        (id, id, sha256_hex(token), i64::MAX / 2),
    )?;
    Ok(())
}

#[tokio::test]
async fn revoking_a_device_ends_its_open_browser_sockets() -> Result<()> {
    if std::env::var_os("MINARBOT_SKIP_BROWSER").is_some_and(|value| value == "1") {
        return Ok(());
    }
    let root = TestRoot::new()?;
    // Requests reach the server as from another device, not from loopback.
    let mut app = root
        .start(ServerConfig::new().option("testRemotePairing", true))
        .await?;
    let (phone, laptop) = ("p".repeat(43), "l".repeat(43));
    let (phone_id, laptop_id) = (new_id(), new_id());
    app.edit_database(|db| {
        db.execute_batch("INSERT OR REPLACE INTO browser_pairing_settings VALUES(1,1)")?;
        pair(db, &phone_id, &phone)?;
        pair(db, &laptop_id, &laptop)
    })
    .await?;

    let cookie = format!("{COOKIE}={phone}");
    let mut socket = JsonSocket::connect_with(
        &app.url("/api/browser-preview/ws"),
        app.origin(),
        &[("cookie", &cookie)],
    )
    .await?;
    let ready = socket
        .until(Duration::from_secs(20), |message| {
            matches!(message["type"].as_str(), Some("ready" | "unavailable"))
        })
        .await?;
    ensure!(ready["type"] == "ready", "browser session: {ready}");

    let revoked = app
        .client()?
        .post(app.url("/api/device-pairing/revoke"))
        .header("Origin", app.origin())
        .header("Cookie", format!("{COOKIE}={laptop}"))
        .json(&json!({"id": phone_id}))
        .send()
        .await?;
    ensure!(revoked.status() == 200, "revoke: {}", revoked.status());
    socket.closed_within(Duration::from_secs(5)).await?;
    Ok(())
}
