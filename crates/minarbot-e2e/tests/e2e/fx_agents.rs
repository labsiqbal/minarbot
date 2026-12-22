//! Agent deletion. Visibility is in [`crate::fx_agent_visibility`].

use crate::{
    fx_support::{api_agent, gated, id, settle},
    pr_support::{call, first_machine, pair},
};
use minarbot_testkit::{
    db::{Fixture, Inspector},
    gated::{Answer, GatedModel},
    http::Method,
    model::{Reply, ScriptedModel},
    peer::PeerBridge,
    prelude::*,
    server::start_pair,
    wait::until_value,
    Server,
};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
};

/// RFC 8032 test vector 1 public key as Ed25519 SPKI DER, base64url.
fn hub_key() -> String {
    use minarbot_testkit::base64::Engine;
    let mut der = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0,
    ];
    let key = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    der.extend((0..32).filter_map(|i| u8::from_str_radix(&key[i * 2..i * 2 + 2], 16).ok()));
    minarbot_testkit::base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(der)
}

/// POST with explicit headers (Origin defaults to the server's own origin).
async fn post_with(app: &Server, path: &str, body: Value, headers: &[(&str, &str)]) -> Result<u16> {
    let mut request = app
        .client()?
        .request(Method::POST, app.url(path))
        .header("Content-Type", "application/json")
        .body(body.to_string());
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("origin"))
    {
        request = request.header("Origin", app.origin());
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    Ok(request.send().await?.status().as_u16())
}

pub(crate) async fn create(app: &Server, name: &str) -> Result<String> {
    id(&api_agent(app, name, "fixture").await?)
}

/// Stop, seed with foreign keys on, start again.
async fn seed(app: &mut Server, change: impl FnOnce(&Fixture) -> Result<()>) -> Result<()> {
    app.edit_database(|db| {
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        change(db)
    })
    .await
}

