//! The secrets in a backup: with the passphrase every one keeps working on the
//! restored copy, Vault's keyring key included; without it every one is cleared
//! and listed for re-entry, none shows as set, and each can be entered again.
//! A key file that goes missing outside a restore can be cleared the same way
//! from the backup screen.

use minarbot_testkit::{
    backup::{self, Passphrase},
    http::Method,
    http_stub::{HttpStub, StubResponse},
    prelude::*,
};

const PROVIDER_KEY: &str = "sk-backup-provider-key";
const DECISION_KEY: &str = "sk-or-backup-decision-key";
const DECISIONS: &str = "/api/settings/decisions";

struct Stubs {
    models: HttpStub,
    decisions: HttpStub,
}

async fn stubs() -> Result<Stubs> {
    let models = HttpStub::start(|request| {
        if request.header("authorization") == Some(&format!("Bearer {PROVIDER_KEY}")) {
            StubResponse::json(&json!({"object": "list", "data": [{"id": "fixture-model"}]}))
        } else {
            StubResponse::status(401)
        }
    })
    .await?;
    let decisions = HttpStub::start(|request| {
        if request.header("authorization") == Some(&format!("Bearer {DECISION_KEY}")) {
            StubResponse::json(&json!({"answers": {"check": {"type": "noul", "noul": 0.9}},
                "usage": {"input_tokens": 3, "output_tokens": 0}}))
        } else {
            StubResponse::status(401)
        }
    })
    .await?;
    Ok(Stubs { models, decisions })
}

/// Vault keeps its key in the data folder's keyring store, as on a host
/// without a system keyring; the owner's keyring is never touched.
fn config(stubs: &Stubs) -> ServerConfig {
    ServerConfig::new()
        .option("testDataKeyring", true)
        .option("decisionOrigin", stubs.decisions.origin())
}

/// A provider key (file key) and the decision model key (Vault, keyring key).
async fn seed(app: &Server, stubs: &Stubs) -> Result<()> {
    add_instance(app, stubs, "keyed", 201).await?;
    app.post_expect(
        DECISIONS,
        json!({"id": new_id(), "revision": 0, "enabled": true, "memory": false,
            "routing": false, "ui": true, "provider": "auto", "model": "",
            "key": {"provider": "openrouter", "value": DECISION_KEY}}),
        200,
    )
    .await?;
    Ok(())
}

async fn add_instance(app: &Server, stubs: &Stubs, instance: &str, status: u16) -> Result<Value> {
    app.post_expect(
        "/api/provider-instances",
        json!({"id": new_id(), "instanceId": instance, "kind": "openai-compatible",
            "displayName": instance, "enabled": true,
            "environment": [
                {"name": "OPENAI_BASE_URL", "value": format!("{}/v1", stubs.models.origin()), "secret": false},
                {"name": "OPENAI_API_KEY", "value": PROVIDER_KEY, "secret": true}
            ]}),
        status,
    )
    .await
}

async fn test_instance(app: &Server, instance: &str) -> Result<minarbot_testkit::http::Reply> {
    app.call(
        Method::POST,
        &format!("/api/provider-instances/{instance}/test"),
        Some(json!({"id": new_id(), "instanceId": instance})),
    )
    .await
}

async fn check_decisions(app: &Server) -> Result<minarbot_testkit::http::Reply> {
    app.call(
        Method::POST,
        &format!("{DECISIONS}/check"),
        Some(json!({"id": new_id()})),
    )
    .await
}

/// Pages that hide instance secrets from previews still load when a secret
/// was cleared or cannot be read.
async fn previews_load(app: &Server, problems: &mut Vec<String>) -> Result<()> {
    for path in [
        "/api/sidebar/summary",
        "/api/agents/board",
        "/api/vulp/monitor",
    ] {
        let reply = app.call(Method::GET, path, None).await?;
        if reply.status != 200 {
            problems.push(format!("{path}: {} {}", reply.status, reply.body));
        }
    }
    Ok(())
}

fn says(reply: &minarbot_testkit::http::Reply, status: u16, text: &str) -> bool {
    reply.status == status
        && reply.body["error"]
            .as_str()
            .is_some_and(|message| message.contains(text))
}

