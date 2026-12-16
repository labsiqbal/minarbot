use super::*;

fn full_db() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE turns(id TEXT, agent TEXT, channel TEXT, thread TEXT, tool_budget_used INTEGER);
         CREATE TABLE files(id TEXT, scope TEXT, name TEXT, digest TEXT, bytes BLOB, created TEXT);
         CREATE TABLE flow_tool_calls(turn TEXT, call_id TEXT, call TEXT, result TEXT, after_output INTEGER DEFAULT 0);
         CREATE TABLE harness_steps(turn TEXT, id TEXT, name TEXT, state TEXT, kind TEXT);
         CREATE TABLE generated_files(turn TEXT);
         CREATE TABLE computer_actions(turn TEXT, call_id TEXT, image BLOB);
         CREATE TABLE turn_verification(turn TEXT PRIMARY KEY, review TEXT, kind TEXT, stamp TEXT, nudged INTEGER);
         CREATE TABLE verification_artifacts(turn TEXT, source TEXT, file TEXT, kind TEXT, stamp TEXT, PRIMARY KEY(turn,source));
         CREATE TABLE turn_step_diagnostics(turn TEXT, id TEXT, started TEXT, finished TEXT, arguments TEXT, result TEXT, failed INTEGER DEFAULT 0);",
    )?;
    Ok(db)
}

#[test]
fn check_runners() {
    for command in [
        "npm test",
        "npm run build",
        "pnpm test:unit",
        "node --test app.test.mjs",
        "node cart.test.mjs",
        "node tests/cart.test.js",
        "python3 -m unittest",
        "cargo test",
        "/bin/sh -lc 'cargo test'",
    ] {
        assert!(
            super::check_command(command).is_ok_and(|value| value),
            "{command}"
        );
    }
    for command in [
        "echo done",
        "cat test.js",
        "touch result.txt",
        "echo pytest",
        "cat jest.js",
        "echo node --test",
        "echo cargo test",
    ] {
        assert!(
            super::check_command(command).is_ok_and(|value| !value),
            "{command}"
        );
    }
}

#[test]
fn mutating_commands_distinguish_writes_from_reads_and_checks() {
    for cmd in [
        "echo hello > out.txt",
        "printf 'hi' >> log.txt",
        "cat <<EOF > config.toml\nfoo = 1\nEOF",
        "sed -i 's/old/new/' src/main.rs",
        "perl -pi -e 's/a/b/' file.txt",
        "mkdir -p dist",
        "cp a.txt b.txt",
        "mv old.rs new.rs",
        "rm -f stale.tmp",
        "touch marker",
        "tee output.log",
        "git commit -m 'save'",
        "git -C repo checkout main",
        "npm install zod",
        "cargo add serde",
        "cargo fmt",
        "curl -s https://example.com -o page.html",
        "tar -xzf archive.tar.gz",
        "/bin/bash -lc 'echo ok > out.txt'",
    ] {
        assert!(
            super::mutating_command(cmd).is_ok_and(|value| value),
            "expected mutating: {cmd}"
        );
    }
    for cmd in [
        "echo hello",
        "godot --version",
        "cat Cargo.toml",
        "ls -la",
        "rg 'a->b' src/",
        "python3 -c 'print(2 > 1)'",
        "jq '.version > 1' package.json",
        "git status",
        "git log -n 5",
        "git diff",
        "git stash list",
        "cargo test 2>&1",
        "cargo test >/dev/null 2>&1",
        "cargo fmt --check",
        "npm test",
        "npm run build",
        "curl -sI https://example.com",
        "curl -s https://example.com -o /dev/null",
        "wget -qO- https://example.com",
        "echo hi | tee /dev/null",
        "[[ 3 > 2 ]] && echo ok",
        "/bin/sh -lc 'cargo check'",
    ] {
        assert!(
            super::mutating_command(cmd).is_ok_and(|value| !value),
            "expected non-mutating: {cmd}"
        );
    }
}