#[tokio::test]
async fn delete_cascades_every_agent_fk_scoped_data_workflows_desktop_and_journals_preserving_room_history_and_shared_resources(
) -> Result<()> {
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new()).await?;
    let a = create(&app, "Delete me").await?;
    let b = create(&app, "Keep me").await?;
    let thread = id(&app
        .post(
            &format!("/api/agents/{a}/threads"),
            json!({"id": new_id(), "name": "Private"}),
        )
        .await?)?;
    let channel = id(&app
        .post_expect(
            "/api/channels",
            json!({"id": new_id(), "name": "Room", "instructions": "Help", "lead": a, "members": [a, b]}),
            201,
        )
        .await?)?;
    let (direct, room, file, routine, workflow, run, connection) = (
        new_id(),
        new_id(),
        new_id(),
        new_id(),
        new_id(),
        new_id(),
        new_id(),
    );
    let desktop = root.database().with_file_name("agent-desktops").join(&a);
    fs::create_dir_all(&desktop)?;
    fs::write(desktop.join("profile"), "synthetic")?;
    let (a2, b2, thread2, channel2) = (a.clone(), b.clone(), thread.clone(), channel.clone());
    seed(&mut app, move |db| {
        let (a, b, thread, channel) = (&a2, &b2, &thread2, &channel2);
        db.execute("INSERT INTO turns(id,agent,thread,text,reply,status,created) VALUES (?,?,?,'private','private reply','done','fixture')", [&direct, a, thread])?;
        db.execute("INSERT INTO turns(id,agent,channel,text,reply,status,created) VALUES (?,?,?,'shared','past answer','done','fixture')", [&room, a, channel])?;
        db.execute("INSERT INTO room_discussions(root,members,lead,mentioned,fallback) VALUES (?,?,?,0,1)", [&room, &json!([a, b]).to_string(), a])?;
        db.execute("INSERT INTO room_turns(turn,root,round,processed) VALUES (?,?,0,1)", [&room, &room])?;
        db.execute("INSERT INTO room_messages(root,turn,kind,agent,text) VALUES (?,?,'reply',?,'past answer')", [&room, &room, a])?;
        db.connection().execute("INSERT INTO files(id,scope,name,digest,bytes,created) VALUES (?,?,'private.txt','digest',?,'fixture')", (&file, format!("threads:{thread}"), b"secret".to_vec()))?;
        db.execute("INSERT INTO generated_files(turn,file,call_id,call,after_action) VALUES (?,?,'file','{}',0)", [&direct, &file])?;
        db.execute("INSERT INTO memories(scope,id,text,essential,revision,removed) VALUES (?,?,'private memory',1,1,0)", [&format!("agents:{a}"), &new_id()])?;
        db.execute("INSERT INTO routines(id,agent,name,prompt,next_at,interval_ms,enabled,revision,trigger) VALUES (?,?,'Timer','Help',0,NULL,0,1,'schedule')", [&routine, a])?;
        db.execute("INSERT INTO routine_runs(routine,turn,missed,source) VALUES (?,?,0,'test')", [&routine, &direct])?;
        db.execute("INSERT INTO workflows(id,agent,name,revision,deleted) VALUES (?,?,'Flow',1,0)", [&workflow, a])?;
        let graph = json!({"entry": "out", "maxSteps": 1, "nodes": [{"id": "out", "kind": "output"}]}).to_string();
        db.execute("INSERT INTO workflow_versions VALUES (?,1,?)", [&workflow, &graph])?;
        db.execute("INSERT INTO workflow_runs(id,workflow,version,agent,graph,input,last,cursor,steps,revision,status,created) VALUES (?,?,1,?,?,'input','result','out',1,1,'done','fixture')", [&run, &workflow, a, &graph])?;
        db.execute("INSERT INTO workflow_steps(run,seq,node,turn,status) VALUES (?,1,'out',?,'done')", [&run, &direct])?;
        db.execute("INSERT INTO workflow_schedules VALUES (?,1,0,NULL,'input',0)", [&workflow])?;
        db.connection().execute("INSERT INTO agent_avatars VALUES (?,1,?)", (a, b"image".to_vec()))?;
        db.execute("INSERT INTO agent_visibility VALUES (?,1,1)", [a])?;
        db.execute("UPDATE sidebar SET sections=? WHERE id=1", [&json!([{"id": new_id(), "name": "Team", "agents": [a, b]}]).to_string()])?;
        db.execute("INSERT INTO agent_computers VALUES (?,1,1)", [a])?;
        db.execute("INSERT INTO computer_control VALUES (?,'agent',?,'fixture',1)", [a, a])?;
        db.execute("INSERT INTO mcp_connections VALUES (?,'Shared','https://example.test','encrypted','[]',0,1)", [&connection])?;
        db.execute("INSERT INTO mcp_grants VALUES (?,?,1,'[]')", [a, &connection])?;
        db.execute("INSERT INTO composio_grants VALUES (?,'github',1,1)", [a])?;
        db.execute("INSERT INTO composio_policies VALUES (?,'fingerprint','tool','account','github')", [a])?;
        db.execute("INSERT INTO composio_policy_projects VALUES ('fingerprint','project')", [])?;
        for agent in [a, b] {
            db.execute("INSERT INTO composio_policies VALUES (?,'shared','tool','account','github')", [agent])?;
        }
        db.execute("INSERT INTO composio_policy_projects VALUES ('shared','shared-project')", [])?;
        db.execute("INSERT INTO queue_positions VALUES (?,1)", [&direct])?;
        db.execute("INSERT INTO workspace_checkpoints(turn,agent,directory,ref,hash,state,created) VALUES (?,?,'/synthetic','refs/minarbot/checkpoints/synthetic','hash','pruned',0)", [&direct, a])?;
        db.execute("INSERT INTO memory_commands VALUES (?,?,?)", [&new_id(), &json!({"scope": format!("agents:{a}"), "agent": a}).to_string(), &json!({"id": file}).to_string()])?;
        Ok(())
    })
    .await?;
    let command = json!({"id": new_id()});
    let path = format!("/api/agents/{a}/delete");
    ensure!(
        app.post(&path, command.clone()).await? == json!({"deleted": true}),
        "delete"
    );
    ensure!(
        app.post(&path, command.clone()).await? == json!({"deleted": true}),
        "replay"
    );
    ensure!(
        app.post(&path, json!({"id": new_id()})).await? == json!({"deleted": true}),
        "fresh command after delete"
    );
    ensure!(!desktop.exists(), "desktop survived");
    let agents = app.get("/api/agents").await?;
    let ids: Vec<&Value> = agents["agents"]
        .as_array()
        .ok_or("agents")?
        .iter()
        .map(|agent| &agent["id"])
        .collect();
    ensure!(ids == [&json!(b)], "agents {ids:?}");
    app.get_expect(&format!("/api/agents/{a}/turns"), 404)
        .await?;
    app.get_expect(&format!("/api/threads/{thread}"), 404)
        .await?;
    let turns = app.get(&format!("/api/channels/{channel}/turns")).await?;
    let turns = turns.as_array().ok_or("channel turns")?;
    ensure!(turns.len() == 1, "channel turns {turns:?}");
    ensure!(turns[0]["reply"] == "past answer", "reply {}", turns[0]);
    ensure!(
        turns[0]["agent_name"] == "Deleted agent",
        "agent_name {}",
        turns[0]
    );
    ensure!(
        turns[0]["room"]["messages"][0]["name"] == "Deleted agent",
        "room message {}",
        turns[0]["room"]
    );
    app.post_expect(
        "/api/agents",
        json!({"id": a, "name": "Revive", "model": "fixture", "instructions": "Help"}),
        409,
    )
    .await?;
    let db = Inspector::open(root.database())?;
    ensure!(
        db.rows("PRAGMA foreign_key_check", [])?.is_empty(),
        "foreign key violations"
    );
    for table in db.rows("SELECT name FROM sqlite_schema WHERE type='table'", [])? {
        let name = table["name"].as_str().unwrap_or_default().to_owned();
        for key in db.rows(&format!("PRAGMA foreign_key_list(\"{name}\")"), [])? {
            if key["table"] == "agents" {
                let from = key["from"].as_str().unwrap_or_default();
                let count: i64 = db.scalar(
                    &format!("SELECT count(*) FROM \"{name}\" WHERE \"{from}\"=?"),
                    [&a],
                )?;
                ensure!(count == 0, "{name}.{from} still references the agent");
            }
        }
    }
    for table in [
        "threads",
        "routines",
        "workflow_runs",
        "workflow_steps",
        "workflow_schedules",
        "workflows",
        "files",
        "memories",
        "memory_commands",
        "workspace_checkpoints",
    ] {
        ensure!(db.count(table)? == 0, "{table} not empty");
    }
    ensure!(
        db.rows(
            "SELECT fingerprint,project FROM composio_policy_projects",
            []
        )? == vec![json!({"fingerprint": "shared", "project": "shared-project"})],
        "policy projects"
    );
    ensure!(
        db.row("SELECT agent FROM composio_policies", [])?["agent"] == b.as_str(),
        "shared policy owner"
    );
    let sections: Value =
        serde_json::from_str(&db.scalar::<String>("SELECT sections FROM sidebar", [])?)?;
    ensure!(sections[0]["agents"] == json!([b]), "sidebar {sections}");
    ensure!(
        db.count("mcp_connections")? == 1,
        "shared MCP connection removed"
    );
    ensure!(db.count("channels")? == 1, "channel removed");
    Ok(())
}

