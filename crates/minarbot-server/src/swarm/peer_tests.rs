use super::*;
use crate::swarm::{api, initialize, Runtime};
use serde_json::json;

fn setup_peer_db() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE provider_instances(id TEXT PRIMARY KEY,kind TEXT NOT NULL,display_name TEXT NOT NULL DEFAULT '',enabled INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT NOT NULL,role TEXT NOT NULL DEFAULT '',model TEXT NOT NULL,instructions TEXT NOT NULL,thread_limit INTEGER NOT NULL DEFAULT 2,tool_budget INTEGER NOT NULL DEFAULT 90,provider_instance TEXT NOT NULL DEFAULT '',model_options TEXT NOT NULL DEFAULT '{}',revision INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT NOT NULL,name TEXT NOT NULL,archived INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE local_projects(id TEXT PRIMARY KEY,archived INTEGER,deleted INTEGER);
         CREATE TABLE local_project_folders(project TEXT,directory TEXT);
         CREATE TABLE local_project_members(project TEXT,agent TEXT,write INTEGER);
         CREATE TABLE local_project_threads(thread TEXT PRIMARY KEY,project TEXT,folder TEXT);
         CREATE TABLE turns(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE NOT NULL,agent TEXT NOT NULL,thread TEXT,channel TEXT,parent TEXT,text TEXT NOT NULL DEFAULT '',attachments TEXT NOT NULL DEFAULT '[]',reply TEXT,status TEXT NOT NULL DEFAULT 'queued',error TEXT,created TEXT NOT NULL DEFAULT '',started_at TEXT,stopped_at TEXT);
         INSERT INTO provider_instances VALUES('claude','claude','Claude Code',1);
         INSERT INTO agents(id,name,role,model,instructions,provider_instance,model_options)
         VALUES('kira','Kira','Frontend Builder','claude-sonnet-4-6','Build UI','claude','{\"effort\":\"medium\"}');",
    )?;
    agents::swarm::initialize(&db).map_err(|_| Failure::storage())?;
    initialize(&db).map_err(|_| Failure::storage())?;
    let upd = agents::swarm::parse_update(&db, &json!({"swarmEnabled": true}))?;
    agents::swarm::save_update(&db, "kira", &upd)?;
    db.execute(
        "INSERT INTO turns(id,agent,text,status,created) VALUES('coord-turn','kira','Build Pulse','running','2026-12-09T10:00:00Z')",
        [],
    )?;
    Ok(db)
}

