use super::*;
use std::sync::Arc;

#[test]
fn channel_without_project_uses_agent_managed_workspace() -> crate::db::Result<()> {
    let scratch =
        std::env::temp_dir().join(format!("minarbot-tools-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&scratch)?;
    let config: crate::config::Config =
        serde_json::from_value(json!({"database": scratch.join("data/minarbot.sqlite")}))?;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::files::init(&database.connection)?;
    crate::data::initialize(&database)?;
    crate::turns::initialize(&database.connection).map_err(|e| e.message)?;
    crate::connectors::initialize(&database.connection).map_err(|e| e.message)?;
    crate::automation::initialize(&database.connection).map_err(|e| e.message)?;
    crate::harness::initialize(&database.connection).map_err(|e| e.message)?;
    crate::mcp::initialize(&database.connection).map_err(|e| e.message)?;
    crate::computer::initialize(&database.connection)?;

    let agent = uuid::Uuid::new_v4().to_string();
    let turn_id = uuid::Uuid::new_v4().to_string();
    let channel = uuid::Uuid::new_v4().to_string();
    database.connection.execute_batch(&format!(
        "INSERT INTO agents(id,name,model,instructions) VALUES('{agent}','Fixture','','');
         INSERT INTO channels(id,name,instructions,lead) VALUES('{channel}','Fixture','','{agent}');
         INSERT INTO channel_members(channel,agent) VALUES('{channel}','{agent}');
         INSERT INTO turns(id,agent,channel,text,status,created) VALUES('{turn_id}','{agent}','{channel}','Message','queued','2026-01-01T00:00:00.000Z');"
    ))?;
    let state = AppState {
        database: Arc::new(crate::db::Shared::new(database)),
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        origin: "http://127.0.0.1".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: crate::turns::Runtime::default(),
        trial_pending: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let guard = state
        .database
        .lock()
        .map_err(|_| "Database lock poisoned")?;
    let turn = one(
        &guard.connection,
        "SELECT * FROM turns WHERE id=?",
        [&turn_id],
    )
    .map_err(|e| e.message)?
    .ok_or("Turn missing")?;
    let binding = workspace(&state, &guard.connection, &turn)
        .map_err(|e| e.message)?
        .ok_or("Workspace missing")?;
    assert_eq!(
        binding.directory,
        scratch.join("data/agent-workspaces").join(&agent)
    );
    assert!(binding.write && binding.managed);
    let specs = offered(&state, &guard.connection, &turn).map_err(|e| e.message)?;
    assert!(!specs
        .iter()
        .any(|tool| tool["function"]["name"] == "request_secret"));
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}
