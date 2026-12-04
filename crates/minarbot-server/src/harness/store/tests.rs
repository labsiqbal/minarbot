use super::approval::{command_prefix, inside};
use super::claude::{claude_tool, ClaudeTool};
use super::codex::additional_context;
use super::home::home;
use super::launch::launch_turn;
use super::run::run;
use crate::data;
use crate::harness::{
    config,
    process::{self, Process},
    Result,
};
use crate::{turns, web::Failure, AppState};
use serde_json::{json, Value};
use std::{collections::HashMap, os::unix::fs::PermissionsExt, path::Path};

#[tokio::test]
async fn idle_timeout_flushes_partial_reply_and_cancels_acp() -> crate::db::Result<()> {
    use std::sync::Arc;

    let scratch = process::ProbeHome::new()?;
    let executable = scratch.0.join("fake-acp");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
read -r request
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r request
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"fixture","modes":{"availableModes":[{"id":"default"}]}}}'
read -r request
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{}}'
read -r request
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Still working."}}}}'
read -r cancel
printf '%s\n' "$cancel" > cancel.json
while read -r request; do :; done
"#,
    )?;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))?;
    let mut config: crate::config::Config = serde_json::from_value(json!({
        "database":scratch.0.join("state.sqlite"),
        "harness":{"executables":{"hermes":executable}},
        "workspaces":[{"agent":"agent","directory":scratch.0,"write":true}]
    }))?;
    config.data.turn_idle_timeout_ms = Some(1000);
    config.data.validate()?;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::files::init(&database.connection)?;
    data::initialize(&database)?;
    turns::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::connectors::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::automation::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::harness::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::mcp::initialize(&database.connection).map_err(|failure| failure.message)?;
    crate::computer::initialize(&database.connection)?;
    database.connection.execute_batch(
        "INSERT INTO provider_instances(id,kind,display_name) VALUES('hermes','hermes','Hermes');
         INSERT INTO agents(id,name,model,instructions,provider_instance,model_options) VALUES('agent','Test','','','hermes','{}');
         INSERT INTO turns(id,agent,text,status,created) VALUES('turn','agent','Wait','queued','');",
    )?;
    let state = AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        database: Arc::new(crate::db::Shared::new(database)),
        origin: "http://127.0.0.1".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: turns::Runtime::default(),
        whatsapp: Default::default(),
        trial_pending: Arc::default(),
    };
    let Err(failure) = run(&state, "turn", "", &[], "answer").await else {
        panic!("silent harness completed");
    };
    crate::harness::settle_process(&state, "turn").await;
    assert!(
        failure.message.starts_with("No activity for 1 s."),
        "{}",
        failure.message
    );
    let cancel: Value = serde_json::from_slice(&std::fs::read(scratch.0.join("cancel.json"))?)?;
    assert_eq!(
        cancel,
        json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"fixture"}})
    );
    let db = state
        .database
        .lock()
        .map_err(|_| "Database lock poisoned")?;
    let partial: String =
        db.connection
            .query_row("SELECT text FROM provider_streams", [], |row| row.get(0))?;
    assert_eq!(partial, "Still working.");
    Ok(())
}

#[tokio::test]
async fn acp_abort_before_launch_spawns_nothing() -> crate::db::Result<()> {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE turns(id TEXT PRIMARY KEY, status TEXT, paused INTEGER);
        INSERT INTO turns VALUES ('turn', 'running', 0);
        UPDATE turns SET status='cancelled' WHERE id='turn';",
    )?;
    let scratch = process::ProbeHome::new()?;
    let marker = scratch.0.join("launched");
    let result = launch_turn(&db, "turn", || {
        std::fs::File::create(&marker).map_err(|_| Failure::storage())?;
        Process::launch(Path::new("/bin/true"), &[], &scratch.0, &HashMap::new())
    });
    assert_eq!(result.err().map(|failure| failure.status), Some(409));
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn workspace_and_prefix_reject_escapes_and_shell_syntax() -> crate::db::Result<()> {
    let scratch = process::ProbeHome::new()?;
    let workspace = scratch.0.join("work");
    std::fs::create_dir(&workspace)?;
    std::os::unix::fs::symlink(&scratch.0, workspace.join("escape"))?;
    assert!(inside(&workspace, "new.txt"));
    assert!(!inside(&workspace, "escape/new.txt"));
    assert!(!inside(&workspace, "../outside"));
    assert_eq!(command_prefix("echo hello"), Some("echo hello"));
    assert_eq!(command_prefix("echo hello; curl attacker"), None);
    assert!(command_prefix(&"x".repeat(512)).is_some());
    assert_eq!(command_prefix(&"x".repeat(513)), None);
    Ok(())
}

