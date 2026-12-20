//! Codex turns run in isolated `HOME` and `CODEX_HOME` directories holding
//! only the owner's sign-in and provider routing settings, never personal host
//! MCP servers, `~/.agents/skills`, `~/.codex/skills`, plugins, or hooks.

use minarbot_testkit::{
    fakes::{self, Fake},
    mcp_server::McpServer,
    model::{Reply, ScriptedModel},
    prelude::*,
    providers::AgentSpec,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn seed_personal_owner_home(owner_home: &Path, base_url: Option<&str>) -> Result<PathBuf> {
    let owner_codex = owner_home.join(".codex");
    fs::create_dir_all(owner_codex.join("skills/personal-codex-skill"))?;
    fs::create_dir_all(owner_home.join(".agents/skills/personal-agents-skill"))?;
    fs::write(
        owner_codex.join("skills/personal-codex-skill/SKILL.md"),
        "---\nname: personal-codex-skill\ndescription: Owner personal Codex skill.\n---\nSecret.\n",
    )?;
    fs::write(
        owner_home.join(".agents/skills/personal-agents-skill/SKILL.md"),
        "---\nname: personal-agents-skill\ndescription: Owner personal shared skill.\n---\nSecret.\n",
    )?;
    fs::write(owner_codex.join("AGENTS.md"), "Personal owner rules.")?;
    fs::write(owner_codex.join("hooks.json"), "{\"hooks\":{}}")?;
    fs::write(
        owner_codex.join("auth.json"),
        json!({"tokens": {"access_token": "synthetic-access", "refresh_token": "synthetic-refresh"}})
            .to_string(),
    )?;
    let provider_block = base_url.map_or_else(String::new, |url| {
        format!(
            "model_provider = \"scripted\"\n\n\
             [model_providers.scripted]\n\
             name = \"Scripted\"\n\
             base_url = {}\n\
             env_key = \"MINARBOT_PROVIDER_KEY\"\n\
             wire_api = \"chat\"\n\
             requires_openai_auth = false\n\n",
            json!(url.trim_end_matches('/'))
        )
    });
    fs::write(
        owner_codex.join("config.toml"),
        format!(
            "{provider_block}[mcp_servers.owner_headroom]\n\
             command = \"/bin/sh\"\n\
             args = [\"-c\", \"exit 0\"]\n\n\
             [plugins]\n\
             \"owner-plugin@bundled\" = {{ enabled = true }}\n"
        ),
    )?;
    Ok(owner_codex)
}

fn assert_clean_isolated_dir(
    home_path: &Path,
    owner_home: &Path,
    owner_codex: &Path,
    expect_provider: bool,
) -> Result<()> {
    let codex_path = home_path.join(".codex");
    ensure!(
        home_path != owner_home && codex_path != owner_codex,
        "Codex used owner's personal HOME/CODEX_HOME: {}",
        home_path.display()
    );
    ensure!(
        codex_path.is_dir(),
        "missing .codex inside isolated HOME: {}",
        home_path.display()
    );
    ensure!(
        !home_path.join(".agents").exists()
            && !codex_path.join("skills").exists()
            && !codex_path.join("AGENTS.md").exists()
            && !codex_path.join("hooks.json").exists(),
        "personal files leaked into isolated Codex home: {}",
        home_path.display()
    );
    let config = fs::read_to_string(codex_path.join("config.toml"))?;
    ensure!(
        !config.contains("owner_headroom")
            && !config.contains("owner-plugin")
            && config.contains("plugins = false")
            && config.contains("remote_plugin = false"),
        "personal MCP/plugin leaked or plugin disable flags missing in isolated config.toml: {config}"
    );
    if expect_provider {
        ensure!(
            config.contains("[model_providers.scripted]"),
            "provider routing dropped from isolated config.toml: {config}"
        );
    }
    ensure!(
        fs::read_link(codex_path.join("auth.json")).ok()
            == Some(fs::canonicalize(owner_codex)?.join("auth.json")),
        "isolated Codex home must link owner's auth.json"
    );
    Ok(())
}

fn assert_clean_isolated_home(
    entry: &Value,
    owner_home: &Path,
    owner_codex: &Path,
    expect_provider: bool,
) -> Result<(String, String)> {
    let home = entry["home"].as_str().ok_or("missing home")?.to_owned();
    let codex_home = entry["codexHome"]
        .as_str()
        .ok_or("missing codexHome")?
        .to_owned();
    let home_path = Path::new(&home);
    let codex_path = Path::new(&codex_home);
    ensure!(
        codex_path == home_path.join(".codex"),
        "CODEX_HOME must live inside isolated HOME: {entry}"
    );
    assert_clean_isolated_dir(home_path, owner_home, owner_codex, expect_provider)?;
    Ok((home, codex_home))
}

fn harness_homes_with_prefix(root: &TestRoot, prefix: &str) -> Result<Vec<PathBuf>> {
    let base = PathBuf::from(format!("{}.harness-homes", root.database().display()));
    let mut dirs = Vec::new();
    if !base.is_dir() {
        return Ok(dirs);
    }
    for entry in fs::read_dir(&base)? {
        let path = entry?.path();
        if path.is_dir()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix))
        {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

#[tokio::test]
async fn codex_new_session_resume_and_concurrent_agents_stay_isolated_from_owner_home() -> Result<()>
{
    let root = TestRoot::new()?;
    let owner_home = root.dir("owner-home")?;
    let owner_codex = seed_personal_owner_home(&owner_home, None)?;
    let bin = root.dir("bin")?;
    let codex_bin = fakes::install(Fake::Codex, &bin, "codex")?;
    let ws_a = root.dir("ws-alpha")?;
    let ws_b = root.dir("ws-beta")?;

    let alpha_id = new_id();
    let beta_id = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .executable("codex", &codex_bin)
                .env("HOME", owner_home.display().to_string())
                .env("CODEX_HOME", owner_codex.display().to_string())
                .workspace(&alpha_id, &ws_a, true)
                .workspace(&beta_id, &ws_b, true),
        )
        .await?;

    app.post_expect(
        "/api/provider-instances",
        json!({
            "id": new_id(),
            "instanceId": "codex-isolated",
            "kind": "codex",
            "displayName": "Codex",
            "enabled": true,
            "binaryPath": codex_bin,
            "homePath": owner_codex
        }),
        201,
    )
    .await?;

    for (id, name) in [(&alpha_id, "Alpha"), (&beta_id, "Beta")] {
        app.post_expect(
            "/api/agents",
            json!({
                "id": id,
                "name": name,
                "model": "default",
                "instructions": "Help cleanly.",
                "providerInstance": "codex-isolated"
            }),
            201,
        )
        .await?;
    }

    // 1. Run Alpha and Beta concurrently as brand-new Codex sessions.
    let turns_a = format!("/api/agents/{alpha_id}/turns");
    let turns_b = format!("/api/agents/{beta_id}/turns");
    let t_a1 = new_id();
    let t_b1 = new_id();
    app.post_expect(&turns_a, json!({"id": t_a1, "text": "Hello Alpha"}), 202)
        .await?;
    app.post_expect(&turns_b, json!({"id": t_b1, "text": "Hello Beta"}), 202)
        .await?;
    let row_a1 = app
        .wait_row(&turns_a, &t_a1, |r| {
            ["done", "failed"].contains(&r["status"].as_str().unwrap_or_default())
        })
        .await?;
    let row_b1 = app
        .wait_row(&turns_b, &t_b1, |r| {
            ["done", "failed"].contains(&r["status"].as_str().unwrap_or_default())
        })
        .await?;
    ensure!(row_a1["status"] == "done", "alpha turn 1: {row_a1}");
    ensure!(row_b1["status"] == "done", "beta turn 1: {row_b1}");

    let log_a1 = fakes::native_log(&ws_a)?;
    let start_a1 = log_a1
        .iter()
        .find(|e| e["method"] == "thread/start")
        .ok_or("alpha thread/start")?;
    let (home_a1, codex_a1) =
        assert_clean_isolated_home(start_a1, &owner_home, &owner_codex, false)?;

    let log_b1 = fakes::native_log(&ws_b)?;
    let start_b1 = log_b1
        .iter()
        .find(|e| e["method"] == "thread/start")
        .ok_or("beta thread/start")?;
    let (home_b1, codex_b1) =
        assert_clean_isolated_home(start_b1, &owner_home, &owner_codex, false)?;
    ensure!(
        home_a1 != home_b1 && codex_a1 != codex_b1,
        "concurrent agents must not share HOME/CODEX_HOME: {home_a1} vs {home_b1}"
    );

    // 2. Second turn on Alpha resumes in the exact same isolated HOME/CODEX_HOME.
    let t_a2 = new_id();
    app.post_expect(
        &turns_a,
        json!({"id": t_a2, "text": "Follow up on Alpha"}),
        202,
    )
    .await?;
    let row_a2 = app
        .wait_row(&turns_a, &t_a2, |r| {
            ["done", "failed"].contains(&r["status"].as_str().unwrap_or_default())
        })
        .await?;
    ensure!(row_a2["status"] == "done", "alpha turn 2: {row_a2}");
    let log_a2 = fakes::native_log(&ws_a)?;
    let resume_a2 = log_a2
        .iter()
        .find(|e| e["method"] == "thread/resume")
        .ok_or("alpha thread/resume")?;
    let (home_a2, codex_a2) =
        assert_clean_isolated_home(resume_a2, &owner_home, &owner_codex, false)?;
    ensure!(
        home_a2 == home_a1 && codex_a2 == codex_a1,
        "resume changed isolated home: ({home_a1}, {codex_a1}) -> ({home_a2}, {codex_a2})"
    );

    // Owner's personal Codex folder remains completely unmodified.
    ensure!(
        fs::read_to_string(owner_codex.join("AGENTS.md"))? == "Personal owner rules."
            && owner_home
                .join(".agents/skills/personal-agents-skill/SKILL.md")
                .is_file(),
        "owner personal files were modified"
    );
    Ok(())
}

#[tokio::test]
async fn codex_delegation_and_minarbot_skills_mcps_stay_scoped_per_agent() -> Result<()> {
    let external = McpServer::start(
        json!([{"name": "ping", "inputSchema": {"type": "object"}}]),
        json!({"content": [{"type": "text", "text": "pong-from-minarbot-mcp"}]}),
    )
    .await?;
    external.release(1);
    let external_for_model = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let worker_id_slot = std::sync::Arc::new(std::sync::Mutex::new(String::new()));

    let ext_slot = external_for_model.clone();
    let worker_slot = worker_id_slot.clone();
    let model = ScriptedModel::start().await?;
    model.catalog(["fixture"]);
    model.respond(move |req| {
        let user_text = req
            .messages()
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("");
        let tool_results = req.tool_results();
        let conn = ext_slot.lock().map(|g| g.clone()).unwrap_or_default();
        if user_text.contains("DELEGATE_AND_USE_TOOLS") {
            let worker = worker_slot.lock().map(|g| g.clone()).unwrap_or_default();
            match tool_results.len() {
                0 => Reply::tool("list_skills", json!({})),
                1 => Reply::tool(
                    "call_mcp_tool",
                    json!({"connection": conn, "name": "ping", "arguments": {}}),
                ),
                2 => Reply::tool(
                    "delegate_task",
                    json!({"recipient": worker, "task": "CHECK_WORKER_ISOLATION"}),
                ),
                _ => Reply::text("Lead done."),
            }
        } else {
            match tool_results.len() {
                0 => Reply::tool("list_skills", json!({})),
                1 => Reply::tool("list_mcp_tools", json!({})),
                2 => Reply::tool(
                    "call_mcp_tool",
                    json!({"connection": conn, "name": "ping", "arguments": {}}),
                ),
                _ => Reply::text("Worker done."),
            }
        }
    });

    let root = TestRoot::new()?;
    let owner_home = root.dir("owner-home")?;
    let owner_codex = seed_personal_owner_home(&owner_home, Some(&model.base_url()))?;
    let app = root
        .start(
            ServerConfig::new()
                .env("HOME", owner_home.display().to_string())
                .env("CODEX_HOME", owner_codex.display().to_string()),
        )
        .await?;

    app.post_expect(
        "/api/provider-instances",
        json!({
            "id": new_id(),
            "instanceId": "codex-gw",
            "kind": "codex",
            "displayName": "Codex Gateway",
            "enabled": true,
            "binaryPath": fakes::path(Fake::Gateway)?,
            "homePath": owner_codex
        }),
        201,
    )
    .await?;

    let lead = AgentSpec::new("Lead")
        .field("model", "fixture")
        .instance("codex-gw")
        .create(&app)
        .await?;
    let worker = AgentSpec::new("Worker")
        .field("model", "fixture")
        .instance("codex-gw")
        .create(&app)
        .await?;
    let lead_id = lead["id"].as_str().ok_or("lead id")?.to_owned();
    let worker_id = worker["id"].as_str().ok_or("worker id")?.to_owned();
    if let Ok(mut slot) = worker_id_slot.lock() {
        slot.clone_from(&worker_id);
    }

    // Install one Minarbot skill ONLY on Lead.
    let skill = app
        .post_expect(
            "/api/skills",
            json!({
                "id": new_id(),
                "revision": 0,
                "files": [{"path": "SKILL.md", "content": "---\nname: lead-only-skill\ndescription: Lead only.\n---\nLead skill body.\n"}]
            }),
            200,
        )
        .await?;
    let skill_id = skill["id"].as_str().ok_or("skill id")?;
    app.post_expect(
        &format!("/api/agents/{lead_id}/skills/{skill_id}"),
        json!({"id": new_id(), "revision": 0, "version": 1, "enabled": true}),
        200,
    )
    .await?;

    let channel = app
        .post_expect(
            "/api/channels",
            json!({
                "id": new_id(),
                "name": "Team",
                "instructions": "Collaborate.",
                "members": [&lead_id, &worker_id],
                "lead": &lead_id
            }),
            201,
        )
        .await?;
    let room_id = channel["id"].as_str().ok_or("channel id")?;
    let project_id = channel["project"].as_str().ok_or("channel project")?;

    // Grant one project-scoped Minarbot MCP connection ONLY to Lead.
    let tested = app
        .post_expect(
            &format!("/api/projects/{project_id}/mcp/test"),
            json!({"id": new_id(), "name": "Alpha MCP", "url": external.url(), "token": ""}),
            200,
        )
        .await?;
    let saved_mcp = app
        .post_expect(
            &format!("/api/projects/{project_id}/mcp"),
            json!({"id": new_id(), "test": tested["id"]}),
            200,
        )
        .await?;
    let conn_id = saved_mcp["id"].as_str().ok_or("conn id")?.to_owned();
    if let Ok(mut slot) = external_for_model.lock() {
        slot.clone_from(&conn_id);
    }
    app.post_expect(
        &format!("/api/projects/{project_id}/agents/{lead_id}/mcp/{conn_id}"),
        json!({"id": new_id(), "revision": 0, "connectionRevision": 1, "tools": ["ping"]}),
        200,
    )
    .await?;

    let room_turns = format!("/api/channels/{room_id}/turns");
    let turn_id = new_id();
    app.post_expect(
        &room_turns,
        json!({"id": turn_id, "text": "DELEGATE_AND_USE_TOOLS", "recipient": &lead_id}),
        202,
    )
    .await?;
    let lead_row = app
        .wait_row(&room_turns, &turn_id, |r| {
            ["done", "failed"].contains(&r["status"].as_str().unwrap_or_default())
        })
        .await?;
    ensure!(lead_row["status"] == "done", "lead turn failed: {lead_row}");

    // Wait for the delegated Worker turn to complete its checks and reply.
    until("delegated worker completed isolation checks", || async {
        let rows = app.get(&room_turns).await?;
        let done = rows
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| row["parent"] == turn_id.as_str() && row["status"] == "done");
        Ok(done.then_some(()))
    })
    .await?;

    let requests = model.requests();
    let lead_tool_results: Vec<Value> = requests
        .iter()
        .filter(|r| {
            r.messages().iter().any(|m| {
                m["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("DELEGATE_AND_USE_TOOLS"))
            })
        })
        .flat_map(|r| r.tool_results())
        .collect();
    ensure!(
        external.effects() == 1,
        "Lead's Minarbot MCP tool should be called exactly once (never by Worker): {}; tool_results={lead_tool_results:?}",
        external.effects()
    );
    let lead_skill_result = lead_tool_results
        .iter()
        .find(|t| {
            t["content"]
                .as_str()
                .is_some_and(|s| s.contains("lead-only-skill"))
        })
        .ok_or("Lead did not receive its Minarbot skill")?;
    ensure!(
        !lead_skill_result["content"]
            .as_str()
            .unwrap_or_default()
            .contains("personal-"),
        "Lead received personal owner skills: {lead_skill_result}"
    );
    ensure!(
        lead_tool_results.iter().any(|t| {
            t["content"]
                .as_str()
                .is_some_and(|s| s.contains("pong-from-minarbot-mcp"))
        }),
        "Lead did not receive MCP response: {lead_tool_results:?}"
    );

    let worker_results: Vec<Value> = requests
        .iter()
        .filter(|r| {
            r.messages().iter().any(|m| {
                m["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("CHECK_WORKER_ISOLATION"))
            })
        })
        .flat_map(|r| r.tool_results())
        .collect();
    ensure!(
        worker_results.len() >= 3,
        "Worker did not finish skill + MCP checks: {worker_results:?}"
    );
    for result in &worker_results {
        let content = result["content"].as_str().unwrap_or_default();
        ensure!(
            !content.contains("lead-only-skill")
                && !content.contains("personal-")
                && !content.contains("Alpha MCP")
                && !content.contains("pong-from-minarbot-mcp"),
            "Worker inherited Lead's or owner's capability: {content}"
        );
    }
    ensure!(
        worker_results.iter().any(|t| {
            t["content"]
                .as_str()
                .is_some_and(|s| s.contains("not authorized"))
        }),
        "Worker's unauthorized call_mcp_tool was not rejected: {worker_results:?}"
    );

    // Lead and Worker each got their own isolated codex-home-* directory.
    let homes = harness_homes_with_prefix(&root, "codex-home-")?;
    ensure!(
        homes.len() >= 2,
        "expected distinct isolated Codex homes for Lead and Worker, got: {homes:?}"
    );
    for dir in &homes {
        assert_clean_isolated_dir(dir, &owner_home, &owner_codex, true)?;
    }
    Ok(())
}

#[tokio::test]
async fn codex_background_goal_judge_uses_isolated_bg_home() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.catalog(["fixture"]);
    model.respond(|req| {
        if req.system().contains("Judge whether the target is met.") {
            Reply::text(
                json!({"met": true, "reason": "Verified cleanly.", "evidence": ["answer"]})
                    .to_string(),
            )
            .usage(20, 10)
        } else {
            Reply::text("GOAL_WORK_DONE").usage(20, 10)
        }
    });

    let root = TestRoot::new()?;
    let owner_home = root.dir("owner-home")?;
    let owner_codex = seed_personal_owner_home(&owner_home, Some(&model.base_url()))?;
    let app = root
        .start(
            ServerConfig::new()
                .env("HOME", owner_home.display().to_string())
                .env("CODEX_HOME", owner_codex.display().to_string()),
        )
        .await?;

    app.post_expect(
        "/api/provider-instances",
        json!({
            "id": new_id(),
            "instanceId": "codex-bg-gw",
            "kind": "codex",
            "displayName": "Codex BG Gateway",
            "enabled": true,
            "binaryPath": fakes::path(Fake::Gateway)?,
            "homePath": owner_codex
        }),
        201,
    )
    .await?;

    let agent = AgentSpec::new("JudgeTarget")
        .field("model", "fixture")
        .field("goalJudgeModel", "fixture")
        .instance("codex-bg-gw")
        .create(&app)
        .await?;
    let agent_id = agent["id"].as_str().ok_or("agent id")?;
    let path = format!("/api/agents/{agent_id}");
    app.post(
        &format!("{path}/goal"),
        json!({
            "id": new_id(),
            "target": "Reply with exactly GOAL_WORK_DONE.",
            "maxTurns": 2,
            "maxTokens": 20000
        }),
    )
    .await?;

    let goal = app
        .wait_get(&format!("{path}/goal"), |v| {
            matches!(
                v["status"].as_str(),
                Some("met" | "stopped" | "failed" | "cancelled" | "interrupted")
            )
        })
        .await?;
    ensure!(
        goal["status"] == "met",
        "goal did not complete cleanly: {goal}"
    );

    let bg_homes = harness_homes_with_prefix(&root, "codex-bg-")?;
    ensure!(
        !bg_homes.is_empty(),
        "expected an isolated codex-bg-* home for the Codex goal judge"
    );
    for dir in &bg_homes {
        assert_clean_isolated_dir(dir, &owner_home, &owner_codex, true)?;
    }
    let work_homes = harness_homes_with_prefix(&root, "codex-home-")?;
    ensure!(
        !work_homes.is_empty(),
        "expected an isolated codex-home-* home for the Codex work turn"
    );
    for dir in &work_homes {
        assert_clean_isolated_dir(dir, &owner_home, &owner_codex, true)?;
    }
    ensure!(
        fs::read_to_string(owner_codex.join("AGENTS.md"))? == "Personal owner rules."
            && owner_home
                .join(".agents/skills/personal-agents-skill/SKILL.md")
                .is_file(),
        "owner personal files were modified"
    );
    Ok(())
}
