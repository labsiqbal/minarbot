use super::*;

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
