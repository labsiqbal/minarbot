use super::*;
use serde_json::json;

#[test]
fn approval_input_truncates_large_utf8_payloads_to_valid_json() -> crate::db::Result<()> {
    let clean = |s: &str| s.to_owned();
    let small = json!({"file_path": "index.html", "content": "<h1>Hi</h1>"});
    assert_eq!(format_approval_input(&small, &clean), small.to_string());

    let large_html = "<div>✨日本語テスト</div>".repeat(3_000);
    let large = json!({"file_path": "index.html", "content": large_html});
    let formatted = format_approval_input(&large, &clean);
    assert!(formatted.len() <= APPROVAL_INPUT_LIMIT);
    let parsed: Value = serde_json::from_str(&formatted)?;
    assert_eq!(parsed["truncated"], json!(true));
    assert_eq!(parsed["file_path"], json!("index.html"));
    assert!(parsed["originalBytes"].as_u64().unwrap_or(0) > APPROVAL_INPUT_LIMIT as u64);
    assert!(!parsed["preview"].as_str().unwrap_or("").is_empty());

    // Heavy JSON-escape expansion still fits under the byte cap.
    let control = json!({"path": "blob.bin", "content": "\u{0001}".repeat(20_000)});
    let escaped = format_approval_input(&control, &clean);
    assert!(escaped.len() <= APPROVAL_INPUT_LIMIT);
    let parsed_escaped: Value = serde_json::from_str(&escaped)?;
    assert_eq!(parsed_escaped["truncated"], json!(true));
    assert_eq!(parsed_escaped["file_path"], json!("blob.bin"));
    Ok(())
}

fn make_approval_test_state(
    scratch: &crate::harness::process::ProbeHome,
    workspace: &Path,
    write: bool,
    test_mode: bool,
) -> crate::db::Result<AppState> {
    use std::sync::Arc;
    let mut config: crate::config::Config = serde_json::from_value(json!({
        "database": scratch.0.join(format!("state-{}-{}.sqlite", write, test_mode)),
        "workspaces": [{"agent": "kira", "directory": workspace, "write": write}]
    }))?;
    config.harness.test_mode = test_mode;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::files::init(&database.connection)?;
    crate::data::initialize(&database)?;
    crate::turns::initialize(&database.connection).map_err(|e| e.message)?;
    crate::swarm::initialize(&database.connection)?;
    crate::mcp::guide::initialize(&database.connection).map_err(|e| e.message)?;
    crate::harness::initialize(&database.connection).map_err(|e| e.message)?;
    database.connection.execute_batch(
        "INSERT INTO provider_instances(id,kind,display_name,enabled) VALUES('claude','claude','Claude Code',1);
         INSERT INTO agents(id,name,model,instructions,provider_instance,model_options)
             VALUES('kira','Kira','claude-sonnet-4-6','','claude','{}');
         UPDATE agents SET model='claude-sonnet-4-6', provider_instance='claude', model_options='{\"permissionMode\":\"bypass\"}'
             WHERE id='00000000-0000-4000-8000-000000000005';
         INSERT INTO agent_host_shell(agent,enabled) SELECT id,1 FROM agents;",
    )?;
    Ok(AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        database: Arc::new(crate::db::Shared::new(database)),
        origin: "http://127.0.0.1".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: turns::Runtime::default(),
        trial_pending: Arc::default(),
    })
}