#[test]
fn evidence_stamps_invalidate_after_edits_and_distinguish_review_kinds() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE turns(id TEXT, agent TEXT, channel TEXT, thread TEXT, tool_budget_used INTEGER);
         INSERT INTO turns VALUES('turn','agent',NULL,NULL,0);
         CREATE TABLE files(id TEXT, scope TEXT, name TEXT, digest TEXT, bytes BLOB, created TEXT);
         CREATE TABLE flow_tool_calls(turn TEXT, call_id TEXT, call TEXT, result TEXT, after_output INTEGER DEFAULT 0);
         CREATE TABLE harness_steps(turn TEXT, name TEXT);
         CREATE TABLE generated_files(turn TEXT);
         CREATE TABLE computer_actions(turn TEXT, call_id TEXT, image BLOB);
         CREATE TABLE turn_verification(turn TEXT PRIMARY KEY, review TEXT, kind TEXT, stamp TEXT, nudged INTEGER);
         CREATE TABLE verification_artifacts(turn TEXT, source TEXT, file TEXT, kind TEXT, stamp TEXT, PRIMARY KEY(turn,source));",
    )?;
    let turn = json!({"id":"turn","text":"Create a result"});
    let profile = json!({});
    let review_kind = |kind: &str| -> Result<Value> {
        review(
            &db,
            &turn,
            &json!({"kind":kind,"review":"Compared with the request"}),
        )
    };
    let tool = |id: &str, name: &str, args: Value, result: Value| -> Result<()> {
        let call = json!({"function":{"name":name,"arguments":args.to_string()}});
        db.execute(
            "INSERT INTO flow_tool_calls(turn,call_id,call,result) VALUES('turn',?,?,?)",
            params![id, call.to_string(), result.to_string()],
        )?;
        Ok(())
    };
    command(
        &db,
        "turn",
        "native-check",
        "node result.test.mjs",
        Some(0),
        false,
    )?;
    let recorded = Some(json!({"recorded":true,"evidenceInWorkLog":true}));
    assert_eq!(receipt(&db, "turn", "native-check")?, recorded);
    assert!(!nudge(&db, "turn", &turn, &profile)?);
    tool(
        "readback",
        "run_shell",
        json!({"command":"cat result.txt"}),
        json!({"output":"Requested result","exitCode":0}),
    )?;
    assert_eq!(review_kind("code")?["verified"], true);
    assert!(!nudge(&db, "turn", &turn, &profile)?);
    db.execute("INSERT INTO harness_steps VALUES('turn','fileChange')", [])?;
    assert_eq!(review_kind("code")?["verified"], false);
    assert_eq!(receipt(&db, "turn", "native-check")?, None);
    assert!(nudge(&db, "turn", &turn, &profile)?);
    assert!(!nudge(&db, "turn", &turn, &profile)?);
    assert!(!exists(&db, "SELECT 1 FROM files", [])?);
    tool("capture", "computer_screenshot", json!({}), json!({}))?;
    db.execute(
        "INSERT INTO computer_actions VALUES('turn','capture',?)",
        [b"screenshot fixture".as_slice()],
    )?;
    assert_eq!(review_kind("ui")?["verified"], true);
    assert_eq!(review_kind("routine")?["verified"], false);
    db.execute("DELETE FROM turn_verification", [])?;
    db.execute("INSERT INTO harness_steps VALUES('turn','fileChange')", [])?;
    tool(
        "routine",
        "read_routine",
        json!({}),
        json!({"routine":{"id":"routine"}}),
    )?;
    assert!(!nudge(&db, "turn", &turn, &profile)?);
    assert_eq!(review_kind("routine")?["verified"], true);
    tool(
        "custom-check",
        "run_shell",
        json!({"command":"python3 custom_check.py","check":true}),
        json!({"output":"","exitCode":0}),
    )?;
    capture(&db, "turn")?;
    assert_eq!(receipt(&db, "turn", "custom-check")?, recorded);
    assert_eq!(review_kind("code")?["verified"], true);
    assert_eq!(
        db.query_row("SELECT count(*) FROM verification_artifacts", [], |r| r
            .get::<_, u32>(0))?,
        4
    );
    Ok(())
}

