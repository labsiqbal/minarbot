//! CLI engine update detection, safety guards (read-only system packages and
//! active turns), official updater execution, and owner-paired remote access.

use crate::pr_support::{call, first_machine, pair};
use minarbot_testkit::{
    http_stub::{HttpStub, StubResponse},
    prelude::*,
    server::start_pair,
    wait::until_value,
};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

fn write_exec(path: &Path, body: &str) -> Result<()> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn engine<'a>(envelope: &'a Value, runtime: &str) -> Result<&'a Value> {
    envelope["engines"]
        .as_array()
        .and_then(|list| list.iter().find(|item| item["runtime"] == runtime))
        .ok_or_else(|| format!("missing runtime {runtime} in {envelope}").into())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_updates_detect_guard_apply_and_require_owner_pairing() -> Result<()> {
    let registry = HttpStub::start(|req| {
        if req.path().contains("codex") {
            StubResponse::status_json(200, &json!({"version": "0.179.0"}))
        } else if req.path().contains("claude-code") {
            StubResponse::status_json(200, &json!({"version": "2.1.355"}))
        } else if req.path().contains("antigravity-cli") {
            StubResponse::status_json(200, &json!({"version": "1.6.1"}))
        } else {
            StubResponse::status_json(404, &json!({"error": "not found"}))
        }
    })
    .await?;

    let peer_root = TestRoot::new()?;
    let owner_root = TestRoot::new()?;
    let writable_bin = owner_root.dir("writable-bin")?;
    let readonly_bin = owner_root.dir("readonly-bin")?;
    let fake_dir = owner_root.dir("fake")?;
    let fake_codex = minarbot_testkit::fakes::install(
        minarbot_testkit::fakes::Fake::Codex,
        &fake_dir,
        "fake-codex",
    )?;
    let codex_home = owner_root.dir("codex-home")?;
    fs::write(
        codex_home.join("auth.json"),
        "{\"tokens\":{\"access_token\":\"fake\"}}",
    )?;
    let state_file = owner_root.path().join("codex-version.txt");
    fs::write(&state_file, "codex-cli 0.177.3\n")?;
    let codex_path = writable_bin.join("codex");
    write_exec(
        &codex_path,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  cat '{}'\n  exit 0\nfi\nif [ \"$1\" = \"update\" ]; then\n  printf 'codex-cli 0.179.0\\n' > '{}'\n  echo 'Updated codex-cli to 0.179.0'\n  exit 0\nfi\nexec '{}' \"$@\"\n",
            state_file.display(),
            state_file.display(),
            fake_codex.display(),
        ),
    )?;
    let ro_claude = readonly_bin.join("claude");
    write_exec(
        &ro_claude,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  echo '2.1.353 (Claude Code)'\n  exit 0\nfi\nexit 1\n",
    )?;
    fs::set_permissions(&readonly_bin, fs::Permissions::from_mode(0o555))?;

    let (peer, mut owner) = start_pair(
        &peer_root,
        ServerConfig::new().option("machines", json!({"healthIntervalMs": 200})),
        &owner_root,
        ServerConfig::new()
            .option("machines", json!({"healthIntervalMs": 200}))
            .path_prefix(&writable_bin)
            .env("NPM_CONFIG_REGISTRY", registry.origin()),
    )
    .await?;

    // Configure claude with explicit binaryPath in the read-only directory.
    let result = run_checks(&peer, &mut owner, &ro_claude, &codex_home).await;
    // Always restore writable mode so TestRoot cleanup removes readonly_bin.
    let _ = fs::set_permissions(&readonly_bin, fs::Permissions::from_mode(0o755));
    result
}

