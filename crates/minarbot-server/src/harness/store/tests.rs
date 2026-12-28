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
use serde_json::json;
use std::{collections::HashMap, os::unix::fs::PermissionsExt, path::Path};

#[tokio::test]
async fn idle_timeout_flushes_partial_codex_reply() -> crate::db::Result<()> {
    use std::sync::Arc;

    let scratch = process::ProbeHome::new()?;
    let executable = scratch.0.join("fake-codex");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
read -r request
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"userAgent":"fixture"}}'
read -r request
read -r request
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"thread":{"id":"fixture"}}}'
read -r request
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"turn":{"id":"turn"}}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"fixture","itemId":"message","delta":"Still working."}}'
while read -r request; do :; done
"#,
    )?;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))?;
    let mut config: crate::config::Config = serde_json::from_value(json!({
        "database":scratch.0.join("state.sqlite"),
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
    database.connection.execute(
        "INSERT INTO provider_instances(id,kind,display_name,binary_path) VALUES('codex','codex','Codex',?)",
        [executable.to_string_lossy()],
    )?;
    database.connection.execute_batch(
        "INSERT INTO agents(id,name,model,instructions,provider_instance,model_options) VALUES('agent','Test','','','codex','{}');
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
        trial_pending: Arc::default(),
    };
    let Err(failure) = run(&state, "turn", "", &[], "answer", false).await else {
        panic!("silent harness completed");
    };
    assert!(
        failure.message.starts_with("No activity for 1 s."),
        "{}",
        failure.message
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
async fn abort_before_launch_spawns_nothing() -> crate::db::Result<()> {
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
        claude_tool("Monitor", &json!({"command":"ls"}), &workspace, true, true),
        ClaudeTool::Approve("command")
    );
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

#[test]
fn claude_stream_aligns_thinking_offset_and_preserves_stop_hook_replies() -> crate::db::Result<()> {
    use std::sync::Arc;

    let scratch = process::ProbeHome::new()?;
    let config: crate::config::Config =
        serde_json::from_value(json!({"database":scratch.0.join("state.sqlite")}))?;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::turns::initialize_canonical(&database.connection).map_err(|e| e.message)?;
    database.connection.execute_batch(
        "INSERT INTO agents(id,name,model,instructions) VALUES('agent','Test','','');
         INSERT INTO turns(id,agent,text,status,created) VALUES('turn','agent','','running','');
         INSERT INTO provider_calls(seq,turn,agent,model,origin,purpose,status,created)
             VALUES (1,'turn','agent','','','completion','pending','');
         CREATE TABLE room_turns (turn TEXT);",
    )?;
    let state = AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        database: Arc::new(crate::db::Shared::new(database)),
        origin: "http://127.0.0.1".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: turns::Runtime::default(),
        trial_pending: Arc::default(),
    };
    let mut stream = super::execute::Stream {
        session: "sess".into(),
        seq: 0,
        snapshot: crate::harness::snapshot::Snapshot::new(&state, 1, "turn", Vec::new()),
        usage: None,
        codex_start: None,
        acp_segment: 0,
        acp_tools: HashMap::new(),
        pi_commands: HashMap::new(),
        claude_message: String::new(),
        claude_message_seq: 0,
        claude_text_indices: Vec::new(),
        claude_assistant_text: 0,
        claude_tools: HashMap::new(),
        rule_blocked: HashMap::new(),
        steering: super::steer::Steering::default(),
        background: super::background::Background::default(),
        early: Vec::new(),
        tool_calls: 0,
        compacted: false,
    };

    // Message 1: thinking at index 0, text at index 1, tool_use at index 2 (per-block assistant events).
    super::claude::stream_event(
        &mut stream,
        &json!({"type":"message_start","message":{"id":"msg_1"}}),
    )
    .map_err(|e| e.message)?;
    super::claude::assistant(
        &mut stream,
        &json!({"message":{"id":"msg_1","content":[{"type":"thinking","thinking":"plan"}]}}),
    )
    .map_err(|e| e.message)?;
    super::claude::stream_event(
        &mut stream,
        &json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
    )
    .map_err(|e| e.message)?;
    super::claude::stream_event(
        &mut stream,
        &json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Checking "}}),
    )
    .map_err(|e| e.message)?;
    super::claude::stream_event(
        &mut stream,
        &json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"workspace."}}),
    )
    .map_err(|e| e.message)?;
    super::claude::assistant(
        &mut stream,
        &json!({"message":{"id":"msg_1","content":[{"type":"text","text":"Checking workspace."}]}}),
    )
    .map_err(|e| e.message)?;
    super::claude::assistant(
        &mut stream,
        &json!({"message":{"id":"msg_1","content":[{"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":"a.txt"}}]}}),
    )
    .map_err(|e| e.message)?;

    // Message 2: main answer after tool, with thinking at index 0 and text at index 1.
    super::claude::stream_event(
        &mut stream,
        &json!({"type":"message_start","message":{"id":"msg_2"}}),
    )
    .map_err(|e| e.message)?;
    super::claude::assistant(
        &mut stream,
        &json!({"message":{"id":"msg_2","content":[{"type":"thinking","thinking":"draft"}]}}),
    )
    .map_err(|e| e.message)?;
    super::claude::stream_event(
        &mut stream,
        &json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Main essay explaining TCP vs UDP."}}),
    )
    .map_err(|e| e.message)?;
    super::claude::assistant(
        &mut stream,
        &json!({"message":{"id":"msg_2","content":[{"type":"text","text":"Main essay explaining TCP vs UDP."}]}}),
    )
    .map_err(|e| e.message)?;

    // Message 3: Stop hook fires -> short verification addendum in a new Claude message.
    super::claude::stream_event(
        &mut stream,
        &json!({"type":"message_start","message":{"id":"msg_3"}}),
    )
    .map_err(|e| e.message)?;
    super::claude::assistant(
        &mut stream,
        &json!({"message":{"id":"msg_3","content":[{"type":"thinking","thinking":"verify"}]}}),
    )
    .map_err(|e| e.message)?;
    super::claude::stream_event(
        &mut stream,
        &json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Verified accurate."}}),
    )
    .map_err(|e| e.message)?;
    super::claude::assistant(
        &mut stream,
        &json!({"message":{"id":"msg_3","content":[{"type":"text","text":"Verified accurate."}]}}),
    )
    .map_err(|e| e.message)?;

    let reply = stream.snapshot.finish().map_err(|e| e.message)?;
    assert_eq!(
        reply,
        "Main essay explaining TCP vs UDP.\n\nVerified accurate."
    );

    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let segments = data::all(
        &db.connection,
        "SELECT ordinal,kind,text,final FROM provider_stream_segments WHERE call=1 ORDER BY ordinal",
        [],
    )
    .map_err(|e| e.message)?;
    assert_eq!(
        json!(segments),
        json!([
            {"ordinal":0,"kind":"text","text":"Checking workspace.","final":0},
            {"ordinal":1,"kind":"tool","text":"Read","final":0},
            {"ordinal":2,"kind":"text","text":"Main essay explaining TCP vs UDP.\n\nVerified accurate.","final":1}
        ])
    );
    Ok(())
}