#[test]
fn tier_one_worker_spawns_depth_two_helper_and_serializes_detail() -> Result<()> {
    let db = setup_peer_db()?;
    let now = 1_700_000_000_000;
    db.execute_batch(
        "INSERT INTO local_projects VALUES('pulse',0,0);
         INSERT INTO local_project_members VALUES('pulse','kira',1);
         INSERT INTO local_project_folders VALUES('pulse','/tmp/default');
         INSERT INTO local_project_folders VALUES('pulse','/tmp/pulse');
         INSERT INTO threads(id,agent,name) VALUES('root-thread','kira','Pulse');
         INSERT INTO local_project_threads VALUES('root-thread','pulse','/tmp/pulse');
         UPDATE turns SET thread='root-thread' WHERE id='coord-turn';",
    )?;

    // Coordinator spawns depth-1 worker `ui-lead`.
    let coord_turn = json!({"id": "coord-turn", "agent": "kira", "text": "Build Pulse"});
    let coord_args = json!({
        "title": "Pulse Swarm",
        "workers": [{"name": "ui-lead", "role": "UI Lead", "brief": "Own landing UI"}]
    });
    let coord_workers = parse_workers(&coord_args)?;
    let ctx1 = resolve_spawn_context(
        &db,
        &coord_turn,
        &coord_args,
        &coord_workers,
        "/tmp/pulse".to_owned(),
        true,
        now,
    )?;
    let prep1: Vec<PreparedWorker> = coord_workers
        .into_iter()
        .map(|worker| PreparedWorker {
            worker,
            read_only: false,
            isolation: "shared".to_owned(),
            worktree_path: String::new(),
            branch_name: String::new(),
        })
        .collect();
    let (launches1, events1) = insert_spawned_workers(&db, &ctx1, &prep1, now)?;
    assert_eq!(launches1.len(), 1);
    assert_eq!(launches1[0].depth, 1);
    assert_eq!(events1[0]["sender"], "coordinator");
    let ui_lead_turn = launches1[0].worker_turn.clone();

    // Depth-1 worker `ui-lead` spawns depth-2 helper `tokens-sub`.
    let lead_turn = json!({"id": ui_lead_turn, "agent": "kira", "text": "Own landing UI"});
    let lead_args = json!({
        "workers": [{"name": "tokens-sub", "role": "Tokens", "brief": "Write tokens.css"}]
    });
    let lead_workers = parse_workers(&lead_args)?;
    let ctx2 = resolve_spawn_context(
        &db,
        &lead_turn,
        &lead_args,
        &lead_workers,
        "/tmp/pulse".to_owned(),
        true,
        now + 1000,
    )?;
    assert_eq!(ctx2.swarm_id, ctx1.swarm_id);
    assert_eq!(ctx2.spawned_by, "ui-lead");
    assert_eq!(ctx2.child_depth, 2);
    let prep2: Vec<PreparedWorker> = lead_workers
        .into_iter()
        .map(|worker| PreparedWorker {
            worker,
            read_only: false,
            isolation: "shared".to_owned(),
            worktree_path: String::new(),
            branch_name: String::new(),
        })
        .collect();
    let (launches2, events2) = insert_spawned_workers(&db, &ctx2, &prep2, now + 1000)?;
    assert_eq!(launches2.len(), 1);
    assert_eq!(launches2[0].depth, 2);
    assert_eq!(events2[0]["sender"], "ui-lead");
    assert_eq!(events2[0]["mentions"], json!(["tokens-sub"]));
    // Both levels keep the coordinator's chosen folder, even when the
    // project's first folder is different.
    for turn in [&ui_lead_turn, &launches2[0].worker_turn] {
        let scope: (String, String) = db.query_row(
            "SELECT p.project,p.folder FROM local_project_threads p
             JOIN turns t ON t.thread=p.thread WHERE t.id=?",
            [turn],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(scope, ("pulse".to_owned(), "/tmp/pulse".to_owned()));
    }

    // Depth-2 helper attempting to spawn depth-3 must be rejected with 403.
    let sub_turn =
        json!({"id": launches2[0].worker_turn, "agent": "kira", "text": "Write tokens.css"});
    let sub_args = json!({"workers": [{"name": "too-deep", "brief": "Should fail"}]});
    let sub_workers = parse_workers(&sub_args)?;
    let err = resolve_spawn_context(
        &db,
        &sub_turn,
        &sub_args,
        &sub_workers,
        "/tmp/pulse".to_owned(),
        true,
        now + 2000,
    )
    .err()
    .ok_or_else(Failure::storage)?;
    assert_eq!(err.status, 403);

    // Verify `/api/swarms/{id}` detail serialization exposes spawnedBy, depth, wakeCount.
    let detail = api::read_swarm_detail(&db, &ctx1.swarm_id)?;
    let workers = detail["workers"].as_array().ok_or_else(Failure::storage)?;
    assert_eq!(workers.len(), 2);
    assert_eq!(workers[0]["name"], "ui-lead");
    assert_eq!(workers[0]["spawnedBy"], "coordinator");
    assert_eq!(workers[0]["depth"], 1);
    assert_eq!(workers[0]["wakeCount"], 0);
    assert_eq!(workers[1]["name"], "tokens-sub");
    assert_eq!(workers[1]["spawnedBy"], "ui-lead");
    assert_eq!(workers[1]["depth"], 2);
    assert_eq!(workers[1]["wakeCount"], 0);

    // Verify per-depth semaphores do not deadlock depth-2 when depth-1 permits are full.
    let runtime = Runtime::new();
    let sem1 = runtime.semaphore(&ctx1.swarm_id, 1, 1);
    let sem2 = runtime.semaphore(&ctx1.swarm_id, 2, 1);
    let _p1 = sem1.try_acquire().map_err(|_| Failure::storage())?;
    assert!(sem1.try_acquire().is_err());
    let _p2 = sem2.try_acquire().map_err(|_| Failure::storage())?;
    Ok(())
}

#[test]
fn peer_mention_doorbell_wakes_idle_worker_and_enforces_four_wakeup_cap() -> Result<()> {
    let db = setup_peer_db()?;
    let now = 1_700_000_000_000;
    let coord_turn = json!({"id": "coord-turn", "agent": "kira", "text": "Build Pulse"});
    let coord_args = json!({
        "title": "Pulse Swarm",
        "workers": [
            {"name": "worker-a", "brief": "Build markup"},
            {"name": "worker-b", "brief": "Build CSS"}
        ]
    });
    let workers = parse_workers(&coord_args)?;
    let ctx = resolve_spawn_context(
        &db,
        &coord_turn,
        &coord_args,
        &workers,
        "/tmp/pulse".to_owned(),
        true,
        now,
    )?;
    let prep: Vec<PreparedWorker> = workers
        .into_iter()
        .map(|worker| PreparedWorker {
            worker,
            read_only: false,
            isolation: "shared".to_owned(),
            worktree_path: String::new(),
            branch_name: String::new(),
        })
        .collect();
    let _ = insert_spawned_workers(&db, &ctx, &prep, now)?;

    let orig_thread: String = db.query_row(
        "SELECT worker_thread FROM swarm_workers WHERE swarm_id=? AND name='worker-b'",
        [ctx.swarm_id.as_str()],
        |r| r.get(0),
    )?;
    assert!(!orig_thread.is_empty());

    // While worker-b is still 'working', mentioning it must NOT spawn a duplicate wakeup.
    let none_working = prepare_mention_wakeups(
        &db,
        &ctx.swarm_id,
        "worker-a",
        "post",
        "@worker-b check spacing",
        3,
        &["worker-b".to_owned()],
        now + 100,
    )?;
    assert!(none_working.is_empty());

    // Transition worker-b to 'done'; a `[done]` post must NOT wake it.
    db.execute(
        "UPDATE swarm_workers SET state='done' WHERE swarm_id=? AND name='worker-b'",
        [ctx.swarm_id.as_str()],
    )?;
    let none_done_post = prepare_mention_wakeups(
        &db,
        &ctx.swarm_id,
        "worker-a",
        "done",
        "@worker-b [done] finished my slice",
        4,
        &["worker-b".to_owned()],
        now + 200,
    )?;
    assert!(none_done_post.is_empty());

    // Active request post wakes worker-b up to MAX_PEER_WAKEUPS (4) times on its thread.
    for attempt in 1..=MAX_PEER_WAKEUPS {
        db.execute(
            "UPDATE swarm_workers SET state='done' WHERE swarm_id=? AND name='worker-b'",
            [ctx.swarm_id.as_str()],
        )?;
        let woken = prepare_mention_wakeups(
            &db,
            &ctx.swarm_id,
            "worker-a",
            "post",
            &format!("@worker-b please fix contrast #{attempt}"),
            4 + attempt,
            &["worker-b".to_owned(), "worker-a".to_owned()],
            now + 300 + attempt * 10,
        )?;
        assert_eq!(woken.len(), 1);
        assert_eq!(woken[0].worker_name, "worker-b");
        assert_eq!(woken[0].trigger_sender.as_deref(), Some("worker-a"));
        let turn_thread: String = db.query_row(
            "SELECT thread FROM turns WHERE id=?",
            [woken[0].worker_turn.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(turn_thread, orig_thread);
        let turn_text: String = db.query_row(
            "SELECT text FROM turns WHERE id=?",
            [woken[0].worker_turn.as_str()],
            |r| r.get(0),
        )?;
        assert!(turn_text.contains("Swarm board wakeup for @worker-b"));
        assert!(turn_text.contains("from @worker-a"));
    }

    // 5th wakeup must be blocked by the hard safety cap (wake_count == 4).
    db.execute(
        "UPDATE swarm_workers SET state='done' WHERE swarm_id=? AND name='worker-b'",
        [ctx.swarm_id.as_str()],
    )?;
    let blocked = prepare_mention_wakeups(
        &db,
        &ctx.swarm_id,
        "worker-a",
        "post",
        "@worker-b one more thing",
        99,
        &["worker-b".to_owned()],
        now + 1000,
    )?;
    assert!(blocked.is_empty());
    let final_wake_count: i64 = db.query_row(
        "SELECT wake_count FROM swarm_workers WHERE swarm_id=? AND name='worker-b'",
        [ctx.swarm_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(final_wake_count, MAX_PEER_WAKEUPS);
    Ok(())
}

#[test]
fn read_only_worker_excludes_run_shell_from_offered_specs() -> Result<()> {
    let db = setup_peer_db()?;
    let now = 1_700_000_000_000;
    let coord_turn = json!({"id": "coord-turn", "agent": "kira", "text": "Audit"});
    let coord_args = json!({
        "title": "Audit Swarm",
        "workers": [
            {"name": "qa-lead", "brief": "Audit workspace", "read_only": true},
            {"name": "ui-lead", "brief": "Build UI", "read_only": false}
        ]
    });
    let workers = parse_workers(&coord_args)?;
    let ctx = resolve_spawn_context(
        &db,
        &coord_turn,
        &coord_args,
        &workers,
        "/tmp/audit".to_owned(),
        true,
        now,
    )?;
    let prep: Vec<PreparedWorker> = workers
        .into_iter()
        .map(|worker| {
            let read_only = worker.read_only;
            PreparedWorker {
                worker,
                read_only,
                isolation: "shared".to_owned(),
                worktree_path: String::new(),
                branch_name: String::new(),
            }
        })
        .collect();
    let (launches, _) = insert_spawned_workers(&db, &ctx, &prep, now)?;

    let qa_turn = json!({"id": launches[0].worker_turn, "agent": "kira", "text": ""});
    let mut qa_specs = vec![
        json!({"function": {"name": "run_shell"}}),
        json!({"function": {"name": "read_workspace_file"}}),
    ];
    crate::swarm::tools::adjust_offered_specs(&db, &qa_turn, &mut qa_specs)?;
    assert!(
        !qa_specs
            .iter()
            .any(|s| s["function"]["name"] == "run_shell"),
        "read-only swarm worker must not be offered run_shell"
    );
    assert!(qa_specs
        .iter()
        .any(|s| s["function"]["name"] == "read_workspace_file"));
    assert!(qa_specs
        .iter()
        .any(|s| s["function"]["name"] == "swarm_spawn"));

    let ui_turn = json!({"id": launches[1].worker_turn, "agent": "kira", "text": ""});
    let mut ui_specs = vec![
        json!({"function": {"name": "run_shell"}}),
        json!({"function": {"name": "read_workspace_file"}}),
    ];
    crate::swarm::tools::adjust_offered_specs(&db, &ui_turn, &mut ui_specs)?;
    assert!(
        ui_specs
            .iter()
            .any(|s| s["function"]["name"] == "run_shell"),
        "writable swarm worker keeps run_shell"
    );
    Ok(())
}

#[test]
fn a_spawned_worker_never_runs_looser_than_the_agent_that_started_it() -> Result<()> {
    let db = setup_peer_db()?;
    db.execute(
        "UPDATE agents SET model_options=? WHERE id='kira'",
        [json!({"permissionMode": "auto_edits"}).to_string()],
    )?;
    let upd = agents::swarm::parse_update(
        &db,
        &json!({
            "swarmEnabled": true,
            "swarmModelOptions": {"effort": "low", "permissionMode": "auto_edits"}
        }),
    )?;
    agents::swarm::save_update(&db, "kira", &upd)?;

    // Reject invalid permission_mode value.
    assert_eq!(
        parse_workers(&json!({
            "permission_mode": "invalid-mode",
            "workers": [{"name": "w1", "brief": "Test"}]
        }))
        .err()
        .map(|e| e.status),
        Some(400)
    );

    let coord_turn = json!({"id": "coord-turn", "agent": "kira", "text": "Build Nebula"});
    let spawn_args = json!({
        "title": "Nebula Synth",
        "permission_mode": "bypass",
        "workers": [
            {"name": "dsp-core", "brief": "Write synth.js"},
            {"name": "strict-auditor", "brief": "Check output", "permission_mode": "ask"},
            {"name": "inherit-worker", "brief": "Follow swarm config", "permission_mode": "inherit"}
        ]
    });
    let parsed = parse_workers(&spawn_args)?;
    let ctx = resolve_spawn_context(
        &db,
        &coord_turn,
        &spawn_args,
        &parsed,
        "/tmp/nebula".to_owned(),
        true,
        1_700_000_000_000,
    )?;
    let prepared: Vec<PreparedWorker> = parsed
        .into_iter()
        .map(|worker| PreparedWorker {
            worker,
            read_only: false,
            isolation: "shared".to_owned(),
            worktree_path: String::new(),
            branch_name: String::new(),
        })
        .collect();
    let (launches, _) = insert_spawned_workers(&db, &ctx, &prepared, 1_700_000_000_000)?;
    assert_eq!(launches.len(), 3);

    // Worker 0 asks for `bypass` and gets the starting agent's `auto_edits`.
    let ov0 = crate::swarm::worker_harness_override(&db, &launches[0].worker_turn)?
        .ok_or_else(Failure::storage)?;
    assert_eq!(ov0.model_options["permissionMode"], json!("auto_edits"));
    assert_eq!(ov0.model_options["effort"], json!("low"));

    // Worker 1 tightens to `ask`, which the cap allows.
    let ov1 = crate::swarm::worker_harness_override(&db, &launches[1].worker_turn)?
        .ok_or_else(Failure::storage)?;
    assert_eq!(ov1.model_options["permissionMode"], json!("ask"));

    // Worker 2 explicitly set `"inherit"`, keeping `swarmModelOptions["permissionMode"] == "auto_edits"`.
    let ov2 = crate::swarm::worker_harness_override(&db, &launches[2].worker_turn)?
        .ok_or_else(Failure::storage)?;
    assert_eq!(ov2.model_options["permissionMode"], json!("auto_edits"));
    Ok(())
}