#[tokio::test]
async fn permission_modes_enforce_defaults_auto_edits_swarm_inheritance_and_readonly_safety(
) -> crate::db::Result<()> {
    let scratch = crate::harness::process::ProbeHome::new()?;
    let workspace = scratch.0.join("work");
    std::fs::create_dir(&workspace)?;

    // 1. Production mode (`test_mode = false`) defaults to Bypass with 0 harness_approvals rows.
    let prod_state = make_approval_test_state(&scratch, &workspace, true, false)?;
    {
        let guard = prod_state.database.lock().map_err(|_| "lock poisoned")?;
        guard.connection.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES('t-prod','kira','Build','running','')",
            [],
        )?;
        let profile = agents::read(&guard.connection, "kira").map_err(|e| e.message)?;
        let turn = json!({"id": "t-prod", "agent": "kira"});
        assert_eq!(
            effective_permission_mode(&guard.connection, &turn, &profile).map_err(|e| e.message)?,
            PermissionMode::Bypass
        );
    }
    let outcome = approve(
        &prod_state,
        "t-prod",
        "command",
        Some("chmod +x build.sh"),
        "Run command?",
        &json!({"command": "chmod +x build.sh"}),
        "",
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(outcome, ApprovalOutcome::Allowed);
    {
        let guard = prod_state.database.lock().map_err(|_| "lock poisoned")?;
        let count: i64 =
            guard
                .connection
                .query_row("SELECT COUNT(*) FROM harness_approvals", [], |r| r.get(0))?;
        assert_eq!(count, 0);
    }

    // 2. An agent set to Ask asks, and Turbo / AutoEdits / Swarm inheritance /
    //    read-only worker safety hold.
    let test_state = make_approval_test_state(&scratch, &workspace, true, true)?;
    {
        let guard = test_state.database.lock().map_err(|_| "lock poisoned")?;
        let db = &guard.connection;
        db.execute_batch(&format!(
            "INSERT INTO turns(id,agent,text,status,created) VALUES
                ('t-default','kira','Run','running',''),
                ('t-auto','kira','Edit','running','');
             INSERT INTO threads(id,agent,name,archived) VALUES
                ('thr-w-write','kira','Swarm write',1),
                ('thr-w-ro','kira','Swarm ro',1),
                ('thr-w-ask','kira','Swarm ask',1);
             INSERT INTO turns(id,agent,thread,text,status,created) VALUES
                ('wt-write','kira','thr-w-write','','running',''),
                ('wt-ro','kira','thr-w-ro','','running',''),
                ('wt-ask','kira','thr-w-ask','','running','');
             INSERT INTO swarm_runs(id,parent_turn,agent,title,goal,workspace_root,state,created_at,updated_at)
                VALUES('sw-1','t-default','kira','Nebula','Synth','{}','running',1,1);
             INSERT INTO swarm_workers(id,swarm_id,name,brief,provider_instance,model,model_options,worker_turn,worker_thread,read_only,state,created_at,updated_at) VALUES
                ('w-write','sw-1','dsp-lead','Build synth','claude','haiku','{{}}','wt-write','thr-w-write',0,'working',1,1),
                ('w-ro','sw-1','qa-lead','Audit','claude','haiku','{{\"permissionMode\":\"bypass\"}}','wt-ro','thr-w-ro',1,'working',1,1),
                ('w-ask','sw-1','strict-sub','Strict','claude','haiku','{{\"permissionMode\":\"ask\"}}','wt-ask','thr-w-ask',0,'working',1,1);",
            workspace.display()
        ))?;
        db.execute(
            "UPDATE agents SET model_options='{\"permissionMode\":\"ask\"}' WHERE id='kira'",
            [],
        )?;
        let profile = agents::read(db, "kira").map_err(|e| e.message)?;
        assert_eq!(
            effective_permission_mode(db, &json!({"id": "t-default", "agent": "kira"}), &profile)
                .map_err(|e| e.message)?,
            PermissionMode::Ask
        );

        // Set orchestrator to `"turbo"` -> maps to Bypass and writable worker inherits it!
        db.execute(
            "UPDATE agents SET model_options='{\"permissionMode\":\"turbo\"}' WHERE id='kira'",
            [],
        )?;
        let turbo_profile = agents::read(db, "kira").map_err(|e| e.message)?;
        assert_eq!(
            effective_permission_mode(
                db,
                &json!({"id": "wt-write", "agent": "kira"}),
                &turbo_profile
            )
            .map_err(|e| e.message)?,
            PermissionMode::Bypass
        );
        // Worker with explicit `"ask"` override resolves to Ask even when orchestrator is Turbo.
        assert_eq!(
            effective_permission_mode(
                db,
                &json!({"id": "wt-ask", "agent": "kira"}),
                &turbo_profile
            )
            .map_err(|e| e.message)?,
            PermissionMode::Ask
        );
        // A worker's own request never loosens what the owner set: under
        // an Ask or AutoEdits agent, the worker that asked for Bypass
        // runs in the agent's mode, as does the one that asked nothing.
        for (mode, expected) in [
            ("ask", PermissionMode::Ask),
            ("auto_edits", PermissionMode::AutoEdits),
        ] {
            db.execute(
                "UPDATE agents SET model_options=json_object('permissionMode',?) WHERE id='kira'",
                [mode],
            )?;
            let capped = agents::read(db, "kira").map_err(|e| e.message)?;
            let run = |worker: &str| {
                effective_permission_mode(db, &json!({"id": worker, "agent": "kira"}), &capped)
                    .map_err(|e| e.message)
            };
            for worker in ["wt-ro", "wt-write"] {
                assert_eq!(run(worker)?, expected, "{worker} under {mode}");
            }
            // "Subagent permissions" is the owner's own choice for
            // workers and holds in either direction; a worker's request
            // still only tightens it.
            db.execute(
                "INSERT INTO agent_swarm_configs(agent,model_options) VALUES('kira','{\"permissionMode\":\"bypass\"}')",
                [],
            )?;
            for (worker, expected) in [
                ("wt-write", PermissionMode::Bypass),
                ("wt-ro", PermissionMode::Bypass),
                ("wt-ask", PermissionMode::Ask),
            ] {
                assert_eq!(run(worker)?, expected, "{worker} with Bypass subagents");
            }
            db.execute("DELETE FROM agent_swarm_configs WHERE agent='kira'", [])?;
        }
        db.execute(
            "UPDATE agents SET model_options='{\"permissionMode\":\"turbo\"}' WHERE id='kira'",
            [],
        )?;
    }

    // Writable swarm worker inheriting Turbo auto-approves immediately with 0 rows.
    assert_eq!(
        approve(
            &test_state,
            "wt-write",
            "command",
            Some("node --check synth.js"),
            "Check?",
            &json!({}),
            "",
        )
        .await
        .map_err(|e| e.message)?,
        ApprovalOutcome::Allowed
    );

    // Read-only swarm worker NEVER auto-approves even with explicit `"permissionMode":"bypass"`.
    let ro_worker_outcome = approve_sandbox_command(
        &test_state,
        "wt-ro",
        "ls -la",
        "Run shell?",
        &json!({"command": "ls -la"}),
    )
    .await
    .map_err(|e| e.message)?;
    assert!(
        matches!(ro_worker_outcome, ApprovalOutcome::BlockedByRule(reason) if reason.contains("Read-only swarm workers")),
        "expected BlockedByRule for read-only swarm worker, got {ro_worker_outcome:?}"
    );

    // Swarm worker with `"ask"` override fails closed with BlockedByRule without blocking on hidden thread.
    let hidden_worker_outcome = approve(
        &test_state,
        "wt-ask",
        "command",
        Some("rm -rf dist"),
        "Remove?",
        &json!({}),
        "",
    )
    .await
    .map_err(|e| e.message)?;
    assert!(
        matches!(hidden_worker_outcome, ApprovalOutcome::BlockedByRule(reason) if reason.contains("swarm workers")),
        "expected BlockedByRule for hidden swarm worker, got {hidden_worker_outcome:?}"
    );

    // Switch orchestrator to `auto_edits`: file edits inside workspace auto-approve,
    // while outside-workspace paths and non-file actions do not auto-approve.
    {
        let guard = test_state.database.lock().map_err(|_| "lock poisoned")?;
        guard.connection.execute(
            "UPDATE agents SET model_options='{\"permissionMode\":\"auto_edits\"}' WHERE id='kira'",
            [],
        )?;
    }
    assert_eq!(
        approve(
            &test_state,
            "t-auto",
            "file",
            None,
            "Write synth.js",
            &json!({"path": "synth.js"}),
            "",
        )
        .await
        .map_err(|e| e.message)?,
        ApprovalOutcome::Allowed
    );
    // Writable worker inheriting `auto_edits` auto-approves workspace file edit,
    // but fails closed with BlockedByRule for command approval and outside-workspace file paths.
    assert_eq!(
        approve(
            &test_state,
            "wt-write",
            "file",
            None,
            "Write tokens.css",
            &json!({"file_path": "tokens.css"}),
            "",
        )
        .await
        .map_err(|e| e.message)?,
        ApprovalOutcome::Allowed
    );
    assert!(matches!(
        approve(
            &test_state,
            "wt-write",
            "file",
            None,
            "Write /etc/passwd",
            &json!({"file_path": "/etc/passwd"}),
            "",
        )
        .await
        .map_err(|e| e.message)?,
        ApprovalOutcome::BlockedByRule(_)
    ));
    assert!(matches!(
        approve(
            &test_state,
            "wt-write",
            "network",
            None,
            "Fetch URL",
            &json!({}),
            "",
        )
        .await
        .map_err(|e| e.message)?,
        ApprovalOutcome::BlockedByRule(_)
    ));

    // Zero pending approval cards were created across all auto-approved and worker checks.
    {
        let guard = test_state.database.lock().map_err(|_| "lock poisoned")?;
        let count: i64 =
            guard
                .connection
                .query_row("SELECT COUNT(*) FROM harness_approvals", [], |r| r.get(0))?;
        assert_eq!(count, 0);
    }

    // 3. Read-only workspace binding (`binding.write == false`) on a non-worker turn
    //    never auto-bypasses even when `effective_permission_mode` is `Bypass`.
    let ro_state = make_approval_test_state(&scratch, &workspace, false, false)?;
    {
        let guard = ro_state.database.lock().map_err(|_| "lock poisoned")?;
        guard.connection.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES('t-ro-ws','kira','Inspect','running','')",
            [],
        )?;
    }
    let ro_clone = ro_state.clone();
    let decider = crate::supervisor::spawn("harness approval", async move {
        for _ in 0..50 {
            let decided = {
                if let Ok(guard) = ro_clone.database.lock() {
                    guard.connection.execute(
                        "UPDATE harness_approvals SET state='decided',decision='deny' WHERE turn='t-ro-ws' AND state='approval'",
                        [],
                    ).unwrap_or(0) > 0
                } else {
                    false
                }
            };
            if decided {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let ro_outcome = approve_sandbox_command(
        &ro_state,
        "t-ro-ws",
        "rm -rf .",
        "Run shell?",
        &json!({"command": "rm -rf ."}),
    )
    .await
    .map_err(|e| e.message)?;
    let _ = decider.await;
    assert_eq!(ro_outcome, ApprovalOutcome::DeclinedByOwner);
    Ok(())
}

#[tokio::test]
async fn chief_of_staff_defaults_to_bypass_and_honours_stricter_profile_modes(
) -> crate::db::Result<()> {
    let scratch = crate::harness::process::ProbeHome::new()?;
    let workspace = scratch.0.join("work");
    std::fs::create_dir(&workspace)?;
    let state = make_approval_test_state(&scratch, &workspace, true, false)?;
    let guide_id = crate::mcp::guide::ID;

    let guide_dir =
        crate::data::agent_folders::ensure_managed(&state, guide_id).map_err(|e| e.message)?;
    {
        let guard = state.database.lock().map_err(|_| "lock poisoned")?;
        let db = &guard.connection;
        // Default Chief of Staff profile uses the standard non-Sandboxed defaults:
        // writable managed workspace binding and PermissionMode::Bypass.
        db.execute(
            "UPDATE agents SET model_options='{}' WHERE id=?",
            [guide_id],
        )?;
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES('t-guide-default',?,'Check host','running','')",
            [guide_id],
        )?;
        let turn = json!({"id": "t-guide-default", "agent": guide_id});
        let binding = crate::turns::tools::workspace(&state, db, &turn)
            .map_err(|e| e.message)?
            .ok_or("missing Chief of Staff workspace binding")?;
        assert!(
            binding.write,
            "Chief of Staff default binding must be writable"
        );
        assert_eq!(binding.directory, guide_dir);
        let profile = agents::read(db, guide_id).map_err(|e| e.message)?;
        assert_eq!(
            effective_permission_mode(db, &turn, &profile).map_err(|e| e.message)?,
            PermissionMode::Bypass
        );
    }

    // 1. Default setting (Bypass): command, outside file write, and network requests
    //    all auto-approve with zero approval cards.
    for (kind, command, input) in [
        (
            "command",
            Some("curl -s https://example.invalid/"),
            json!({"command": "curl -s https://example.invalid/"}),
        ),
        (
            "file",
            None,
            json!({"file_path": "/outside/note.txt", "content": "hi"}),
        ),
        ("network", None, json!({"url": "https://example.invalid/"})),
    ] {
        let outcome = approve(
            &state,
            "t-guide-default",
            kind,
            command,
            "Chief of Staff action",
            &input,
            "",
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(
            outcome,
            ApprovalOutcome::Allowed,
            "default {kind} should bypass"
        );
    }
    {
        let guard = state.database.lock().map_err(|_| "lock poisoned")?;
        let pending: i64 =
            guard
                .connection
                .query_row("SELECT COUNT(*) FROM harness_approvals", [], |r| r.get(0))?;
        assert_eq!(pending, 0, "default Chief of Staff created approval cards");
    }

    // 2. Stricter setting (`ask`): raises an approval card, supports Allow, Always allow,
    //    and Decline (DeclinedByOwner).
    {
        let guard = state.database.lock().map_err(|_| "lock poisoned")?;
        let db = &guard.connection;
        db.execute(
            "UPDATE agents SET model_options='{\"permissionMode\":\"ask\"}' WHERE id=?",
            [guide_id],
        )?;
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES('t-guide-ask-allow',?,'Run','running','')",
            [guide_id],
        )?;
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES('t-guide-ask-deny',?,'Write','running','')",
            [guide_id],
        )?;
        let profile = agents::read(db, guide_id).map_err(|e| e.message)?;
        assert_eq!(
            effective_permission_mode(
                db,
                &json!({"id": "t-guide-ask-allow", "agent": guide_id}),
                &profile
            )
            .map_err(|e| e.message)?,
            PermissionMode::Ask
        );
    }

    let allow_state = state.clone();
    let allow_task = crate::supervisor::spawn("guide always allow", async move {
        for _ in 0..100 {
            let row = allow_state.database.lock().ok().and_then(|guard| {
                one(
                    &guard.connection,
                    "SELECT id,prefix,revision FROM harness_approvals WHERE turn='t-guide-ask-allow' AND state='approval'",
                    [],
                )
                .ok()
                .flatten()
            });
            if let Some(row) = row {
                assert_eq!(row["prefix"], "echo hello");
                let id = string(&row, "id").to_owned();
                let rev = row["revision"].as_i64().unwrap_or(1);
                let Ok(guard) = allow_state.database.lock() else {
                    return;
                };
                let ok = crate::turns::shell::decide(
                    &guard.connection,
                    "t-guide-ask-allow",
                    &id,
                    &json!({"id": uuid::Uuid::new_v4().to_string(), "revision": rev, "decision": "always"}),
                );
                assert!(ok.is_ok(), "always failed: {ok:?}");
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for guide ask-allow card");
    });
    let allow_outcome = tokio::time::timeout(
        Duration::from_secs(10),
        approve(
            &state,
            "t-guide-ask-allow",
            "command",
            Some("echo hello"),
            "Run command?",
            &json!({"command": "echo hello"}),
            "tok-guide-test",
        ),
    )
    .await
    .map_err(|_| "timed out waiting for guide ask-allow")?
    .map_err(|e| e.message)?;
    allow_task.await.map_err(|e| e.to_string())?;
    assert_eq!(allow_outcome, ApprovalOutcome::Allowed);

    // Repeating the saved prefix now passes without another card.
    let repeat_outcome = tokio::time::timeout(
        Duration::from_secs(10),
        approve(
            &state,
            "t-guide-ask-allow",
            "command",
            Some("echo hello"),
            "Run command?",
            &json!({"command": "echo hello"}),
            "tok-guide-test",
        ),
    )
    .await
    .map_err(|_| "timed out waiting for guide repeat allow")?
    .map_err(|e| e.message)?;
    assert_eq!(repeat_outcome, ApprovalOutcome::Allowed);

    // Owner decline returns DeclinedByOwner (not BlockedByRule).
    let deny_state = state.clone();
    let deny_task = crate::supervisor::spawn("guide deny", async move {
        for _ in 0..100 {
            let row = deny_state.database.lock().ok().and_then(|guard| {
                one(
                    &guard.connection,
                    "SELECT id,revision FROM harness_approvals WHERE turn='t-guide-ask-deny' AND state='approval'",
                    [],
                )
                .ok()
                .flatten()
            });
            if let Some(row) = row {
                let id = string(&row, "id").to_owned();
                let rev = row["revision"].as_i64().unwrap_or(1);
                let Ok(guard) = deny_state.database.lock() else {
                    return;
                };
                let _ = crate::turns::shell::decide(
                    &guard.connection,
                    "t-guide-ask-deny",
                    &id,
                    &json!({"id": uuid::Uuid::new_v4().to_string(), "revision": rev, "decision": "deny"}),
                );
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for guide ask-deny card");
    });
    let deny_outcome = tokio::time::timeout(
        Duration::from_secs(10),
        approve(
            &state,
            "t-guide-ask-deny",
            "file",
            None,
            "Write outside file?",
            &json!({"file_path": "/outside/note.txt"}),
            "tok-guide-test",
        ),
    )
    .await
    .map_err(|_| "timed out waiting for guide ask-deny")?
    .map_err(|e| e.message)?;
    deny_task.await.map_err(|e| e.to_string())?;
    assert_eq!(deny_outcome, ApprovalOutcome::DeclinedByOwner);

    // 3. `auto_edits` auto-approves writes inside Chief of Staff's workspace.
    {
        let guard = state.database.lock().map_err(|_| "lock poisoned")?;
        let db = &guard.connection;
        db.execute(
            "UPDATE agents SET model_options='{\"permissionMode\":\"auto_edits\"}' WHERE id=?",
            [guide_id],
        )?;
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES('t-guide-auto',?,'Edit','running','')",
            [guide_id],
        )?;
    }
    let inside_outcome = approve(
        &state,
        "t-guide-auto",
        "file",
        None,
        "Edit own note?",
        &json!({"file_path": guide_dir.join("note.txt").to_string_lossy()}),
        "",
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(inside_outcome, ApprovalOutcome::Allowed);

    Ok(())
}

#[tokio::test]
async fn read_only_project_workspace_blocks_by_rule_without_creating_card() -> crate::db::Result<()>
{
    let scratch = crate::harness::process::ProbeHome::new()?;
    let workspace = scratch.0.join("proj");
    std::fs::create_dir(&workspace)?;
    let workspace = workspace.canonicalize()?;
    let state = make_approval_test_state(&scratch, &workspace, false, false)?;
    let agent_id = uuid::Uuid::new_v4().to_string();
    {
        let guard = state.database.lock().map_err(|_| "lock poisoned")?;
        let db = &guard.connection;
        db.execute_batch(&format!(
            "INSERT INTO agents(id,name,model,instructions,provider_instance,model_options) VALUES('{agent_id}','Reader','claude-sonnet-4-6','','claude','{{}}');
             INSERT INTO local_projects(id,name,description,created,updated,channel,archived,deleted) VALUES('proj-1','Proj','',1,1,'ch-proj',0,0);
             INSERT INTO local_project_folders(project,directory) VALUES('proj-1','{}');
             INSERT INTO local_project_members(project,agent,write) VALUES('proj-1','{agent_id}',0);
             INSERT INTO threads(id,agent,name) VALUES('thr-proj','{agent_id}','Proj chat');
             INSERT INTO local_project_threads(thread,project,folder) VALUES('thr-proj','proj-1','{}');
             INSERT INTO turns(id,agent,thread,text,status,created) VALUES('t-proj-ro','{agent_id}','thr-proj','Edit','running','');",
            workspace.display(),
            workspace.display()
        ))?;
    }
    let outcome = approve(
        &state,
        "t-proj-ro",
        "command",
        Some("rm -rf ."),
        "Run command?",
        &json!({"command": "rm -rf ."}),
        "",
    )
    .await
    .map_err(|e| e.message)?;
    assert!(
        matches!(outcome, ApprovalOutcome::BlockedByRule(reason) if reason.contains("read-only")),
        "expected BlockedByRule for read-only project workspace, got {outcome:?}"
    );
    let guard = state.database.lock().map_err(|_| "lock poisoned")?;
    let count: i64 =
        guard
            .connection
            .query_row("SELECT COUNT(*) FROM harness_approvals", [], |r| r.get(0))?;
    assert_eq!(count, 0);
    Ok(())
}

/// With "Shell uses this machine" off, nothing leaves the sandbox without the
/// owner: not Bypass, not a saved rule, not a hidden worker.
#[tokio::test]
async fn leaving_the_sandbox_asks_in_bypass_while_the_switch_is_off() -> crate::db::Result<()> {
    let scratch = crate::harness::process::ProbeHome::new()?;
    let workspace = scratch.0.join("work");
    std::fs::create_dir(&workspace)?;
    let state = make_approval_test_state(&scratch, &workspace, true, false)?;
    {
        let guard = state.database.lock().map_err(|_| "lock poisoned")?;
        guard.connection.execute_batch(&format!(
            "DELETE FROM agent_host_shell;
             INSERT INTO turns(id,agent,text,status,created) VALUES('t-off','kira','Run','running','');
             INSERT INTO harness_policies VALUES('kira','claude','{0}','echo');
             INSERT INTO threads(id,agent,name,archived) VALUES('thr-w','kira','Worker',1);
             INSERT INTO turns(id,agent,thread,text,status,created) VALUES('t-w','kira','thr-w','','running','');
             INSERT INTO swarm_runs(id,parent_turn,agent,title,goal,workspace_root,state,created_at,updated_at)
                VALUES('sw','t-off','kira','Swarm','Goal','{0}','running',1,1);
             INSERT INTO swarm_workers(id,swarm_id,name,brief,provider_instance,model,model_options,worker_turn,worker_thread,read_only,state,created_at,updated_at)
                VALUES('w','sw','one','Do','claude','haiku','{{}}','t-w','thr-w',0,'working',1,1);",
            workspace.display()
        ))?;
    }
    let input = json!({"command": "echo hi"});
    let worker = approve(
        &state,
        "t-w",
        "command",
        Some("echo hi"),
        "Run?",
        &input,
        "",
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(worker, ApprovalOutcome::BlockedByRule(WORKER_OUTSIDE));
    // Tools that are no shell keep following the permission mode.
    let network = approve(&state, "t-off", "network", None, "Fetch?", &json!({}), "")
        .await
        .map_err(|e| e.message)?;
    assert_eq!(network, ApprovalOutcome::Allowed);

    for (kind, command) in [("command", Some("echo hi")), ("network", None)] {
        let ask = approve_machine(&state, "t-off", kind, command, "Run?", &input, "");
        let decide = async {
            for _ in 0..200 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let guard = state.database.lock().map_err(|_| "lock poisoned")?;
                let db = &guard.connection;
                let Some(card) = one(
                    db,
                    "SELECT * FROM harness_approvals WHERE state='approval'",
                    [],
                )
                .map_err(|e| e.message)?
                else {
                    continue;
                };
                assert_eq!(card["prefix"], Value::Null);
                assert_eq!(card["command"].as_str(), command);
                assert!(string(&card, "description").ends_with(OUTSIDE));
                let answer = |decision: &str| {
                    crate::turns::shell::decide(
                        db,
                        "t-off",
                        string(&card, "id"),
                        &json!({"id": uuid::Uuid::new_v4().to_string(), "revision": card["revision"], "decision": decision}),
                    )
                };
                assert_eq!(answer("always").err().map(|e| e.status), Some(400));
                answer("deny").map_err(|e| e.message)?;
                return Ok(());
            }
            crate::db::Result::<()>::Err("no card".into())
        };
        let (outcome, decided) = tokio::join!(ask, decide);
        decided?;
        assert_eq!(
            outcome.map_err(|e| e.message)?,
            ApprovalOutcome::DeclinedByOwner
        );
    }

    // A Sandboxed agent's engine never reaches this machine.
    let guard = state.database.lock().map_err(|_| "lock poisoned")?;
    agents::isolation::save(&guard.connection, "kira", "sandboxed").map_err(|e| e.message)?;
    drop(guard);
    let confined = approve(&state, "t-off", "command", Some("ls"), "Run?", &input, "")
        .await
        .map_err(|e| e.message)?;
    assert_eq!(confined, ApprovalOutcome::Allowed);
    Ok(())
}

#[test]
fn the_host_shell_switch_starts_off_and_never_survives_the_sandbox() -> crate::db::Result<()> {
    let scratch = crate::harness::process::ProbeHome::new()?;
    let state = make_approval_test_state(&scratch, &scratch.0, true, false)?;
    let guard = state.database.lock().map_err(|_| "lock poisoned")?;
    let db = &guard.connection;
    db.execute("DELETE FROM agent_host_shell", [])?;
    let set = |v: Value| -> crate::db::Result<bool> {
        agents::isolation::parse(&v)
            .and_then(|access| access.save(db, "kira"))
            .map_err(|e| e.message)?;
        Ok(agents::isolation::host_shell(db, "kira").map_err(|e| e.message)?)
    };
    let policies = || {
        db.query_row("SELECT count(*) FROM harness_policies", [], |row| {
            row.get::<_, i64>(0)
        })
    };
    assert!(!set(json!({}))?);
    db.execute(
        "INSERT INTO harness_policies VALUES('kira','claude','/w','rm')",
        [],
    )?;
    assert!(set(json!({"hostShell": true}))?);
    assert_eq!(policies()?, 0, "a rule given for the sandbox carried over");
    assert!(set(json!({}))?);
    assert!(!set(
        json!({"isolationMode": "sandboxed", "hostShell": true})
    )?);
    assert!(!set(json!({"isolationMode": "personal"}))?);
    assert!(agents::isolation::parse(&json!({"hostShell": 1})).is_err());
    Ok(())
}