#[tokio::test]
async fn swarm_worker_approval_fails_closed_without_blocking() -> crate::db::Result<()> {
    use std::sync::Arc;

    let scratch = process::ProbeHome::new()?;
    let workspace = scratch.0.join("work");
    std::fs::create_dir(&workspace)?;
    let config: crate::config::Config =
        serde_json::from_value(json!({"database":scratch.0.join("state.sqlite")}))?;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::turns::initialize_canonical(&database.connection).map_err(|e| e.message)?;
    crate::swarm::initialize(&database.connection)?;
    database.connection.execute_batch(&format!(
        "INSERT INTO agents(id,name,model,instructions) VALUES('kira','Kira','','');
         INSERT INTO threads(id,agent,name) VALUES('worker-thread','kira','Swarm worker');
         INSERT INTO turns(id,agent,thread,text,status,created) VALUES('worker-turn','kira','worker-thread','','running','');
         INSERT INTO swarm_runs(id,parent_turn,agent,title,goal,workspace_root,state,created_at,updated_at)
             VALUES('swarm-1','parent-turn','kira','Audit','','{}','running',1,1);
         INSERT INTO swarm_workers(id,swarm_id,name,brief,provider_instance,model,worker_turn,worker_thread,read_only,state,created_at,updated_at)
             VALUES('w-1','swarm-1','qa-lead','Audit','claude','claude-haiku-4-5','worker-turn','worker-thread',1,'working',1,1);",
        workspace.display()
    ))?;
    let state = AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        database: Arc::new(crate::db::Shared::new(database)),
        origin: "http://127.0.0.1".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: turns::Runtime::default(),
        trial_pending: Arc::default(),
    };

    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        super::approval::approve_sandbox_command(
            &state,
            "worker-turn",
            "ls -la",
            "Run workspace shell command?",
            &json!({"command": "ls -la"}),
        ),
    )
    .await
    .map_err(|_| "approve_sandbox_command blocked on hidden swarm worker turn")?
    .map_err(|e| e.message)?;
    assert!(
        matches!(outcome, super::approval::ApprovalOutcome::BlockedByRule(_)),
        "expected BlockedByRule for hidden swarm worker, got {outcome:?}"
    );

    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let pending: i64 = db.connection.query_row(
        "SELECT COUNT(*) FROM harness_approvals WHERE turn='worker-turn'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(pending, 0);
    Ok(())
}