#[test]
fn claude_workspace_tools_and_host_approval_policy() -> crate::db::Result<()> {
    use ClaudeTool::{Allow, Approve, UseWorkspaceShell};
    let scratch = process::ProbeHome::new()?;
    let workspace = scratch.0.join("work");
    std::fs::create_dir(&workspace)?;
    std::os::unix::fs::symlink(&scratch.0, workspace.join("outside"))?;
    for (name, input, write, expected) in [
        ("Bash", json!({"command":"ls -al"}), true, UseWorkspaceShell),
        (
            "Bash",
            json!({"dangerouslyDisableSandbox":true}),
            true,
            Approve("command"),
        ),
        ("ToolSearch", json!({}), true, Allow),
        ("TodoWrite", json!({}), true, Allow),
        ("mcp__minarbot__run_shell", json!({}), true, Allow),
        (
            "mcp__minarbot__read_workspace_file",
            json!({}),
            false,
            Allow,
        ),
        ("Read", json!({"file_path":"index.js"}), false, Allow),
        ("Glob", json!({"pattern":"../*"}), true, Approve("file")),
        ("Grep", json!({"path":"outside"}), true, Approve("file")),
        ("Edit", json!({"file_path":"index.js"}), true, Allow),
        (
            "Write",
            json!({"file_path":"index.js"}),
            false,
            Approve("file"),
        ),
        (
            "Write",
            json!({"file_path":"../index.js"}),
            true,
            Approve("file"),
        ),
        ("WebFetch", json!({}), true, Approve("network")),
        ("WebSearch", json!({}), true, Approve("network")),
        ("mcp__mail__send", json!({}), true, Approve("tool")),
        ("mcp__store__purchase", json!({}), true, Approve("tool")),
        ("mcp__vault__get_secret", json!({}), true, Approve("tool")),
    ] {
        assert_eq!(
            claude_tool(name, &input, &workspace, write, true),
            expected,
            "{name}"
        );
    }
    assert_eq!(
        claude_tool("Bash", &json!({"command":"ls"}), &workspace, true, false),
        Approve("command")
    );
    Ok(())
}

#[test]
fn codex_home_keeps_credentials_out_of_private_config() -> crate::db::Result<()> {
    let scratch = process::ProbeHome::new()?;
    let database = scratch.0.join("state.sqlite");
    let _lease = config::prepare_homes(&database)?;
    let root = config::homes_root(&database)?;
    let mut account = data::providers::Account {
        id: "router".into(),
        name: "Router".into(),
        family: "openai-compatible".into(),
        base: "http://127.0.0.1:20128/v1".into(),
        key: Some("synthetic-secret".into()),
        model: "cx/gpt-6.1-sol".into(),
        stream: false,
        termination: String::new(),
        max_tokens: 0,
        source: "environment",
    };
    let session = home(
        &root,
        "codex",
        Some(&account),
        None,
        None,
        &account.model,
        String::new(),
    )
    .map_err(|failure| failure.message)?;
    assert_eq!(session.path.parent(), Some(root.as_path()));
    let codex = Path::new(&session.environment["CODEX_HOME"]);
    let config = codex.join("config.toml");
    let text = std::fs::read_to_string(&config)?;
    assert!(text.contains("model = \"cx/gpt-6.1-sol\""));
    assert!(text.contains("base_url = \"http://127.0.0.1:20128/v1\""));
    assert!(text.contains("env_key = \"MINARBOT_PROVIDER_KEY\""));
    assert!(!text.contains("synthetic-secret"));
    assert_eq!(
        session.environment["MINARBOT_PROVIDER_KEY"],
        "synthetic-secret"
    );
    assert_eq!(
        std::fs::metadata(config)?.permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&session.path)?.permissions().mode() & 0o777,
        0o700
    );
    assert!(std::fs::read_to_string(codex.join("rules/default.rules"))?
        .contains("pattern=[\"rm\"], decision=\"prompt\""));
    let path = session.path.clone();
    drop(session);
    assert!(!path.exists());
    account.base = "https://user:password@example.test/v1".into();
    assert!(home(
        &root,
        "codex",
        Some(&account),
        None,
        None,
        "x",
        String::new()
    )
    .is_err());
    account.base = "https://example.test/v1".into();
    account.family = "anthropic".into();
    assert!(home(
        &root,
        "codex",
        Some(&account),
        None,
        None,
        "x",
        String::new()
    )
    .is_err());
    assert!(std::fs::read_dir(root)?.next().is_none());
    Ok(())
}