#[test]
fn nudge_skips_chief_of_staff_and_pending_approval_cards() -> Result<()> {
    let db = full_db()?;
    db.execute_batch(
        "CREATE TABLE guide_changes(id TEXT PRIMARY KEY, turn TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'pending');
         CREATE TABLE skill_proposals(id TEXT PRIMARY KEY, evidence_turns TEXT NOT NULL DEFAULT '[]', status TEXT NOT NULL DEFAULT 'pending');
         INSERT INTO turns VALUES('vulp-turn', '00000000-0000-4000-8000-000000000005', NULL, NULL, 0);
         INSERT INTO turns VALUES('proposal-turn', 'agent-1', NULL, NULL, 0);
         INSERT INTO turns VALUES('skill-turn', 'agent-1', NULL, NULL, 0);
         INSERT INTO turns VALUES('normal-turn', 'agent-1', NULL, NULL, 0);
         INSERT INTO guide_changes VALUES('change-1', 'proposal-turn', 'pending');
         INSERT INTO skill_proposals VALUES('skill-1', '[\"skill-turn\"]', 'pending');
         INSERT INTO harness_steps VALUES('vulp-turn', 's1', 'Edit', 'completed', 'edit');
         INSERT INTO harness_steps VALUES('proposal-turn', 's1', 'Edit', 'completed', 'edit');
         INSERT INTO harness_steps VALUES('skill-turn', 's1', 'Edit', 'completed', 'edit');
         INSERT INTO harness_steps VALUES('normal-turn', 's1', 'Edit', 'completed', 'edit');",
    )?;
    let prompt = "Create a Landing Page project with a frontend agent and a QA reviewer.";
    let profile = json!({});

    let vulp_turn = json!({"id": "vulp-turn", "agent": crate::mcp::guide::ID, "text": prompt});
    assert!(!nudge(&db, "vulp-turn", &vulp_turn, &profile)?);
    assert!(!exists(
        &db,
        "SELECT 1 FROM turn_verification WHERE turn='vulp-turn'",
        []
    )?);

    let proposal_turn = json!({"id": "proposal-turn", "agent": "agent-1", "text": prompt});
    assert!(!nudge(&db, "proposal-turn", &proposal_turn, &profile)?);

    let skill_turn = json!({"id": "skill-turn", "agent": "agent-1", "text": prompt});
    assert!(!nudge(&db, "skill-turn", &skill_turn, &profile)?);

    let normal_turn = json!({"id": "normal-turn", "agent": "agent-1", "text": prompt});
    assert!(nudge(&db, "normal-turn", &normal_turn, &profile)?);
    Ok(())
}

#[test]
fn nudge_ignores_wording_on_read_only_turns() -> Result<()> {
    let db = full_db()?;
    let profile = json!({});
    for (index, prompt) in [
        "udah paling update versi nya?",
        "Can you check if there is an update available?",
        "Does this make sense for our project?",
        "What would change if we bumped the dependency?",
        "Should we create, edit, build, fix, or save anything here?",
    ]
    .iter()
    .enumerate()
    {
        let turn_id = format!("read-only-{index}");
        db.execute(
            "INSERT INTO turns VALUES(?, 'agent-1', NULL, NULL, 0)",
            [&turn_id],
        )?;
        db.execute(
            "INSERT INTO harness_steps(turn,id,name,state,kind) VALUES(?,'s1','webSearch','completed','search')",
            [&turn_id],
        )?;
        db.execute(
            "INSERT INTO harness_steps(turn,id,name,state,kind) VALUES(?,'s2','web_fetch','completed','fetch')",
            [&turn_id],
        )?;
        db.execute(
            "INSERT INTO harness_steps(turn,id,name,state,kind) VALUES(?,'s3','commandExecution','completed','execute')",
            [&turn_id],
        )?;
        db.execute(
            "INSERT INTO turn_step_diagnostics(turn,id,arguments,failed) VALUES(?,'s3','{\"command\":\"godot --version\"}',0)",
            [&turn_id],
        )?;
        // Browsing a page without writing files is still read-only.
        let browse = json!({"function":{"name":"browser_navigate","arguments":"{\"url\":\"https://godotengine.org\"}"}});
        db.execute(
            "INSERT INTO flow_tool_calls(turn,call_id,call,result) VALUES(?,'b1',?,?)",
            params![&turn_id, browse.to_string(), json!({"ok":true}).to_string()],
        )?;
        let turn = json!({"id": turn_id, "agent": "agent-1", "text": prompt});
        assert!(
            !nudge(&db, &turn_id, &turn, &profile)?,
            "read-only turn should not nudge for prompt: {prompt}"
        );
    }
    Ok(())
}