async fn run_checks(
    peer: &Server,
    owner: &mut Server,
    ro_claude: &Path,
    codex_home: &Path,
) -> Result<()> {
    owner
        .post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "claude-sys",
                "kind": "claude",
                "displayName": "Claude System",
                "enabled": true,
                "binaryPath": ro_claude.to_string_lossy(),
            }),
            201,
        )
        .await?;

    let initial = owner.get("/api/provider-instances/cli-updates").await?;
    let codex = engine(&initial, "codex")?;
    ensure!(
        codex["installed"] == true
            && codex["installedVersion"] == "0.177.3"
            && codex["latestVersion"] == "0.179.0"
            && codex["updateAvailable"] == true
            && codex["canUpdate"] == true
            && codex["method"] == "standalone",
        "unexpected codex status: {codex}"
    );
    let claude = engine(&initial, "claude")?;
    ensure!(
        claude["installed"] == true
            && claude["installedVersion"] == "2.1.353"
            && claude["latestVersion"] == "2.1.355"
            && claude["updateAvailable"] == true
            && claude["canUpdate"] == false
            && claude["method"] == "system",
        "unexpected claude status: {claude}"
    );

    // Provider list hydrates clean semver versions.
    let providers = owner.get("/api/provider-instances").await?;
    let list = providers["providers"].as_array().ok_or("providers array")?;
    ensure!(
        list.iter()
            .any(|p| p["kind"] == "codex" && p["version"] == "0.177.3"),
        "codex version missing from provider list: {providers}"
    );
    ensure!(
        list.iter()
            .any(|p| p["id"] == "claude-sys" && p["version"] == "2.1.353"),
        "claude version missing from provider list: {providers}"
    );

    // Read-only system package refuses update.
    owner
        .post_expect(
            "/api/provider-instances/cli-updates/apply",
            json!({"id": new_id(), "runtime": "claude"}),
            409,
        )
        .await?;

    // Configure codex homePath so Fake::Codex passes auth checks for the live HOLD turn.
    owner
        .post_expect(
            "/api/provider-instances/codex/update",
            json!({
                "id": new_id(),
                "instanceId": "codex",
                "revision": 1,
                "homePath": codex_home.to_string_lossy(),
            }),
            200,
        )
        .await?;

    // Active running turn on codex blocks update with 409.
    let agent = owner
        .post_expect(
            "/api/agents",
            json!({
                "id": new_id(),
                "name": "CodexWorker",
                "model": "fixture",
                "instructions": "Help",
                "providerInstance": "codex"
            }),
            201,
        )
        .await?["id"]
        .as_str()
        .ok_or("agent id")?
        .to_owned();
    let turn_id = new_id();
    let turns = format!("/api/agents/{agent}/turns");
    owner
        .post_expect(&turns, json!({"id": turn_id, "text": "HOLD"}), 202)
        .await?;
    owner
        .wait_row(&turns, &turn_id, |row| row["status"] == "running")
        .await?;
    let busy = owner.get("/api/provider-instances/cli-updates").await?;
    ensure!(
        engine(&busy, "codex")?["runningTurns"] == 1,
        "expected runningTurns=1 for codex: {busy}"
    );
    owner
        .post_expect(
            "/api/provider-instances/cli-updates/apply",
            json!({"id": new_id(), "runtime": "codex"}),
            409,
        )
        .await?;

    // Shared non-owner pairing cannot read or apply CLI updates.
    let (owner_on_peer, ..) = pair(peer, owner).await?;
    let peer_on_owner = first_machine(owner).await?;
    let owner_id = owner_on_peer["id"].as_str().ok_or("owner id")?.to_owned();
    let fwd = format!("/api/machines/{owner_id}/forward/provider-instances/cli-updates");
    call(
        owner,
        "/api/machines/agent-access",
        Some(json!({"id": new_id(), "environmentId": peer_on_owner["id"], "allowed": true})),
        200,
    )
    .await?;
    until_value(
        "shared agent access",
        || async { first_machine(peer).await },
        |m| m["agentAccess"] == true && m["sameOwner"] != true,
    )
    .await?;
    call(peer, &fwd, None, 404).await?;
    call(
        peer,
        &format!("{fwd}/apply"),
        Some(json!({"id": new_id(), "all": true})),
        404,
    )
    .await?;

    // Upgrade to owner-code pairing, finish running turn, and update remotely.
    let owner_code = call(
        owner,
        "/api/pairing-codes",
        Some(json!({"id": new_id(), "sameOwner": true})),
        200,
    )
    .await?;
    call(
        peer,
        "/api/machines",
        Some(json!({
            "id": new_id(),
            "environmentId": owner_id,
            "sameOwner": true,
            "code": owner_code["code"]
        })),
        200,
    )
    .await?;
    until_value(
        "owner pairing active",
        || async { first_machine(peer).await },
        |m| m["sameOwner"] == true && m["agentAccess"] == true,
    )
    .await?;
    owner
        .post(
            &format!("{turns}/{turn_id}/cancel"),
            json!({"id": new_id()}),
        )
        .await?;
    owner
        .wait_row(&turns, &turn_id, |row| row["status"] == "cancelled")
        .await?;

    let applied = call(
        peer,
        &format!("{fwd}/apply"),
        Some(json!({"id": new_id(), "all": true})),
        200,
    )
    .await?;
    let updated_codex = engine(&applied, "codex")?;
    ensure!(
        updated_codex["installedVersion"] == "0.179.0" && updated_codex["updateAvailable"] == false,
        "codex did not update: {updated_codex}"
    );
    let providers_after = owner.get("/api/provider-instances").await?;
    ensure!(
        providers_after["providers"]
            .as_array()
            .is_some_and(|rows| rows
                .iter()
                .any(|p| p["kind"] == "codex" && p["version"] == "0.179.0")),
        "provider list stale after update: {providers_after}"
    );
    Ok(())
}