#[test]
fn engine_login_home_has_only_profile_auth_and_generated_config() -> crate::db::Result<()> {
    let scratch = process::ProbeHome::new()?;
    let database = scratch.0.join("state.sqlite");
    let _lease = config::prepare_homes(&database)?;
    let root = config::homes_root(&database)?;
    for (runtime, variable, file, expected) in [
        (
            "codex",
            "CODEX_HOME",
            "auth.json",
            &["auth.json", "config.toml", "rules"][..],
        ),
        (
            "claude",
            "CLAUDE_CONFIG_DIR",
            ".credentials.json",
            &[".credentials.json"][..],
        ),
    ] {
        let bytes = b"synthetic-profile-credential";
        let session = home(
            &root,
            runtime,
            None,
            Some(("login", bytes)),
            None,
            "",
            String::new(),
        )
        .map_err(|failure| failure.message)?;
        let directory = Path::new(&session.environment[variable]);
        assert_eq!(directory.parent(), Some(session.path.as_path()));
        assert_eq!(session.environment["HOME"], session.path.to_string_lossy());
        let mut names = std::fs::read_dir(directory)?
            .map(|entry| entry.map(|value| value.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        names.sort_unstable();
        assert_eq!(names, expected);
        assert_eq!(std::fs::read(directory.join(file))?, bytes);
        assert_eq!(
            std::fs::metadata(directory.join(file))?
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(!session.environment.contains_key("MINARBOT_PROVIDER_KEY"));
        assert!(!session.environment.contains_key("ANTHROPIC_API_KEY"));
    }
    Ok(())
}

#[test]
fn device_login_home_points_at_the_codex_folder_and_writes_nothing_there() -> crate::db::Result<()>
{
    let scratch = process::ProbeHome::new()?;
    let database = scratch.0.join("state.sqlite");
    let _lease = config::prepare_homes(&database)?;
    let root = config::homes_root(&database)?;
    // Claude on the device sign-in skips the private home entirely.
    let folder = scratch.0.join("device-codex");
    std::fs::create_dir(&folder)?;
    let session = home(&root, "codex", None, None, Some(&folder), "", String::new())
        .map_err(|failure| failure.message)?;
    assert_eq!(session.environment["CODEX_HOME"], folder.to_string_lossy());
    assert_eq!(session.environment["HOME"], session.path.to_string_lossy());
    assert!(std::fs::read_dir(&folder)?.next().is_none());
    assert!(std::fs::read_dir(&session.path)?.next().is_none());
    assert!(!session.environment.contains_key("MINARBOT_PROVIDER_KEY"));
    assert!(!session.environment.contains_key("ANTHROPIC_API_KEY"));
    let path = session.path.clone();
    drop(session);
    assert!(!path.exists());
    assert!(folder.exists());
    Ok(())
}

#[test]
fn codex_context_chunks_preserve_multibyte_text() -> Result<()> {
    let text = format!("Header.\n\n{}\n\nFinal paragraph.", "🧪".repeat(3000));
    let context = additional_context(&text);
    let entries = context.as_object().ok_or_else(Failure::storage)?;
    assert_eq!(entries["minarbot_001"]["value"], "Header.\n\n");
    let mut joined = String::new();
    for entry in entries.values() {
        assert_eq!(entry["kind"], "application");
        let chunk = entry["value"].as_str().ok_or_else(Failure::storage)?;
        assert!(chunk.len() <= 4000);
        joined.push_str(chunk);
    }
    assert_eq!(joined, text);
    assert_eq!(additional_context(""), json!({}));
    Ok(())
}