#[test]
fn nudge_fires_once_for_each_engines_file_write_and_state_changing_command() -> Result<()> {
    let db = full_db()?;
    let profile = json!({});
    let plain_question = "Status?";

    // Engine file-write steps (neutral owner wording with no action verbs).
    let step_cases: &[(&str, &str, Option<&str>)] = &[
        ("codex-filechange", "fileChange", Some("edit")),
        ("codex-patch", "apply_patch", None),
        ("claude-write", "Write", Some("edit")),
        ("claude-edit", "Edit", Some("edit")),
        ("claude-multiedit", "MultiEdit", Some("edit")),
        ("claude-notebook", "NotebookEdit", Some("edit")),
        ("pi-write", "write", Some("edit")),
        ("pi-edit", "edit", Some("edit")),
        ("acp-kind-edit", "File src/main.rs", Some("edit")),
        ("acp-kind-delete", "Delete stale.txt", Some("delete")),
        ("acp-kind-move", "Rename old.rs", Some("move")),
        ("agy-write-file", "write_file", None),
        ("agy-replace", "replace_file_content", None),
        ("opencode-patch", "patch", None),
    ];
    for &(turn_id, step_name, kind) in step_cases {
        db.execute(
            "INSERT INTO turns VALUES(?, 'agent-1', NULL, NULL, 0)",
            [turn_id],
        )?;
        db.execute(
            "INSERT INTO harness_steps(turn,id,name,state,kind) VALUES(?,'s1',?,'completed',?)",
            params![turn_id, step_name, kind],
        )?;
        let turn = json!({"id": turn_id, "agent": "agent-1", "text": plain_question});
        assert!(
            nudge(&db, turn_id, &turn, &profile)?,
            "expected first nudge for {turn_id} ({step_name}, {kind:?})"
        );
        assert!(
            !nudge(&db, turn_id, &turn, &profile)?,
            "expected no second nudge for {turn_id}"
        );
    }

    // Failed/denied edits must not nudge.
    db.execute(
        "INSERT INTO turns VALUES('failed-edit', 'agent-1', NULL, NULL, 0)",
        [],
    )?;
    db.execute(
        "INSERT INTO harness_steps(turn,id,name,state,kind) VALUES('failed-edit','s1','Edit','declined','edit')",
        [],
    )?;
    let failed_turn = json!({"id": "failed-edit", "agent": "agent-1", "text": "Update file"});
    assert!(!nudge(&db, "failed-edit", &failed_turn, &profile)?);

    // Generated files.
    db.execute(
        "INSERT INTO turns VALUES('gen-turn', 'agent-1', NULL, NULL, 0)",
        [],
    )?;
    db.execute("INSERT INTO generated_files VALUES('gen-turn')", [])?;
    let gen_turn = json!({"id": "gen-turn", "agent": "agent-1", "text": plain_question});
    assert!(nudge(&db, "gen-turn", &gen_turn, &profile)?);
    assert!(!nudge(&db, "gen-turn", &gen_turn, &profile)?);

    // Minarbot MCP workspace file writes.
    db.execute(
        "INSERT INTO turns VALUES('mcp-write', 'agent-1', NULL, NULL, 0)",
        [],
    )?;
    let call =
        json!({"function":{"name":"replace_workspace_file","arguments":"{\"path\":\"a.rs\"}"}});
    db.execute(
        "INSERT INTO flow_tool_calls(turn,call_id,call,result) VALUES('mcp-write','c1',?,?)",
        params![call.to_string(), json!({"ok":true}).to_string()],
    )?;
    let mcp_turn = json!({"id": "mcp-write", "agent": "agent-1", "text": plain_question});
    assert!(nudge(&db, "mcp-write", &mcp_turn, &profile)?);
    assert!(!nudge(&db, "mcp-write", &mcp_turn, &profile)?);

    // Refused Minarbot MCP workspace file write must not nudge.
    db.execute(
        "INSERT INTO turns VALUES('mcp-refused', 'agent-1', NULL, NULL, 0)",
        [],
    )?;
    db.execute(
        "INSERT INTO flow_tool_calls(turn,call_id,call,result) VALUES('mcp-refused','c1',?,?)",
        params![
            call.to_string(),
            json!({"error":"Workspace is read-only.","status":403}).to_string()
        ],
    )?;
    let refused_turn = json!({"id": "mcp-refused", "agent": "agent-1", "text": "Update file"});
    assert!(!nudge(&db, "mcp-refused", &refused_turn, &profile)?);

    // State-changing shell commands across engines.
    let shell_cases: &[(&str, &str, Option<&str>, &str)] = &[
        (
            "codex-shell",
            "commandExecution",
            Some("execute"),
            r#"{"command":"sed -i 's/a/b/' app.rs"}"#,
        ),
        (
            "claude-shell",
            "Bash",
            Some("execute"),
            r#"{"command":"echo done > out.txt"}"#,
        ),
        (
            "pi-shell",
            "bash",
            Some("execute"),
            r#"{"command":"mkdir -p dist && cp a.js dist/a.js"}"#,
        ),
        (
            "acp-shell",
            "Run command",
            Some("execute"),
            r#"{"CommandLine":"npm install zod"}"#,
        ),
    ];
    for &(turn_id, step_name, kind, args) in shell_cases {
        db.execute(
            "INSERT INTO turns VALUES(?, 'agent-1', NULL, NULL, 0)",
            [turn_id],
        )?;
        db.execute(
            "INSERT INTO harness_steps(turn,id,name,state,kind) VALUES(?,'s1',?,'completed',?)",
            params![turn_id, step_name, kind],
        )?;
        db.execute(
            "INSERT INTO turn_step_diagnostics(turn,id,arguments,failed) VALUES(?,'s1',?,0)",
            params![turn_id, args],
        )?;
        let turn = json!({"id": turn_id, "agent": "agent-1", "text": plain_question});
        assert!(
            nudge(&db, turn_id, &turn, &profile)?,
            "expected nudge for mutating shell {turn_id}"
        );
        assert!(!nudge(&db, turn_id, &turn, &profile)?);
    }

    // Minarbot MCP run_shell with a mutating command.
    db.execute(
        "INSERT INTO turns VALUES('mcp-shell', 'agent-1', NULL, NULL, 0)",
        [],
    )?;
    let shell_call =
        json!({"function":{"name":"run_shell","arguments":"{\"command\":\"echo ok > out.txt\"}"}});
    db.execute(
        "INSERT INTO flow_tool_calls(turn,call_id,call,result) VALUES('mcp-shell','c1',?,?)",
        params![
            shell_call.to_string(),
            json!({"output":"","exitCode":0}).to_string()
        ],
    )?;
    let mcp_shell_turn = json!({"id": "mcp-shell", "agent": "agent-1", "text": plain_question});
    assert!(nudge(&db, "mcp-shell", &mcp_shell_turn, &profile)?);
    assert!(!nudge(&db, "mcp-shell", &mcp_shell_turn, &profile)?);
    Ok(())
}
