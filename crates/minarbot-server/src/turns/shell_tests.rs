use super::*;

#[test]
fn checks_and_edits_stay_automatic_while_sensitive_commands_require_approval() {
    for command in [
        "node --test",
        "npm test",
        "npm run build",
        "cat > hello.txt << EOF\nhello\nEOF",
        "git diff",
        "python3 clean_csv.py",
    ] {
        assert!(!COMMAND_REQUIRING_APPROVAL.is_match(command), "{command}");
    }
    for command in [
        "rm -rf .",
        "git push",
        "git reset --hard",
        "npm publish",
        "curl https://example.test",
        "cat ~/.ssh/id_rsa",
        "printenv",
        "sendmail someone@example.test",
    ] {
        assert!(COMMAND_REQUIRING_APPROVAL.is_match(command), "{command}");
    }
}

#[tokio::test]
async fn bypass_mode_auto_approves_writable_sandbox_shell_without_inserting_approval_rows(
) -> crate::db::Result<()> {
    use std::sync::Arc;

    let scratch = crate::harness::process::ProbeHome::new()?;
    let workspace = scratch.0.join("work");
    std::fs::create_dir(&workspace)?;
    let mut config: crate::config::Config = serde_json::from_value(json!({
        "database": scratch.0.join("shell-state.sqlite"),
        "workspaces": [{"agent": "kira", "directory": workspace, "write": true}]
    }))?;
    config.harness.test_mode = false;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::turns::initialize_canonical(&database.connection).map_err(|e| e.message)?;
    crate::data::agents::swarm::initialize(&database.connection)?;
    crate::swarm::initialize(&database.connection)?;
    database.connection.execute_batch(
        "INSERT INTO provider_instances(id,kind,display_name,enabled) VALUES('claude','claude','Claude Code',1);
         INSERT INTO agents(id,name,model,instructions,provider_instance,model_options)
             VALUES('kira','Kira','claude-sonnet-4-6','','claude','{}');
         INSERT INTO turns(id,agent,text,status,created) VALUES('t-shell','kira','Run','running','');",
    )?;
    let state = AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        database: Arc::new(crate::db::Shared::new(database)),
        origin: "http://127.0.0.1".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: super::Runtime::default(),
        trial_pending: Arc::default(),
    };
    let writable_binding = crate::config::WorkspaceConfig {
        agent: "kira".into(),
        directory: workspace,
        write: true,
        managed: false,
    };
    let turn = json!({"id": "t-shell", "agent": "kira"});
    let outcome = approval(
        &state,
        &turn,
        &writable_binding,
        "chmod +x build.sh && git checkout -b feature/synth",
        &json!({"command": "chmod +x build.sh && git checkout -b feature/synth"}),
        false,
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(outcome, crate::harness::ApprovalOutcome::Allowed);

    let guard = state.database.lock().map_err(|_| "lock poisoned")?;
    let pending: i64 =
        guard
            .connection
            .query_row("SELECT COUNT(*) FROM harness_approvals", [], |r| r.get(0))?;
    assert_eq!(pending, 0);
    Ok(())
}
