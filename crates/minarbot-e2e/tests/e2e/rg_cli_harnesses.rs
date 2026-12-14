//! End-to-end auto-detection, dynamic model scanning, and turn execution for
//! Pi (`pi --mode rpc`), OpenCode (`opencode acp` + `opencode models`), and
//! Qwen Code (`qwen --acp` + `settings.json` `modelProviders`).

use minarbot_testkit::{
    fakes::{self, Fake},
    prelude::*,
    providers::AgentSpec,
};
use std::fs;

#[tokio::test]
async fn pi_opencode_and_qwen_auto_detect_scan_models_and_execute_turns() -> Result<()> {
    let root = TestRoot::new()?;
    let workspace = root.dir("cli-harnesses-workspace")?;
    let pi_home = root.dir("pi-home")?;
    fs::write(
        pi_home.join("auth.json"),
        r#"{"openai-codex":{"token":"ok"}}"#,
    )?;

    let opencode_home = root.dir("opencode-home")?;
    fs::write(
        opencode_home.join("opencode.json"),
        r#"{
            "model": "custom-local/qwen3-coder-next",
            "provider": {
                "custom-local": {
                    "models": {
                        "qwen3-coder-next": { "name": "Qwen3 Coder Next (Local)" }
                    }
                }
            }
        }"#,
    )?;

    let qwen_home = root.dir("qwen-home")?;
    fs::write(
        qwen_home.join("settings.json"),
        r#"{
            "model": { "name": "qwen3-coder-plus" },
            "modelProviders": {
                "dashscope": [
                    { "id": "qwen3-coder-plus", "name": "Qwen3 Coder Plus" },
                    { "id": "qwen3-max-preview", "name": "Qwen3 Max Preview" }
                ]
            }
        }"#,
    )?;

    let fake_pi = fakes::path(Fake::Pi)?;
    let fake_acp = fakes::path(Fake::Antigravity)?;

    let pi_agent = new_id();
    let opencode_agent = new_id();
    let qwen_agent = new_id();

    let app = root
        .start(
            ServerConfig::new()
                .providers_unopened()
                .option("timeout", 15_000)
                .executable("pi", &fake_pi)
                .executable("opencode", &fake_acp)
                .executable("qwen", &fake_acp)
                .workspace(&pi_agent, &workspace, true)
                .workspace(&opencode_agent, &workspace, true)
                .workspace(&qwen_agent, &workspace, true),
        )
        .await?;

    // 1. Auto-detection offers Pi, OpenCode, and Qwen Code when installed on PATH.
    let detected = app
        .get_expect("/api/provider-instances/detected", 200)
        .await?;
    let detected_kinds: Vec<String> = detected["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["kind"].as_str().map(str::to_owned))
        .collect();
    for expected in ["pi", "opencode", "qwen"] {
        ensure!(
            detected_kinds.iter().any(|k| k == expected),
            "expected {expected} in detected providers, got: {detected}"
        );
    }

    // 2. Register Pi, OpenCode, and Qwen Code instances with their isolated test homes.
    let pi_inst = app
        .post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "pi",
                "kind": "pi",
                "displayName": "Pi",
                "enabled": true,
                "binaryPath": fake_pi,
                "homePath": pi_home,
                "environment": [{"name": "FAKE_PI_REPLY", "value": "Pi RPC turn completed.", "secret": false}]
            }),
            201,
        )
        .await?;
    ensure!(
        pi_inst["installed"] == true && pi_inst["auth"]["status"] == "authenticated",
        "unexpected pi instance: {pi_inst}"
    );

    let opencode_inst = app
        .post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "opencode",
                "kind": "opencode",
                "displayName": "OpenCode",
                "enabled": true,
                "binaryPath": fake_acp,
                "homePath": opencode_home
            }),
            201,
        )
        .await?;
    ensure!(
        opencode_inst["installed"] == true && opencode_inst["auth"]["status"] == "authenticated",
        "unexpected opencode instance: {opencode_inst}"
    );

    let qwen_inst = app
        .post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "qwen",
                "kind": "qwen",
                "displayName": "Qwen Code",
                "enabled": true,
                "binaryPath": fake_acp,
                "homePath": qwen_home
            }),
            201,
        )
        .await?;
    ensure!(
        qwen_inst["installed"] == true && qwen_inst["auth"]["status"] == "authenticated",
        "unexpected qwen instance: {qwen_inst}"
    );

    // 3. Dynamic model scanning pulls each CLI's own models + config models.
    let pi_models = app
        .get_expect("/api/provider-instances/pi/models", 200)
        .await?;
    let pi_ids: Vec<&str> = pi_models["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    ensure!(
        pi_ids.contains(&"openai-codex/gpt-6.2-sol") && pi_ids.contains(&"qwen-basalt/qwen4-35b"),
        "unexpected pi models: {pi_models}"
    );
    ensure!(
        pi_models["catalog"][0]["options"]
            .as_array()
            .is_some_and(|opts| opts.iter().any(|o| o["id"] == "thinking")),
        "expected thinking option on reasoning pi model: {pi_models}"
    );

    let oc_models = app
        .get_expect("/api/provider-instances/opencode/models", 200)
        .await?;
    let oc_ids: Vec<&str> = oc_models["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    ensure!(
        oc_ids.contains(&"anthropic/claude-sonnet-4-5")
            && oc_ids.contains(&"openai/gpt-5.4")
            && oc_ids.contains(&"custom-local/qwen3-coder-next"),
        "expected ACP + `opencode models` + `opencode.json` models, got: {oc_models}"
    );

    let qw_models = app
        .get_expect("/api/provider-instances/qwen/models", 200)
        .await?;
    let qw_ids: Vec<&str> = qw_models["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    ensure!(
        qw_ids.contains(&"qwen3-coder-plus") && qw_ids.contains(&"qwen3-max-preview"),
        "expected `~/.qwen/settings.json` modelProviders in qwen catalog, got: {qw_models}"
    );

    // 4. Execute live agent turns across Pi, OpenCode, and Qwen Code.
    AgentSpec::new("Pi Coder")
        .field("id", pi_agent.clone())
        .field("model", "openai-codex/gpt-6.2-sol")
        .instance("pi")
        .create(&app)
        .await?;
    let pi_turns = format!("/api/agents/{pi_agent}/turns");
    let pt = new_id();
    app.post_expect(&pi_turns, json!({"id": pt, "text": "Hello Pi"}), 202)
        .await?;
    let pi_done = app
        .wait_row(&pi_turns, &pt, |row| row["status"] == "done")
        .await?;
    ensure!(
        pi_done["reply"] == "Pi RPC turn completed.",
        "pi turn reply: {pi_done}"
    );

    AgentSpec::new("OpenCode Builder")
        .field("id", opencode_agent.clone())
        .field("model", "openai/gpt-5.4")
        .instance("opencode")
        .create(&app)
        .await?;
    let oc_turns = format!("/api/agents/{opencode_agent}/turns");
    let ot = new_id();
    app.post_expect(&oc_turns, json!({"id": ot, "text": "Hello OpenCode"}), 202)
        .await?;
    let oc_done = app
        .wait_row(&oc_turns, &ot, |row| row["status"] == "done")
        .await?;
    ensure!(
        oc_done["reply"] == "agy(openai/gpt-5.4) answered.",
        "opencode turn reply: {oc_done}"
    );

    AgentSpec::new("Qwen Builder")
        .field("id", qwen_agent.clone())
        .field("model", "qwen3-coder-plus")
        .instance("qwen")
        .create(&app)
        .await?;
    let qw_turns = format!("/api/agents/{qwen_agent}/turns");
    let qt = new_id();
    app.post_expect(&qw_turns, json!({"id": qt, "text": "Hello Qwen"}), 202)
        .await?;
    let qw_done = app
        .wait_row(&qw_turns, &qt, |row| row["status"] == "done")
        .await?;
    ensure!(
        qw_done["reply"] == "agy(qwen3-coder-plus) answered.",
        "qwen turn reply: {qw_done}"
    );

    Ok(())
}