/// The shapes Codex 0.177 and Claude Code 2.1 send when they summarize a
/// session of their own accord.
#[test]
fn a_session_its_engine_summarized_gets_the_lasting_context_again() -> crate::db::Result<()> {
    assert!(super::codex::compacted(
        "item/completed",
        &json!({"threadId":"sess","turnId":"t","item":{"type":"contextCompaction","id":"i"}})
    ));
    assert!(super::codex::compacted(
        "thread/compacted",
        &json!({"threadId":"sess","turnId":"t"})
    ));
    assert!(!super::codex::compacted(
        "item/started",
        &json!({"threadId":"sess","item":{"type":"contextCompaction","id":"i"}})
    ));
    assert!(!super::codex::compacted(
        "item/completed",
        &json!({"threadId":"sess","item":{"type":"agentMessage","id":"i","text":"Done"}})
    ));
    assert!(super::claude::compacted(
        &json!({"type":"system","subtype":"compact_boundary",
        "compact_metadata":{"trigger":"auto","pre_tokens":167000}})
    ));
    assert!(!super::claude::compacted(
        &json!({"type":"system","subtype":"init"})
    ));

    let scratch = process::ProbeHome::new()?;
    let database = crate::db::open(&scratch.0.join("state.sqlite"), false, 0)?;
    let db = &database.connection;
    crate::turns::initialize_canonical(db).map_err(|e| e.message)?;
    crate::harness::initialize(db).map_err(|e| e.message)?;
    db.execute_batch(
        "INSERT INTO agents(id,name,model,instructions) VALUES('agent','Test','','');
         INSERT INTO harness_sessions VALUES('agent','direct','codex','/workspace','sess'),
             ('agent','thread','codex','/workspace','other');
         INSERT INTO harness_session_context VALUES('sess','context:0123'),('sess','turn:a'),
             ('sess','summary:20'),('other','context:0123');",
    )?;
    super::sessions::forget_lasting(db, "sess").map_err(|e| e.message)?;
    let mut statement =
        db.prepare("SELECT session||' '||key FROM harness_session_context ORDER BY 1")?;
    let held = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(
        held,
        ["other context:0123", "sess summary:20", "sess turn:a"]
    );
    Ok(())
}