#[tokio::test]
async fn delete_guards_last_agent_active_paused_queued_work_unknown_ids_cross_origin_bearer_peer_script_views_and_hub_grant_ownership(
) -> Result<()> {
    let root = TestRoot::new()?;
    let mut app = root
        .start(ServerConfig::new().option(
            "hubLink",
            json!({"origin": "https://hub.example.test", "hubSigningPublicKey": hub_key()}),
        ))
        .await?;
    let a = create(&app, "Owner agent").await?;
    let path = format!("/api/agents/{a}/delete");
    let command = json!({"id": new_id()});
    app.post_expect(
        "/api/agents/00000000-0000-4000-8000-000000000005/delete",
        json!({"id": new_id()}),
        409,
    )
    .await?;
    let b = create(&app, "Other").await?;
    ensure!(
        post_with(
            &app,
            &path,
            command.clone(),
            &[("Origin", "https://foreign.test")]
        )
        .await?
            == 403,
        "cross origin"
    );
    ensure!(
        post_with(
            &app,
            &path,
            command.clone(),
            &[("Authorization", "Bearer peer-token")]
        )
        .await?
            == 403,
        "bearer"
    );
    ensure!(
        post_with(
            &app,
            &format!("/api/peer/agents/{a}/delete"),
            command.clone(),
            &[("Authorization", "Bearer peer-token")]
        )
        .await?
            == 404,
        "peer view"
    );
    app.post_expect(
        &format!("/api/scripts/agents/{a}/delete"),
        command.clone(),
        403,
    )
    .await?;
    let mut forced = command.clone();
    forced["force"] = json!(true);
    app.post_expect(&path, forced, 400).await?;
    app.post_expect(
        &format!("/api/agents/{}/delete", new_id()),
        command.clone(),
        404,
    )
    .await?;
    let turn = new_id();
    let (turn2, a2) = (turn.clone(), a.clone());
    seed(&mut app, move |db| {
        db.execute("INSERT INTO turns(id,agent,text,status,created,paused) VALUES (?,?,'waiting','queued','fixture',1)", [&turn2, &a2])?;
        Ok(())
    })
    .await?;
    app.post_expect(&path, command.clone(), 409).await?;
    let turn2 = turn.clone();
    seed(&mut app, move |db| {
        db.execute(
            "UPDATE turns SET status='cancelled',paused=0 WHERE id=?",
            [&turn2],
        )?;
        Ok(())
    })
    .await?;
    let (project, participation, other_participation) = (new_id(), new_id(), new_id());
    let (a2, b2, project2, participation2, other2) = (
        a.clone(),
        b.clone(),
        project.clone(),
        participation.clone(),
        other_participation.clone(),
    );
    seed(&mut app, move |db| {
        db.execute("INSERT INTO hub_link_grants VALUES (?,?,?,1)", [&project2, &participation2, &json!({"projectId": project2, "participationId": participation2, "localAgentId": a2, "agentId": a2, "revision": 1}).to_string()])?;
        db.execute("INSERT INTO hub_link_grants VALUES (?,?,?,1)", [&project2, &other2, &json!({"projectId": project2, "participationId": other2, "localAgentId": b2, "agentId": b2, "revision": 1}).to_string()])?;
        Ok(())
    })
    .await?;
    app.post(&path, command).await?;
    let db = Inspector::open(root.database())?;
    ensure!(db.count("hub_link_grants")? == 1, "grants");
    ensure!(
        db.row("SELECT participation_id FROM hub_link_withdrawals", [])?["participation_id"]
            == participation.as_str(),
        "withdrawal"
    );
    drop(db);
    // Deleting the last remaining specialist succeeds and unhides Chief of Staff.
    let guide_vis = app.get("/api/agents").await?["guide"]["visibility_revision"]
        .as_i64()
        .unwrap_or(0);
    app.post(
        "/api/agents/00000000-0000-4000-8000-000000000005/visibility",
        json!({"id": new_id(), "revision": guide_vis, "hidden": true}),
    )
    .await?;
    ensure!(
        app.post(&format!("/api/agents/{b}/delete"), json!({"id": new_id()}))
            .await?
            == json!({"deleted": true}),
        "last specialist deleted"
    );
    let after = app.get("/api/agents").await?;
    ensure!(after["agents"] == json!([]), "agents empty: {after}");
    ensure!(
        after["guide"]["hidden"] == false,
        "Chief of Staff restored visible when no specialists remain: {after}"
    );
    Ok(())
}

