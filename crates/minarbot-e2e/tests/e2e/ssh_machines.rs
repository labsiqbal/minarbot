use minarbot_testkit::{
    fakes::{self, Fake},
    prelude::*,
};
use std::{fs, path::Path};

const SSH: &str = "/api/machines/ssh";
const TAILSCALE: &str = "/api/machines/tailscale";
const TAILNET: &str = "https://node.fixture.ts.net";

pub(super) fn fixture(root: &TestRoot, remote: &Server) -> Result<ServerConfig> {
    let bin = root.dir("bin")?;
    fakes::install(Fake::Ssh, &bin, "ssh")?;
    fakes::install(Fake::Tailscale, &bin, "tailscale")?;
    fs::write(root.path().join("host-key"), b"fixture SSH host key")?;
    fs::write(root.path().join("remote-origin"), remote.origin())?;
    let port = remote
        .origin()
        .rsplit(':')
        .next()
        .ok_or("remote port")?
        .parse::<u16>()?;
    Ok(ServerConfig::new()
        .path_prefix(bin)
        .env("MINARBOT_FAKE_SSH", root.path().to_string_lossy())
        .env("MINARBOT_FAKE_TAILSCALE", root.path().to_string_lossy())
        .option(
            "machines",
            json!({"testSshPort":port,"healthIntervalMs":100}),
        ))
}

async fn add(app: &Server, fingerprint: Option<&str>) -> Result<Value> {
    let start = app
        .post_expect(
            SSH,
            json!({"target":"fixture-alias","fingerprint":fingerprint}),
            202,
        )
        .await?;
    let path = format!("{SSH}/{}", start["id"].as_str().ok_or("SSH job ID")?);
    app.wait_get(&path, |job| job["status"] != "working").await
}

fn events(root: &Path) -> Result<Vec<String>> {
    Ok(fakes::read_log(root.join("ssh.jsonl"))?
        .iter()
        .filter_map(|value| value["event"].as_str().map(str::to_owned))
        .collect())
}

