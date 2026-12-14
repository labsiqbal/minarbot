//! Going back after an update: the server's health check for the launcher, the
//! owner's return route, and an update that stops after it was kept and is undone by
//! the real launcher. Launcher-only cases live in
//! `crates/minarbot-launcher/tests/rollback.rs`.

use minarbot_testkit::{
    db::Inspector,
    launcher_process::LauncherProcess,
    prelude::*,
    release_fixture::{self, MockLauncher},
    wait::until_within,
    Servers,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

const OLD: &str = "abcdef1234567890abcdef1234567890abcdef12";
const NEW: &str = "1234567890abcdef1234567890abcdef12345678";
const HEALTH: &str = "x-minarbot-launcher-health";

fn locked<T>(state: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Request from the owner's browser; `body` makes it a POST.
async fn owner(origin: &str, path: &str, body: Option<Value>, status: u16) -> Result<Value> {
    let client = minarbot_testkit::relay::HttpClient::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()?;
    let request = match &body {
        Some(body) => client
            .post(format!("{origin}{path}"))
            .header("Content-Type", "application/json")
            .body(body.to_string()),
        None => client.get(format!("{origin}{path}")),
    };
    let response = request
        .header("Origin", origin)
        .header("Sec-Fetch-Site", "same-origin")
        .send()
        .await?;
    let code = response.status().as_u16();
    let raw = response.text().await?;
    ensure!(code == status, "{path}: HTTP {code} {raw}");
    Ok(serde_json::from_str(&raw)?)
}

#[tokio::test]
async fn server_proves_its_database_to_the_launcher_and_forwards_the_owners_return() -> Result<()> {
    let root = TestRoot::new()?;
    let releases = root.dir("releases")?;
    let old = release_fixture::publish(&releases, "1.0.0", OLD, "Old")?;
    let new = release_fixture::publish(&releases, "1.1.0", NEW, "New")?;
    let state = Arc::new(Mutex::new(json!({"canReturn": true})));
    let returns = Arc::new(Mutex::new(Vec::<Value>::new()));
    let (status, seen) = (state.clone(), returns.clone());
    let launcher = MockLauncher::start(&root.path().join("control.sock"), move |request| {
        let state = locked(&status).clone();
        if request["type"] == "return" {
            locked(&seen).push(request.clone());
            if let Some(error) = state.get("returnError") {
                return json!({"error": error});
            }
            return json!({"accepted": true, "id": request["id"]});
        }
        let mut reply = json!({"protocol": 1, "current": new["id"], "previous": old["id"],
            "canReturn": state["canReturn"]});
        if let Some(last) = state.get("lastReturn") {
            reply["lastReturn"] = last.clone();
        }
        reply
    })
    .await?;
    let app = root
        .start(ServerConfig::new().option(
            "updates",
            json!({"releasesDir": releases, "launcherSocket": launcher.path()}),
        ))
        .await?;
    let origin = app.origin().to_owned();

    // The health check writes, reads back and removes a row; only the launcher's
    // direct loopback request reaches it.
    let client = minarbot_testkit::relay::HttpClient::builder()
        .no_proxy()
        .build()?;
    let environment = owner(&origin, "/api/environment", None, 200).await?;
    for _ in 0..3 {
        let response = client
            .get(format!("{origin}/api/launcher/health"))
            .send()
            .await?;
        ensure!(response.status() == 200, "health: {}", response.status());
        ensure!(response.headers().contains_key(HEALTH), "health header");
        let body: Value = response.json().await?;
        ensure!(body["database"] == "ok", "health body: {body}");
        ensure!(body["version"] == environment["version"], "health version");
        ensure!(
            body.as_object().is_some_and(|fields| fields.len() == 2),
            "health says only its version and database: {body}"
        );
    }
    let left: i64 = Inspector::open(app.database())?.scalar(
        "SELECT count(*) FROM update_commands WHERE id LIKE 'launcher-health:%'",
        [],
    )?;
    ensure!(left == 0, "health rows left behind: {left}");
    for (name, value) in [
        ("X-Forwarded-For", "100.64.0.9"),
        ("Origin", origin.as_str()),
    ] {
        let response = client
            .get(format!("{origin}/api/launcher/health"))
            .header(name, value)
            .send()
            .await?;
        ensure!(response.status() == 404, "{name}: {}", response.status());
        ensure!(!response.headers().contains_key(HEALTH), "{name} marked");
    }
    let response = client
        .post(format!("{origin}/api/launcher/health"))
        .send()
        .await?;
    ensure!(
        response.status() == 405,
        "health POST: {}",
        response.status()
    );

    // Settings offers the release the last update replaced.
    let updates = owner(&origin, "/api/updates", None, 200).await?;
    ensure!(updates["canReturn"] == true, "canReturn: {updates}");
    ensure!(
        updates["previous"]["version"] == "1.0.0",
        "previous: {updates}"
    );

    let id = new_id();
    owner(
        &origin,
        "/api/updates/return",
        Some(json!({"id": id, "version": "1.0.0"})),
        400,
    )
    .await?;
    let accepted = owner(&origin, "/api/updates/return", Some(json!({"id": id})), 202).await?;
    ensure!(accepted["accepted"] == true, "return: {accepted}");
    ensure!(
        *locked(&returns) == [json!({"type": "return", "id": id})],
        "launcher saw {:?}",
        locked(&returns)
    );

    locked(&state)["returnError"] = json!("An update is running. Go back after it finishes.");
    let refused = owner(
        &origin,
        "/api/updates/return",
        Some(json!({"id": new_id()})),
        409,
    )
    .await?;
    ensure!(
        refused["error"] == "An update is running. Go back after it finishes.",
        "refusal: {refused}"
    );

    *locked(&state) = json!({"canReturn": false, "lastReturn": {"id": id, "status": "done",
        "version": "1.0.0", "automatic": false, "data": "kept"}});
    let updates = owner(&origin, "/api/updates", None, 200).await?;
    ensure!(updates["canReturn"] == false, "canReturn after: {updates}");
    ensure!(
        updates["lastReturn"]["data"] == "kept",
        "lastReturn: {updates}"
    );
    Ok(())
}

fn private_file(path: &Path, contents: &[u8]) -> Result<()> {
    fs::write(path, contents)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

enum Server<'a> {
    /// A script started as the release's server.
    Script(&'a str),
    /// The contract fixture in this mode.
    Fixture(&'a str),
}

/// Release `<version>-<commit8>` running `server` and shipping the built
/// launcher; `feed` also offers it as the latest release.
fn release(
    releases: &Path,
    version: &str,
    commit: &str,
    server: Server,
    feed: bool,
) -> Result<Value> {
    let id = format!("{version}-{}", &commit[..8]);
    let directory = releases.join(&id);
    match server {
        Server::Script(script) => {
            fs::create_dir_all(directory.join("bin"))?;
            let binary = directory.join("bin/minarbot-server");
            fs::write(&binary, script)?;
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o700))?;
            release_fixture::ship_launcher(&directory)?;
        }
        Server::Fixture(mode) => release_fixture::install_native(&directory, version, mode)?,
    }
    fs::write(
        directory.join("package.json"),
        json!({"version": version}).to_string(),
    )?;
    let info = release_fixture::info(releases, &id, version, commit, "Fixture")?;
    release_fixture::write_metadata(releases, &info, feed)?;
    Ok(info)
}

#[tokio::test]
async fn update_that_stops_after_it_was_kept_goes_back_by_itself() -> Result<()> {
    let _slots = Servers::reserve(1).await?;
    let dir = TestRoot::new()?;
    let (data, releases) = (dir.dir("data")?, dir.dir("releases")?);
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700))?;
    let port = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port();
    let origin = format!("http://127.0.0.1:{port}");
    let socket = data.join("launcher.sock");
    let server_config = dir.path().join("server.json");
    private_file(
        &server_config,
        json!({"database": data.join("minarbot.sqlite"), "port": port,
            "updates": {"releasesDir": releases, "launcherSocket": socket}})
        .to_string()
        .as_bytes(),
    )?;
    let package: Value = serde_json::from_slice(&fs::read(
        release_fixture::repository().join("app/package.json"),
    )?)?;
    let version = package["version"].as_str().ok_or("package version")?;
    let wrapper = format!(
        "#!/bin/sh\nexec '{}' --test-config < '{}'\n",
        minarbot_testkit::server::server_binary(None)?.display(),
        server_config.display()
    );
    let current = release(&releases, version, OLD, Server::Script(&wrapper), false)?;
    release_fixture::select(&releases, "current", current["id"].as_str().ok_or("id")?)?;
    // The candidate answers its health check, then stops 2.5 seconds after it starts.
    release(
        &releases,
        "99.0.0",
        NEW,
        Server::Fixture("healthy+crash2500"),
        true,
    )?;
    let launcher_config = dir.path().join("launcher.json");
    private_file(
        &launcher_config,
        json!({"dataDir": data, "releasesDir": releases, "port": port,
            "trialTimeoutMs": 15_000, "probationMs": 60_000})
        .to_string()
        .as_bytes(),
    )?;
    let mut launcher = LauncherProcess::start(&launcher_config, dir.path())?;
    let outcome: Result<()> = async {
        until_within("current release", Duration::from_secs(30), || async {
            let ready =
                socket.exists() && owner(&origin, "/api/environment", None, 200).await.is_ok();
            Ok(ready.then_some(()))
        })
        .await?;
        let before = owner(&origin, "/api/updates", None, 200).await?;
        ensure!(before["available"]["version"] == "99.0.0", "{before}");
        let id = new_id();
        owner(
            &origin,
            "/api/updates/apply",
            Some(json!({"id": id, "version": "99.0.0"})),
            202,
        )
        .await?;
        let state = data.join("update-state.json");
        let last = until_within("automatic return", Duration::from_secs(60), || async {
            let state: Value = serde_json::from_slice(&fs::read(&state)?)?;
            Ok((state["lastReturn"]["status"] == "done").then_some(state))
        })
        .await?;
        ensure!(
            last["lastAttempt"]["status"] == "done",
            "kept first: {last}"
        );
        ensure!(last["lastReturn"]["automatic"] == true, "{last}");
        ensure!(last["lastReturn"]["data"] == "kept", "{last}");
        ensure!(last["current"] == current["id"], "{last}");
        let after = until_within(
            "previous release serving",
            Duration::from_secs(30),
            || async { Ok(owner(&origin, "/api/updates", None, 200).await.ok()) },
        )
        .await?;
        ensure!(after["current"]["version"] == version, "{after}");
        ensure!(after["lastReturn"]["automatic"] == true, "{after}");
        ensure!(after["canReturn"] == false, "{after}");
        ensure!(
            launcher.exited()?.is_none(),
            "launcher keeps serving: {}",
            launcher.logs()
        );
        Ok(())
    }
    .await;
    launcher.stop().await?;
    if let Err(error) = outcome {
        return Err(format!("{error}\n{}", launcher.logs()).into());
    }
    Ok(())
}