async fn api_key(app: &Server, instance: &str) -> Result<Value> {
    let list = app.get("/api/provider-instances").await?;
    let row = list["providers"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == instance))
        .ok_or_else(|| format!("instance {instance}: {list}"))?;
    row["environment"]
        .as_array()
        .and_then(|values| {
            values
                .iter()
                .find(|value| value["name"] == "OPENAI_API_KEY")
        })
        .cloned()
        .ok_or_else(|| format!("no API key entry: {row}").into())
}

fn home_file(root: &TestRoot, name: &str, bytes: &[u8]) -> Result<std::path::PathBuf> {
    let file = root.path().join(name);
    std::fs::write(&file, bytes)?;
    Ok(file)
}

/// Backs `app` up and returns the file and an empty root to restore into.
async fn backup_file(app: &Server, home: &TestRoot) -> Result<(std::path::PathBuf, TestRoot)> {
    let file = home.path().join("backup.tar");
    std::fs::write(&file, backup::download(app).await?)?;
    Ok((file, TestRoot::new()?))
}

#[tokio::test]
async fn a_restore_with_the_passphrase_keeps_every_secret_working() -> Result<()> {
    let stubs = stubs().await?;
    let root = TestRoot::new()?;
    let app = root.start(config(&stubs)).await?;
    seed(&app, &stubs).await?;
    let (file, restored) = backup_file(&app, &root).await?;

    let (code, refused) = backup::restore_attempt(
        &file,
        &restored.database(),
        Passphrase::Given("not the passphrase"),
    )
    .await?;
    ensure!(
        code != 0
            && refused["error"]
                .as_str()
                .is_some_and(|error| error.starts_with("The passphrase does not open this backup.")),
        "wrong passphrase: {refused}"
    );
    // A changed byte in the sealed keys is damage, not a wrong passphrase.
    let mut bytes = std::fs::read(&file)?;
    let sealed = br#""sealed":""#;
    let at = bytes
        .windows(sealed.len())
        .position(|window| window == sealed)
        .ok_or("no sealed keys")?
        + sealed.len()
        + 4;
    bytes[at] = if bytes[at] == b'A' { b'B' } else { b'A' };
    let damaged = home_file(&root, "damaged.tar", &bytes)?;
    let (code, refused) = backup::restore_attempt(
        &damaged,
        &restored.database(),
        Passphrase::Given(backup::PASSPHRASE),
    )
    .await?;
    ensure!(
        code != 0 && refused["error"] == "This backup file is damaged or incomplete.",
        "damaged keys: {refused}"
    );
    let data = restored.path().join("data");
    let left: Vec<_> = std::fs::read_dir(&data)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name())
                .collect()
        })
        .unwrap_or_default();
    ensure!(left.is_empty(), "a refused restore left {left:?}");

    let result = backup::restore_workspace(&file, &restored.database()).await?;
    ensure!(
        result["keys"] == "restored" && result["reenter"] == json!([]),
        "restore: {result}"
    );
    let copy = restored.start(config(&stubs)).await?;
    let tested = test_instance(&copy, "keyed").await?;
    ensure!(
        tested.status == 200 && tested.body["ok"] == true,
        "provider key: {} {}",
        tested.status,
        tested.body
    );
    let checked = check_decisions(&copy).await?;
    ensure!(
        checked.status == 200,
        "decision model key: {} {}",
        checked.status,
        checked.body
    );
    let summary = copy.get("/api/backup").await?;
    ensure!(
        summary["unreadable"] == json!([]) && summary["reenter"] == json!([]),
        "backup screen: {summary}"
    );
    Ok(())
}

