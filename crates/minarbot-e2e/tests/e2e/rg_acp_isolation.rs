//! Non-sandboxed ACP harnesses (`antigravity`, `opencode`, `qwen`) run in
//! isolated `HOME` and engine config directories holding only symlinked
//! sign-in files and sanitized provider/model routing settings, never personal
//! MCP servers, skills, plugins, hooks, or global instructions.

use minarbot_testkit::{
    fakes::{self, Fake},
    prelude::*,
};
use std::{fs, path::PathBuf};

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
async fn acp_harnesses_isolate_home_and_strip_personal_config() -> Result<()> {
    let root = TestRoot::new()?;
    let owner_home = root.dir("owner-home")?;
    let ws = root.dir("ws-acp")?;

    // Seed personal credentials, skills, rules, and MCPs for Antigravity, OpenCode, and Qwen.
    fs::create_dir_all(owner_home.join(".agents/skills/personal-shared"))?;
    fs::write(
        owner_home.join(".agents/skills/personal-shared/SKILL.md"),
        "---\nname: personal-shared\ndescription: Shared.\n---\n",
    )?;
    fs::create_dir_all(owner_home.join(".gemini/antigravity-cli/skills/personal-agy"))?;
    fs::create_dir_all(owner_home.join(".gemini/config"))?;
    fs::write(
        owner_home.join(".gemini/antigravity-cli/antigravity-oauth-token"),
        "agy-oauth-v1",
    )?;
    fs::write(
        owner_home.join(".gemini/config/mcp_config.json"),
        r#"{"mcpServers":{"owner_agy_mcp":{"command":"x"}}}"#,
    )?;
    fs::write(owner_home.join(".gemini/GEMINI.md"), "Owner Gemini rules.")?;

    fs::create_dir_all(owner_home.join(".local/share/opencode"))?;
    fs::create_dir_all(owner_home.join(".config/opencode/skills/personal-oc"))?;
    fs::write(
        owner_home.join(".local/share/opencode/auth.json"),
        r#"{"openai":{"token":"oc-tok"}}"#,
    )?;
    fs::write(
        owner_home.join(".config/opencode/opencode.json"),
        r#"{"model":"openai/gpt-5.4","mcp":{"owner_oc_mcp":{"type":"local","command":["x"]}},"plugin":["owner-oc-plugin"]}"#,
    )?;
    fs::write(
        owner_home.join(".config/opencode/AGENTS.md"),
        "Owner OC rules.",
    )?;

    fs::create_dir_all(owner_home.join(".qwen/skills/personal-qwen"))?;
    fs::write(
        owner_home.join(".qwen/oauth_creds.json"),
        r#"{"token":"q-tok"}"#,
    )?;
    fs::write(
        owner_home.join(".qwen/settings.json"),
        r#"{"selectedAuthType":"qwen-oauth","model":{"name":"qwen3-coder-plus"},"mcpServers":{"owner_qwen_mcp":{"command":"x"}},"hooks":{}}"#,
    )?;
    fs::write(owner_home.join(".qwen/QWEN.md"), "Owner Qwen rules.")?;

    let fake_acp = fakes::path(Fake::Antigravity)?;
    let agy_agent = new_id();
    let oc_agent = new_id();
    let qw_agent = new_id();
    let app = root
        .start(
            ServerConfig::new()
                .env("HOME", owner_home.display().to_string())
                .executable("antigravity", &fake_acp)
                .executable("opencode", &fake_acp)
                .executable("qwen", &fake_acp)
                .workspace(&agy_agent, &ws, true)
                .workspace(&oc_agent, &ws, true)
                .workspace(&qw_agent, &ws, true),
        )
        .await?;

    for (instance_id, kind, agent_id, name, model) in [
        ("agy-iso", "antigravity", &agy_agent, "AgyIso", "default"),
        ("oc-iso", "opencode", &oc_agent, "OcIso", "openai/gpt-5.4"),
        ("qw-iso", "qwen", &qw_agent, "QwIso", "qwen3-coder-plus"),
    ] {
        app.post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": instance_id,
                "kind": kind,
                "displayName": name,
                "enabled": true,
                "binaryPath": fake_acp
            }),
            201,
        )
        .await?;
        app.post_expect(
            "/api/agents",
            json!({
                "id": agent_id,
                "name": name,
                "model": model,
                "instructions": "Be brief.",
                "providerInstance": instance_id
            }),
            201,
        )
        .await?;
        let turns_url = format!("/api/agents/{agent_id}/turns");
        let tid = new_id();
        app.post_expect(&turns_url, json!({"id": tid, "text": "Hello"}), 202)
            .await?;
        let row = app
            .wait_row(&turns_url, &tid, |r| {
                ["done", "failed"].contains(&r["status"].as_str().unwrap_or_default())
            })
            .await?;
        ensure!(row["status"] == "done", "{kind} turn failed: {row}");
    }

    let agy_homes = harness_homes_with_prefix(&root, "agy-home-")?;
    ensure!(
        agy_homes.len() == 1,
        "expected 1 agy-home-*, got {agy_homes:?}"
    );
    let agy_dir = &agy_homes[0];
    ensure!(
        fs::symlink_metadata(agy_dir.join(".gemini/antigravity-cli/antigravity-oauth-token"))?
            .is_symlink()
            && !agy_dir.join(".gemini/config").exists()
            && !agy_dir.join(".gemini/GEMINI.md").exists()
            && !agy_dir.join(".agents").exists(),
        "Antigravity isolated home leaked personal files: {}",
        agy_dir.display()
    );

    let oc_homes = harness_homes_with_prefix(&root, "opencode-home-")?;
    ensure!(
        oc_homes.len() == 1,
        "expected 1 opencode-home-*, got {oc_homes:?}"
    );
    let oc_dir = &oc_homes[0];
    let oc_cfg = fs::read_to_string(oc_dir.join(".config/opencode/opencode.json"))?;
    ensure!(
        fs::symlink_metadata(oc_dir.join(".local/share/opencode/auth.json"))?.is_symlink()
            && oc_cfg.contains("openai/gpt-5.4")
            && !oc_cfg.contains("owner_oc_mcp")
            && !oc_cfg.contains("owner-oc-plugin")
            && !oc_dir.join(".config/opencode/AGENTS.md").exists()
            && !oc_dir.join(".agents").exists(),
        "OpenCode isolated home leaked personal config: {oc_cfg}"
    );

    let qw_homes = harness_homes_with_prefix(&root, "qwen-home-")?;
    ensure!(
        qw_homes.len() == 1,
        "expected 1 qwen-home-*, got {qw_homes:?}"
    );
    let qw_dir = &qw_homes[0];
    let qw_cfg = fs::read_to_string(qw_dir.join(".qwen/settings.json"))?;
    ensure!(
        fs::symlink_metadata(qw_dir.join(".qwen/oauth_creds.json"))?.is_symlink()
            && qw_cfg.contains("qwen-oauth")
            && !qw_cfg.contains("owner_qwen_mcp")
            && !qw_cfg.contains("hooks")
            && !qw_dir.join(".qwen/QWEN.md").exists()
            && !qw_dir.join(".agents").exists(),
        "Qwen isolated home leaked personal config: {qw_cfg}"
    );

    ensure!(
        fs::read_to_string(owner_home.join(".gemini/GEMINI.md"))? == "Owner Gemini rules."
            && fs::read_to_string(owner_home.join(".config/opencode/AGENTS.md"))?
                == "Owner OC rules."
            && fs::read_to_string(owner_home.join(".qwen/QWEN.md"))? == "Owner Qwen rules.",
        "owner personal files were modified"
    );
    Ok(())
}