#[tokio::test]
async fn delete_preserves_coordination_journals_until_another_agent_finishes_its_dependent_work(
) -> Result<()> {
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new()).await?;
    let a = create(&app, "Target").await?;
    let b = create(&app, "Working").await?;
    let turn = new_id();
    let (a2, b2, turn2) = (a.clone(), b.clone(), turn.clone());
    seed(&mut app, move |db| {
        db.execute("INSERT INTO turns(id,agent,text,status,created,paused) VALUES (?,?,'waiting','queued','fixture',1)", [&turn2, &b2])?;
        db.execute("INSERT INTO coordination(turn,owner,target,kind,prompt,call) VALUES (?,?,?,'message','help','{}')", [&turn2, &b2, &a2])?;
        Ok(())
    })
    .await?;
    let path = format!("/api/agents/{a}/delete");
    let command = json!({"id": new_id()});
    app.post_expect(&path, command.clone(), 409).await?;
    let (a2, turn2) = (a.clone(), turn.clone());
    seed(&mut app, move |db| {
        let coordination: i64 = db.scalar("SELECT count(*) FROM coordination", [])?;
        if coordination != 1 {
            return Err(format!("coordination rows {coordination}").into());
        }
        if db
            .rows("SELECT 1 FROM agents WHERE id=?", [&a2])?
            .is_empty()
        {
            return Err("agent deleted despite dependent work".into());
        }
        db.execute(
            "UPDATE turns SET status='cancelled',paused=0 WHERE id=?",
            [&turn2],
        )?;
        Ok(())
    })
    .await?;
    app.post(&path, command).await?;
    let db = Inspector::open(root.database())?;
    ensure!(
        !db.rows("SELECT 1 FROM turns WHERE id=?", [&turn])?
            .is_empty(),
        "dependent turn removed"
    );
    ensure!(db.count("coordination")? == 0, "coordination kept");
    Ok(())
}