#[tokio::test]
async fn a_restore_without_the_passphrase_asks_for_every_secret_again() -> Result<()> {
    let stubs = stubs().await?;
    let root = TestRoot::new()?;
    let app = root.start(config(&stubs)).await?;
    seed(&app, &stubs).await?;
    let (file, restored) = backup_file(&app, &root).await?;
    let result = backup::restore_with(&file, &restored.database(), Passphrase::Without).await?;
    let listed = result["reenter"].clone();
    let lists = |prefix: &str| {
        listed.as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item.as_str().is_some_and(|item| item.starts_with(prefix)))
        })
    };
    ensure!(
        result["keys"] == "left out" && lists("keyed: OPENAI_API_KEY") && lists("Vault entry "),
        "restore: {result}"
    );

    let copy = restored.start(config(&stubs)).await?;
    let mut problems = Vec::new();
    let entry = api_key(&copy, "keyed").await?;
    if entry["valueRedacted"] != false {
        problems.push(format!("provider key shows as set: {entry}"));
    }
    let tested = test_instance(&copy, "keyed").await?;
    if !says(&tested, 409, "Enter it again") {
        problems.push(format!(
            "provider key in use: {} {}",
            tested.status, tested.body
        ));
    }
    let decisions = copy.get(DECISIONS).await?;
    if decisions["keys"]["openrouter"] != false {
        problems.push(format!("decision key shows as set: {decisions}"));
    }
    if check_decisions(&copy).await?.status == 200 {
        problems.push("decision model answered without its key".into());
    }
    let summary = copy.get("/api/backup").await?;
    if summary["reenter"] != listed || summary["unreadable"] != json!([]) {
        problems.push(format!("backup screen: {summary}"));
    }
    previews_load(&copy, &mut problems).await?;
    ensure!(
        problems.is_empty(),
        "after a restore without the passphrase: {problems:?}"
    );

    // Each secret can be entered again.
    add_instance(&copy, &stubs, "again", 201).await?;
    let again = test_instance(&copy, "again").await?;
    ensure!(
        again.status == 200,
        "re-entered provider key: {} {}",
        again.status,
        again.body
    );
    copy.post_expect(
        DECISIONS,
        json!({"id": new_id(), "revision": decisions["revision"], "enabled": true, "memory": false,
            "routing": false, "ui": true, "provider": "auto", "model": "",
            "key": {"provider": "openrouter", "value": DECISION_KEY}}),
        200,
    )
    .await?;
    let checked = check_decisions(&copy).await?;
    ensure!(
        checked.status == 200,
        "re-entered decision key: {} {}",
        checked.status,
        checked.body
    );
    let dismissed = copy
        .post_expect("/api/backup/dismiss", json!({"id": new_id()}), 200)
        .await?;
    ensure!(dismissed["reenter"] == json!([]), "dismissed: {dismissed}");
    Ok(())
}

#[tokio::test]
async fn a_missing_key_file_can_be_cleared_from_the_backup_screen() -> Result<()> {
    let stubs = stubs().await?;
    let root = TestRoot::new()?;
    let mut app = root.start(config(&stubs)).await?;
    add_instance(&app, &stubs, "keyed", 201).await?;
    app.shutdown().await?;
    std::fs::remove_file(root.path().join("data/state.sqlite.provider-key"))?;
    app.restart().await?;
    let summary = app.get("/api/backup").await?;
    ensure!(
        summary["unreadable"]
            == json!([{"key": ".provider-key", "file": "state.sqlite.provider-key",
                "protects": "Provider keys and the voice service key"}]),
        "unreadable: {summary}"
    );
    let mut problems = Vec::new();
    previews_load(&app, &mut problems).await?;
    ensure!(problems.is_empty(), "with a missing key file: {problems:?}");
    app.post_expect("/api/backup/clear", json!({"id": new_id()}), 400)
        .await?;
    let cleared = app
        .post_expect(
            "/api/backup/clear",
            json!({"id": new_id(), "confirmed": true}),
            200,
        )
        .await?;
    ensure!(
        cleared["unreadable"] == json!([])
            && cleared["reenter"] == json!(["keyed: OPENAI_API_KEY"]),
        "cleared: {cleared}"
    );
    ensure!(
        api_key(&app, "keyed").await?["valueRedacted"] == false,
        "cleared key shows as set"
    );
    add_instance(&app, &stubs, "again", 201).await?;
    let again = test_instance(&app, "again").await?;
    ensure!(
        again.status == 200,
        "new key: {} {}",
        again.status,
        again.body
    );
    Ok(())
}