#[tokio::test(flavor = "multi_thread")]
async fn confirms_alias_host_once_and_reconnects_with_credential_only_on_stdin() -> Result<()> {
    let slots = minarbot_testkit::server::Servers::reserve(2).await?;
    let remote_root = TestRoot::new()?;
    let remote = remote_root.start_in(&slots, ServerConfig::new()).await?;
    remote
        .post_expect(
            "/api/environment",
            json!({"id":new_id(),"name":"SSH fixture"}),
            200,
        )
        .await?;
    let root = TestRoot::new()?;
    fs::write(root.path().join("unknown-key"), "unknown")?;
    let mut app = root.start_in(&slots, fixture(&root, &remote)?).await?;
    let review = add(&app, None).await?;
    ensure!(review["status"] == "confirm", "job: {review}");
    ensure!(
        events(root.path())?.is_empty(),
        "unconfirmed host ran a command"
    );
    let fingerprint = review["fingerprint"].as_str().ok_or("fingerprint")?;
    ensure!(
        fingerprint.starts_with("SHA256:") && fingerprint.len() == 50,
        "invalid fingerprint"
    );
    let wrong = add(
        &app,
        Some("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
    )
    .await?;
    ensure!(
        wrong["status"] == "failed" && events(root.path())?.is_empty(),
        "mismatched fingerprint admitted: {wrong}"
    );
    let result = add(&app, Some(fingerprint)).await?;
    ensure!(
        result["status"] == "done",
        "job: {result}, trace: {:?}",
        events(root.path())?
    );
    let info = &result["machine"];
    ensure!(
        info["name"] == "SSH fixture" && info["status"] == "online" && info["route"] == "SSH",
        "machine: {info}"
    );
    let peers = remote.get_expect("/api/machines", 200).await?;
    let reverse = peers["machines"][0]["origin"]
        .as_str()
        .ok_or("return route")?;
    let guard = remote
        .client()?
        .get(format!("{reverse}/api/agents"))
        .send()
        .await?;
    ensure!(
        guard.status().as_u16() == 404,
        "return tunnel exposed the owner's local API"
    );
    let seen = events(root.path())?;
    ensure!(
        seen == ["install", "tunnel", "pairing-stdin", "committed"],
        "trace: {seen:?}"
    );
    let (out, err) = app.output()?;
    let (remote_out, remote_err) = remote.output()?;
    let logged = format!("{out}{err}{remote_out}{remote_err}");
    let digest = fakes::read_log(root.path().join("ssh.jsonl"))?
        .into_iter()
        .find_map(|row| row["codeDigest"].as_str().map(str::to_owned))
        .ok_or("stdin credential digest")?;
    ensure!(
        !logged
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word.len() == 12
                && minarbot_testkit::protocol::sha256_hex(word.as_bytes()) == digest),
        "pairing credential reached logs"
    );
    fs::write(root.path().join("drop-tunnel"), "drop")?;
    until("reconnected tunnel", || async {
        Ok((events(root.path())?
            .iter()
            .filter(|event| event.as_str() == "tunnel")
            .count()
            == 2)
            .then_some(()))
    })
    .await?;
    app.wait_get("/api/machines", |data| {
        data["machines"][0]["status"] == "online"
    })
    .await?;
    app.restart().await?;
    until("restored tunnel", || async {
        Ok((events(root.path())?
            .iter()
            .filter(|event| event.as_str() == "tunnel")
            .count()
            == 3)
            .then_some(()))
    })
    .await?;
    app.wait_get("/api/machines", |data| {
        data["machines"][0]["route"] == "SSH" && data["machines"][0]["status"] == "online"
    })
    .await?;
    fs::write(root.path().join("host-key"), b"changed fixture key")?;
    let refused = add(&app, None).await?;
    ensure!(
        refused["status"] == "failed"
            && refused["error"]
                .as_str()
                .is_some_and(|msg| msg.contains("host key changed")),
        "job: {refused}"
    );
    ensure!(
        events(root.path())?
            .iter()
            .filter(|event| event.as_str() == "install")
            .count()
            == 1,
        "changed key got as far as installation"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn prerequisite_errors_and_failed_install_roll_back() -> Result<()> {
    let slots = minarbot_testkit::server::Servers::reserve(2).await?;
    let remote_root = TestRoot::new()?;
    let remote = remote_root.start_in(&slots, ServerConfig::new()).await?;
    let root = TestRoot::new()?;
    let app = root.start_in(&slots, fixture(&root, &remote)?).await?;
    let preflight = root.path().join("preflight-status");
    for (status, message) in [
        ("30", "Linux"),
        ("31", "curl"),
        ("32", "python3"),
        ("33", "OpenSSL"),
    ] {
        fs::write(&preflight, status)?;
        let answer = add(&app, None).await?;
        ensure!(
            answer["error"]
                .as_str()
                .is_some_and(|error| error.contains(message)),
            "job: {answer}"
        );
    }
    fs::remove_file(&preflight)?;
    ensure!(
        events(root.path())?.is_empty(),
        "preflight touched installation"
    );
    fs::write(root.path().join("install-status"), "34")?;
    let busy = add(&app, None).await?;
    ensure!(
        busy["error"]
            .as_str()
            .is_some_and(|error| error.contains("already in use")),
        "job: {busy}"
    );
    fs::write(root.path().join("install-status"), "1")?;
    let failed = add(&app, None).await?;
    ensure!(failed["status"] == "failed", "job: {failed}");
    ensure!(
        events(root.path())? == ["install", "rollback", "install", "rollback"],
        "trace: {:?}",
        events(root.path())?
    );
    ensure!(
        !root.path().join("staged").exists(),
        "staged install survived rollback"
    );
    ensure!(
        app.get_expect("/api/machines", 200).await?["machines"] == json!([]),
        "partial pairing persisted"
    );
    Ok(())
}

#[tokio::test]
async fn tailscale_toggle_adds_live_origin_and_pairing_link() -> Result<()> {
    let root = TestRoot::new()?;
    let bin = root.dir("bin")?;
    fakes::install(Fake::Tailscale, &bin, "tailscale")?;
    let config = ServerConfig::new()
        .path_prefix(bin)
        .env("MINARBOT_FAKE_TAILSCALE", root.path().to_string_lossy());
    let mut app = root.start(config.clone()).await?;
    let client = app.client()?;
    let pair_url = app.url("/pair");
    let status = |url: &str| client.get(url).header("Host", "node.fixture.ts.net");
    ensure!(
        status(&pair_url).send().await?.status().as_u16() == 403,
        "origin allowed before enabling"
    );
    // Turning remote access on requires pairing even after the owner turned
    // pairing off.
    app.post_expect("/api/device-pairing", json!({"required": false}), 200)
        .await?;
    let access = app
        .post_expect(TAILSCALE, json!({"enabled":true}), 200)
        .await?;
    ensure!(
        access["enabled"] == true && access["pairing"]["url"] == format!("{TAILNET}/pair"),
        "status: {access}"
    );
    ensure!(
        access["pairing"]["qr"]
            .as_str()
            .is_some_and(|qr| qr.starts_with("data:image/svg+xml;base64,")),
        "missing QR"
    );
    let serve: Value = serde_json::from_str(&fs::read_to_string(root.path().join("serve.json"))?)?;
    ensure!(
        serve["Web"]["node.fixture.ts.net:443"]["Handlers"]["/"]["Proxy"] == app.origin(),
        "serve config: {serve}"
    );
    ensure!(
        status(&pair_url).send().await?.status().is_success(),
        "enabled origin denied"
    );
    ensure!(
        app.get_expect("/api/device-pairing", 200).await?["required"] == true,
        "enabling Tailscale did not enable remote sign-in"
    );
    let unpaired = client
        .get(app.url("/api/machines"))
        .header("Host", "node.fixture.ts.net")
        .header("Origin", TAILNET)
        .send()
        .await?;
    ensure!(
        unpaired.status().as_u16() == 401,
        "unpaired Tailscale origin reached Machines: {}",
        unpaired.status()
    );
    app.post_expect("/api/device-pairing", json!({"required": false}), 200)
        .await?;
    let check = client
        .get(app.url("/api/machines"))
        .header("Host", "node.fixture.ts.net")
        .header("Origin", TAILNET)
        .send()
        .await?;
    ensure!(check.status().is_success(), "origin denied by Machines");
    // Use the same Minarbot port after restart, as the launcher does.
    let port = app
        .origin()
        .rsplit(':')
        .next()
        .ok_or("local port")?
        .parse::<u16>()?;
    app.restart_with(config.option("port", port)).await?;
    let current = app.get_expect(TAILSCALE, 200).await?;
    ensure!(
        current["enabled"] == true && current["origin"] == TAILNET,
        "origin did not persist: {current}"
    );
    app.post_expect(TAILSCALE, json!({"enabled":false}), 200)
        .await?;
    ensure!(
        !root.path().join("serve.json").exists(),
        "managed Serve still enabled"
    );
    ensure!(
        status(&app.url("/pair")).send().await?.status().as_u16() == 403,
        "origin allowed after disabling"
    );
    Ok(())
}

/// A server with the fake Tailscale whose Serve configuration starts as
/// `serve` (with `{origin}` replaced by the server's own address).
async fn tailscale_with(root: &TestRoot, serve: &str) -> Result<Server> {
    let bin = root.dir("bin")?;
    fakes::install(Fake::Tailscale, &bin, "tailscale")?;
    let app = root
        .start(
            ServerConfig::new()
                .path_prefix(bin)
                .env("MINARBOT_FAKE_TAILSCALE", root.path().to_string_lossy()),
        )
        .await?;
    fs::write(
        root.path().join("serve.json"),
        serve.replace("{origin}", app.origin()),
    )?;
    Ok(app)
}

fn serve_config(root: &TestRoot) -> Result<Value> {
    Ok(serde_json::from_str(&fs::read_to_string(
        root.path().join("serve.json"),
    )?)?)
}

#[tokio::test]
async fn tailscale_uses_minarbots_port_when_another_app_holds_443() -> Result<()> {
    let root = TestRoot::new()?;
    let other = r#"{"TCP":{"443":{"HTTPS":true}},"Web":{"node.fixture.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:9"}}}}}"#;
    let app = tailscale_with(&root, other).await?;
    let port = app.origin().rsplit(':').next().ok_or("port")?.to_owned();
    let origin = format!("{TAILNET}:{port}");
    let access = app
        .post_expect(TAILSCALE, json!({"enabled":true}), 200)
        .await?;
    ensure!(
        access["origin"] == origin && access["pairing"]["url"] == format!("{origin}/pair"),
        "status: {access}"
    );
    let serve = serve_config(&root)?;
    ensure!(
        serve["Web"][format!("node.fixture.ts.net:{port}")]["Handlers"]["/"]["Proxy"]
            == app.origin()
            && serve["Web"]["node.fixture.ts.net:443"]["Handlers"]["/"]["Proxy"]
                == "http://127.0.0.1:9",
        "serve config: {serve}"
    );
    let pair = app
        .client()?
        .get(app.url("/pair"))
        .header("Host", format!("node.fixture.ts.net:{port}"))
        .send()
        .await?;
    ensure!(pair.status().is_success(), "origin with port denied");
    // Turning it off removes only Minarbot's port; the other app keeps 443.
    app.post_expect(TAILSCALE, json!({"enabled":false}), 200)
        .await?;
    let serve = serve_config(&root)?;
    ensure!(
        serve["Web"].as_object().is_some_and(|web| web.len() == 1)
            && serve["Web"]["node.fixture.ts.net:443"].is_object(),
        "serve config after turning off: {serve}"
    );
    Ok(())
}

#[tokio::test]
async fn tailscale_reuses_serve_that_already_reaches_minarbot() -> Result<()> {
    let root = TestRoot::new()?;
    let set_up = r#"{"TCP":{"443":{"HTTPS":true},"8443":{"HTTPS":true}},"Web":{"node.fixture.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:9"}}},"node.fixture.ts.net:8443":{"Handlers":{"/":{"Proxy":"{origin}"}}}}}"#;
    let app = tailscale_with(&root, set_up).await?;
    let before = serve_config(&root)?;
    let access = app
        .post_expect(TAILSCALE, json!({"enabled":true}), 200)
        .await?;
    ensure!(
        access["origin"] == format!("{TAILNET}:8443"),
        "status: {access}"
    );
    ensure!(serve_config(&root)? == before, "Serve was changed");
    // Minarbot did not add it, so turning off leaves it in place.
    app.post_expect(TAILSCALE, json!({"enabled":false}), 200)
        .await?;
    ensure!(serve_config(&root)? == before, "Serve was removed");
    Ok(())
}

#[tokio::test]
async fn machine_pairing_enables_https_without_issuing_a_browser_code() -> Result<()> {
    let root = TestRoot::new()?;
    let app = tailscale_with(&root, "{}").await?;
    let result = app
        .post_expect(TAILSCALE, json!({"enabled":true, "browserCode":false}), 200)
        .await?;
    ensure!(
        result["origin"] == TAILNET && result["pairing"].is_null(),
        "unexpected browser pairing"
    );
    ensure!(
        app.get("/api/environment").await?["origin"] == TAILNET,
        "missing return address"
    );
    Ok(())
}

#[tokio::test]
async fn tailscale_permission_error_explains_which_address_to_enable_and_can_retry() -> Result<()> {
    let root = TestRoot::new()?;
    let app = tailscale_with(&root, r#"{"TCP":{"443":{"HTTPS":true}}}"#).await?;
    fs::write(root.path().join("deny-serve"), "")?;
    let body = json!({"enabled":true,"browserCode":false});
    let failed = app.post_expect(TAILSCALE, body.clone(), 409).await?;
    let port = app.origin().rsplit(':').next().ok_or("no port")?;
    let command = format!("sudo tailscale serve --bg --https={port} {}", app.origin());
    ensure!(
        failed["error"]
            .as_str()
            .is_some_and(|reason| reason.contains(&command)),
        "missing recovery command: {failed}"
    );
    ensure!(
        app.get(TAILSCALE).await?["enabled"] == false,
        "enabled after denial"
    );
    fs::remove_file(root.path().join("deny-serve"))?;
    let result = app.post_expect(TAILSCALE, body, 200).await?;
    ensure!(
        result["origin"] == format!("{TAILNET}:{port}") && result["pairing"].is_null(),
        "retry did not enable HTTPS"
    );
    Ok(())
}

#[tokio::test]
async fn nightly_installs_and_rolls_back_the_nightly_service() -> Result<()> {
    let root = TestRoot::new()?;
    let bin = root.dir("bin")?;
    fakes::install(Fake::Ssh, &bin, "ssh")?;
    fs::write(root.path().join("host-key"), b"fixture SSH host key")?;
    fs::write(root.path().join("install-status"), "34")?;
    let app = root
        .start(
            ServerConfig::new()
                .path_prefix(bin)
                .option("channel", "nightly")
                .env("MINARBOT_FAKE_SSH", root.path().to_string_lossy()),
        )
        .await?;
    let result = add(&app, None).await?;
    ensure!(
        result["status"] == "failed" && events(root.path())? == ["install", "rollback"],
        "Nightly installation: {result}"
    );
    let log = fakes::read_log(root.path().join("ssh.jsonl"))?;
    let commands: Vec<_> = log
        .iter()
        .filter_map(|event| event["argv"].as_array()?.last()?.as_str())
        .collect();
    ensure!(
        commands
            .iter()
            .any(|command| command.contains("--ssh-install")
                && command.contains("--channel nightly")
                && command.contains("--port 4318")),
        "wrong Nightly installation"
    );
    ensure!(
        commands
            .iter()
            .any(|command| command.contains("--ssh-rollback")
                && command.contains("--channel nightly")),
        "wrong Nightly rollback"
    );
    Ok(())
}