#[tokio::test]
async fn running_provider_work_must_settle_before_delete_transactional_failure_preserves_agent_and_desktop_for_retry(
) -> Result<()> {
    let model = GatedModel::start().await?;
    model.respond(|_| Answer::Park);
    let root = TestRoot::new()?;
    let mut app = root.start(gated(&model)).await?;
    let agent = new_id();
    let other = new_id();
    for agent in [&agent, &other] {
        app.post_expect(
            "/api/agents",
            json!({"id": agent, "name": "Agent", "model": "fixture", "instructions": "Help"}),
            201,
        )
        .await?;
    }
    let turn = new_id();
    let command = json!({"id": new_id()});
    let path = format!("/api/agents/{agent}/delete");
    let turns = format!("/api/agents/{agent}/turns");
    app.post_expect(&turns, json!({"id": turn, "text": "Hold"}), 202)
        .await?;
    let held = model.parked().await?;
    app.post_expect(&path, command.clone(), 409).await?;
    held.answer(Answer::text("Finished"));
    settle(&app, &turns, &turn, "done").await?;
    app.shutdown().await?;
    let desktop = root
        .database()
        .with_file_name("agent-desktops")
        .join(&agent);
    fs::create_dir_all(&desktop)?;
    fs::write(desktop.join("synthetic"), "saved")?;
    Fixture::open(root.database())?.execute_batch(
        "CREATE TRIGGER fail_delete BEFORE DELETE ON agents BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;",
    )?;
    app.start_stopped(ServerConfig::new()).await?;
    app.post_expect(&path, command.clone(), 500).await?;
    ensure!(desktop.exists(), "desktop removed by a failed delete");
    app.shutdown().await?;
    {
        let retry = Fixture::open(root.database())?;
        ensure!(
            !retry
                .rows("SELECT 1 FROM agents WHERE id=?", [&agent])?
                .is_empty(),
            "agent removed by a failed delete"
        );
        ensure!(
            !retry
                .rows("SELECT 1 FROM turns WHERE id=?", [&turn])?
                .is_empty(),
            "turn removed by a failed delete"
        );
        retry.execute_batch("DROP TRIGGER fail_delete")?;
    }
    app.start_stopped(ServerConfig::new()).await?;
    app.post(&path, command).await?;
    ensure!(!desktop.exists(), "desktop survived the retried delete");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_peer_cannot_delete_owner_agents_deletion_on_owner_refreshes_peer_roster(
) -> Result<()> {
    let issuer = PeerBridge::issuer().await?;
    let peer_bridge = PeerBridge::start().await?;
    let owner_root = TestRoot::new()?;
    let peer_root = TestRoot::new()?;
    let (owner, peer) = minarbot_testkit::server::start_pair(
        &owner_root,
        ServerConfig::new().computer_bridge(issuer.bridge()),
        &peer_root,
        ServerConfig::new().computer_bridge(peer_bridge.bridge()),
    )
    .await?;
    let agent = new_id();
    for id in [agent.clone(), new_id()] {
        owner
            .post_expect(
                "/api/agents",
                json!({"id": id, "name": "Owner", "model": "fixture", "instructions": "Help"}),
                201,
            )
            .await?;
    }
    let code = owner
        .post("/api/pairing-codes", json!({"id": new_id()}))
        .await?;
    peer.post(
        "/api/machines",
        json!({"id": new_id(), "origin": owner.origin(), "code": code["code"]}),
    )
    .await?;
    let token = issuer
        .issued()
        .first()
        .map(|issued| issued.token.clone())
        .ok_or("owner issued no peer token")?;
    let bearer = format!("Bearer {token}");
    ensure!(
        post_with(
            &owner,
            &format!("/api/agents/{agent}/delete"),
            json!({"id": new_id()}),
            &[("Authorization", &bearer)]
        )
        .await?
            == 403,
        "peer token deleted through the owner route"
    );
    ensure!(
        post_with(
            &owner,
            &format!("/api/peer/agents/{agent}/delete"),
            json!({"id": new_id()}),
            &[("Authorization", &bearer)]
        )
        .await?
            == 404,
        "peer delete route exists"
    );
    let roster = |machines: &Value| {
        machines["machines"][0]["agents"]
            .as_array()
            .map(|agents| agents.iter().any(|item| item["id"] == agent.as_str()))
    };
    ensure!(
        roster(&peer.refresh_machines().await?) == Some(true),
        "peer roster missing the created agent"
    );
    owner
        .post(
            &format!("/api/agents/{agent}/delete"),
            json!({"id": new_id()}),
        )
        .await?;
    let machines = peer.refresh_machines().await?;
    ensure!(
        roster(&machines) == Some(false),
        "peer roster kept the deleted agent: {machines}"
    );
    Ok(())
}

fn git(workspace: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[tokio::test]
async fn owned_git_checkpoint_refs_clean_up_durably_without_removing_project_files_failed_cleanup_retries(
) -> Result<()> {
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new()).await?;
    let a = create(&app, "Delete").await?;
    create(&app, "Keep").await?;
    let workspace = root.dir("project")?;
    fs::write(workspace.join("keep.txt"), "Shared project")?;
    git(&workspace, &["init", "--quiet"])?;
    git(&workspace, &["add", "."])?;
    git(
        &workspace,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "--quiet",
            "-m",
            "Synthetic",
        ],
    )?;
    let hash = git(&workspace, &["rev-parse", "HEAD"])?;
    let turn = new_id();
    let reference = format!("refs/minarbot/checkpoints/{turn}");
    git(&workspace, &["update-ref", &reference, &hash])?;
    let directory = workspace.to_string_lossy().into_owned();
    let (a2, turn2, reference2, directory2) = (
        a.clone(),
        turn.clone(),
        reference.clone(),
        directory.clone(),
    );
    seed(&mut app, move |db| {
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES (?,?,'done','done','fixture')",
            [&turn2, &a2],
        )?;
        db.execute(
            "INSERT INTO workspace_checkpoints(turn,agent,directory,ref,hash,state,created) VALUES (?,?,?,?,?,'done',0)",
            [&turn2, &a2, &directory2, &reference2, &hash],
        )?;
        Ok(())
    })
    .await?;
    // Change the recorded directory, so the rows go but the ref unlink fails.
    let missing = root.path().join("missing").to_string_lossy().into_owned();
    let a2 = a.clone();
    seed(&mut app, move |db| {
        db.execute(
            "UPDATE workspace_checkpoints SET directory=? WHERE agent=?",
            [&missing, &a2],
        )?;
        Ok(())
    })
    .await?;
    let path = format!("/api/agents/{a}/delete");
    let command = json!({"id": new_id()});
    app.post_expect(&path, command.clone(), 400).await?;
    let a2 = a.clone();
    seed(&mut app, move |db| {
        if !db
            .rows("SELECT 1 FROM agents WHERE id=?", [&a2])?
            .is_empty()
        {
            return Err("agent row survived".into());
        }
        if db
            .rows(
                "SELECT 1 FROM agent_delete_checkpoints WHERE agent=?",
                [&a2],
            )?
            .is_empty()
        {
            return Err("no pending checkpoint cleanup".into());
        }
        db.execute(
            "UPDATE agent_delete_checkpoints SET directory=? WHERE agent=?",
            [&directory, &a2],
        )?;
        Ok(())
    })
    .await?;
    app.post(&path, command).await?;
    ensure!(workspace.join("keep.txt").exists(), "project file removed");
    ensure!(
        git(
            &workspace,
            &["for-each-ref", "--format=%(refname)", &reference]
        )?
        .is_empty(),
        "checkpoint ref survived"
    );
    ensure!(
        Inspector::open(root.database())?.count("agent_delete_checkpoints")? == 0,
        "cleanup journal kept"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_paired_machine_deletes_specialist_while_shared_machine_is_refused_and_setup_draft_is_isolated(
) -> Result<()> {
    let model = ScriptedModel::start().await?;
    let prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = prompts.clone();
    model.respond(move |request| {
        if let Ok(mut list) = captured.lock() {
            list.push(request.body["messages"].to_string());
        }
        Reply::text("Draft complete.")
    });
    let peer_root = TestRoot::new()?;
    let owner_root = TestRoot::new()?;
    let (peer, owner) = start_pair(
        &peer_root,
        ServerConfig::new().option("machines", json!({"healthIntervalMs": 200})),
        &owner_root,
        ServerConfig::new()
            .model(&model)
            .option("machines", json!({"healthIntervalMs": 200})),
    )
    .await?;
    let agent = create(&owner, "RemoteSpecialist").await?;
    let (owner_on_peer, ..) = pair(&peer, &owner).await?;
    let peer_on_owner = first_machine(&owner).await?;
    let owner_id = owner_on_peer["id"].as_str().ok_or("owner id")?.to_owned();
    let forward = format!("/api/machines/{owner_id}/forward");
    let grant = json!({"id": new_id(), "environmentId": peer_on_owner["id"], "allowed": true});
    call(&owner, "/api/machines/agent-access", Some(grant), 200).await?;
    until_value(
        "shared agent access",
        || async { first_machine(&peer).await },
        |m| m["agentAccess"] == true && m["sameOwner"] != true,
    )
    .await?;
    let del_path = format!("{forward}/agents/{agent}/delete");
    let refused = post_with(&peer, &del_path, json!({"id": new_id()}), &[]).await?;
    ensure!(matches!(refused, 403 | 404), "shared delete: {refused}");
    let code = json!({"id": new_id(), "sameOwner": true});
    let owner_code = call(&owner, "/api/pairing-codes", Some(code), 200).await?;
    let upgrade = json!({"id": new_id(), "environmentId": owner_id, "sameOwner": true, "code": owner_code["code"]});
    call(&peer, "/api/machines", Some(upgrade), 200).await?;
    until_value(
        "owner pairing active",
        || async { first_machine(&peer).await },
        |m| m["sameOwner"] == true && m["agentAccess"] == true,
    )
    .await?;
    let cos_del = format!("{forward}/agents/00000000-0000-4000-8000-000000000005/delete");
    call(&peer, &cos_del, Some(json!({"id": new_id()})), 409).await?;
    let deleted = call(&peer, &del_path, Some(json!({"id": new_id()})), 200).await?;
    ensure!(deleted == json!({"deleted": true}), "deleted: {deleted}");
    until_value(
        "peer roster drops deleted agent",
        || async { first_machine(&peer).await },
        |m| {
            m["agents"]
                .as_array()
                .is_some_and(|l| !l.iter().any(|a| a["id"] == agent.as_str()))
        },
    )
    .await?;
    fs::write(
        owner_root.path().join("AGENTS.md"),
        "LEAKED_HOST_ROUTER_RULE_9ROUTER",
    )?;
    let setup_id = new_id();
    let req = json!({"id": setup_id, "name": "Draft", "model": "fixture", "instructions": "Review Rust pull requests", "setup": true});
    owner.post_expect("/api/agents", req, 201).await?;
    let turns = format!("/api/agents/{setup_id}/turns");
    owner
        .wait_row(&turns, &setup_id, |r| {
            r["status"] == "done" || r["status"] == "failed"
        })
        .await?;
    let joined = prompts.lock().map_err(|_| "prompts lock")?.join("\n");
    ensure!(joined.contains("Keep provider, router, model names, reasoning effort and machine-specific host rules out of the saved instructions"), "setup prompt missing portability rule: {joined}");
    ensure!(
        !joined.contains("LEAKED_HOST_ROUTER_RULE_9ROUTER"),
        "host AGENTS.md leaked: {joined}"
    );
    Ok(())
}
