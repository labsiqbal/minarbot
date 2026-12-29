//! The owner's machines show and control each other's Computers, Tasks and
//! Monitor over the paired link; a machine paired for agents alone cannot.

use crate::pr_support::{call, first_machine, pair};
use minarbot_testkit::{
    desktop::DesktopFixture,
    image,
    prelude::*,
    server::start_pair,
    socket::JsonSocket,
    vnc::{VncClient, VncServer},
    wait::{never, until_value},
};
use std::{os::fd::AsRawFd, time::Duration};

fn refused(result: Result<VncClient>, status: &str) -> Result<()> {
    match result {
        Ok(_) => Err(format!("socket accepted; expected {status}").into()),
        Err(error) if error.to_string().contains(status) => Ok(()),
        Err(error) => Err(format!("expected {status}, got {error}").into()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_paired_machine_sees_and_controls_a_computer_until_the_pairing_ends() -> Result<()> {
    let fixture = DesktopFixture::start(image::png(1280, 800, [255, 255, 255, 255])?).await?;
    let config = || ServerConfig::new().option("machines", json!({"healthIntervalMs": 200}));
    let (studio_root, workshop_root) = (TestRoot::new()?, TestRoot::new()?);
    let (studio, workshop) = start_pair(
        &studio_root,
        config(),
        &workshop_root,
        config()
            .computer_bridge(fixture.bridge())
            .option("testKeyring", json!({}))
            .option("desktop", fixture.options(json!({"idleMs": 600_000}))),
    )
    .await?;
    let agent = new_id();
    workshop
        .post(
            "/api/agents",
            json!({"id": agent, "name": "Ezra", "model": "fixture", "instructions": "Help."}),
        )
        .await?;

    let (on_studio, ..) = pair(&studio, &workshop).await?;
    let on_workshop = first_machine(&workshop).await?;
    let machine = on_studio["id"].as_str().ok_or("machine id")?.to_owned();
    let forward = |path: &str| format!("/api/machines/{machine}/forward/{path}");
    let project = workshop
        .post(
            "/api/projects",
            json!({"id": new_id(), "name": "App", "confirmWrite": true,
                "members": [{"agent": agent, "write": true}]}),
        )
        .await?;
    let development = format!(
        "projects/{}/development",
        project["id"].as_str().ok_or("project")?
    );
    let computer = format!("agents/{agent}/computer");
    call(
        &workshop,
        "/api/machines/agent-access",
        Some(json!({"id": new_id(), "environmentId": on_workshop["id"], "allowed": true})),
        200,
    )
    .await?;
    until_value(
        "shared agent access",
        || first_machine(&studio),
        |machine| machine["agentAccess"] == true && machine["sameOwner"] != true,
    )
    .await?;

    // Using an agent does not open its screen.
    for path in [
        computer.clone(),
        format!("{computer}/screenshot"),
        format!("{computer}/dev"),
        development.clone(),
        "vulp/monitor".into(),
        "vulp/tasks".into(),
        "browser-preview/agents".into(),
    ] {
        call(&studio, &forward(&path), None, 404).await?;
    }
    for path in ["start", "control", "vnc-ticket", "input"] {
        let path = forward(&format!("{computer}/{path}"));
        call(&studio, &path, Some(json!({})), 404).await?;
    }
    let answer = forward("vault/respond");
    call(&studio, &answer, Some(json!({})), 404).await?;
    let socket = |path: &str| studio.url(&forward(path));
    refused(
        VncClient::connect(
            &socket(&format!("{computer}/vnc?ticket=guess")),
            studio.origin(),
            &[],
        )
        .await,
        "404",
    )?;

    let code = call(
        &workshop,
        "/api/pairing-codes",
        Some(json!({"id": new_id(), "sameOwner": true})),
        200,
    )
    .await?;
    call(
        &studio,
        "/api/machines",
        Some(
            json!({"id": new_id(), "environmentId": machine, "sameOwner": true,
            "code": code["code"]}),
        ),
        200,
    )
    .await?;
    until_value(
        "owner pairing",
        || first_machine(&studio),
        |machine| machine["sameOwner"] == true,
    )
    .await?;

    let saved = call(
        &studio,
        &forward(&development),
        Some(
            json!({"id": new_id(), "revision": 0, "repo": "team/app", "base": "main",
            "github": false, "sandbox": false, "prefixes": "agents/",
            "members": [{"agent": agent, "git": "read"}]}),
        ),
        200,
    )
    .await?;
    ensure!(
        saved["repo"] == "team/app" && saved["members"][0]["git"] == "read",
        "development settings: {saved}"
    );
    call(&studio, &forward("vulp/monitor"), None, 200).await?;
    call(&studio, &forward("vulp/tasks"), None, 200).await?;
    call(
        &studio,
        &forward(&computer),
        Some(json!({"id": new_id(), "revision": 0, "enabled": true})),
        200,
    )
    .await?;
    let start = forward(&format!("{computer}/start"));
    call(&studio, &start, Some(json!({})), 200).await?;
    ensure!(fixture.launches().len() == 1, "the desktop did not start");
    for path in ["screenshot", "dev"] {
        call(&studio, &forward(&format!("{computer}/{path}")), None, 200).await?;
    }
    call(&studio, &forward("browser-preview/agents"), None, 200).await?;
    // A Computer's request for a private value is the owner's to answer;
    // none is waiting here.
    let value = json!({"agent": agent, "turn": new_id(), "call": "none", "value": "secret"});
    call(&studio, &answer, Some(value), 409).await?;
    let x11 = fixture
        .directory()
        .join("agent-desktops")
        .join(&agent)
        .join("x11");
    // Bind through the directory descriptor: the full path can exceed the
    // Unix socket length limit.
    let directory = std::fs::File::open(&x11)?;
    let desktop = VncServer::bind(std::path::Path::new(&format!(
        "/proc/self/fd/{}/vnc.sock",
        directory.as_raw_fd()
    )))
    .await?;
    let ticket = async |mode: &str, revision: i64| -> Result<String> {
        let path = forward(&format!("{computer}/vnc-ticket"));
        let body = json!({"mode": mode, "revision": revision});
        let ticket = call(&studio, &path, Some(body), 200).await?;
        let ticket = ticket["ticket"].as_str().ok_or("ticket")?;
        Ok(socket(&format!("{computer}/vnc?ticket={ticket}")))
    };

    let url = ticket("watch", 0).await?;
    refused(
        VncClient::connect(&url, "https://evil.invalid", &[]).await,
        "403",
    )?;
    let mut watcher = VncClient::connect(&url, studio.origin(), &[]).await?;
    watcher.handshake().await?;
    refused(VncClient::connect(&url, studio.origin(), &[]).await, "401")?;

    // What Workshop may do on Studio does not decide what Studio sees.
    call(
        &studio,
        "/api/machines/agent-access",
        Some(json!({"id": new_id(), "environmentId": machine, "allowed": false})),
        200,
    )
    .await?;
    never(
        "the view ends with Workshop's access",
        Duration::from_millis(300),
        || async { Ok(watcher.closed()) },
    )
    .await?;

    // Taking control there ends the watcher here, and input arrives.
    let control = forward(&format!("{computer}/control"));
    call(
        &studio,
        &control,
        Some(json!({"id": new_id(), "revision": 0, "operation": "take"})),
        200,
    )
    .await?;
    watcher.wait_closed().await?;
    let mut controller =
        VncClient::connect(&ticket("control", 1).await?, studio.origin(), &[]).await?;
    controller.handshake().await?;
    controller.key(97, true).await?;
    desktop.wait_received(&[4, 1, 0, 0, 0, 0, 0, 97]).await?;

    // So does what the panels send without the live view.
    let input = json!({"revision": 1, "name": "computer_type", "args": {"text": "hello"}});
    call(
        &studio,
        &forward(&format!("{computer}/input")),
        Some(input),
        200,
    )
    .await?;
    ensure!(
        fixture
            .commands()
            .iter()
            .any(|command| command.text().contains("hello")),
        "typed text did not reach the desktop"
    );

    call(
        &workshop,
        "/api/machines/remove",
        Some(json!({"id": new_id(), "environmentId": on_workshop["id"]})),
        200,
    )
    .await?;
    controller.wait_closed().await?;
    for client in [&watcher, &controller] {
        client.close().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_browser_panel_drives_a_browser_on_the_owners_other_machine() -> Result<()> {
    if std::env::var_os("MINARBOT_SKIP_BROWSER").is_some_and(|value| value == "1") {
        return Ok(());
    }
    let (studio_root, workshop_root) = (TestRoot::new()?, TestRoot::new()?);
    let config = || ServerConfig::new().option("machines", json!({"healthIntervalMs": 200}));
    let (studio, workshop) = start_pair(&studio_root, config(), &workshop_root, config()).await?;
    let code = json!({"id": new_id(), "sameOwner": true});
    let code = call(&workshop, "/api/pairing-codes", Some(code), 200).await?;
    let pairing = json!({"id": new_id(), "origin": workshop.origin(), "sameOwner": true,
        "code": code["code"]});
    call(&studio, "/api/machines", Some(pairing), 200).await?;
    let machine = until_value(
        "owner pairing",
        || first_machine(&studio),
        |machine| machine["sameOwner"] == true,
    )
    .await?;
    let machine = machine["id"].as_str().ok_or("machine id")?;
    let url = studio.url(&format!(
        "/api/machines/{machine}/forward/browser-preview/ws"
    ));
    let mut socket = JsonSocket::connect(&url, studio.origin()).await?;
    let ready = socket
        .until(Duration::from_secs(20), |message| {
            matches!(message["type"].as_str(), Some("ready" | "unavailable"))
        })
        .await?;
    ensure!(ready["type"] == "ready", "browser session: {ready}");

    let unpair = json!({"id": new_id(), "environmentId": machine});
    call(&studio, "/api/machines/remove", Some(unpair), 200).await?;
    socket.closed_within(Duration::from_secs(5)).await
}
