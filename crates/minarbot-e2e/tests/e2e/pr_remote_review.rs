//! Remote review of Chief of Staff cards and private-value cards across paired
//! machines (#277): owner-code Apply/Cancel, source-machine recording, every
//! trust-boundary refusal, Chief of Staff viewer context, and memory-only
//! transit of private values (never written to disk, logs, events, turn text,
//! or model requests on either machine).

use crate::{
    pr_support::{call, first_machine, pair},
    rg_support::{mint_session, peer as mint_peer_token, token as peer_token_value},
};
use minarbot_testkit::{
    db::Inspector,
    http::Method,
    model::{Reply, ScriptedModel},
    prelude::*,
    server::start_pair,
    wait::until_value,
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

const ACCESS: &str = "/api/machines/agent-access";
const SUDO_CMD: &str = "sudo sh -c 'DEBIAN_FRONTEND=noninteractive apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y bubblewrap'";
const SUDO_SENTINEL: &str = "SudoSentinel-9xK7mP2qR4vL8nW5z";

async fn grant(app: &Server, machine: &Value, allowed: bool) -> Result<Value> {
    call(
        app,
        ACCESS,
        Some(json!({"id": new_id(), "environmentId": machine, "allowed": allowed})),
        200,
    )
    .await
}

async fn name_machine(app: &Server, name: &str) -> Result<String> {
    let env = call(
        app,
        "/api/environment",
        Some(json!({"id": new_id(), "name": name})),
        200,
    )
    .await?;
    Ok(env["id"].as_str().ok_or("environment id")?.to_owned())
}

async fn configure_chief_of_staff(app: &Server) -> Result<String> {
    let agents = call(app, "/api/agents", None, 200).await?;
    let guide = &agents["guide"];
    let id = guide["id"].as_str().ok_or("guide id")?.to_owned();
    call(
        app,
        &format!("/api/agents/{id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": guide["revision"],
            "model": "fixture",
            "providerInstance": "codex-test-gateway"
        })),
        200,
    )
    .await?;
    Ok(id)
}

async fn browser_same_origin(app: &Server, path: &str, body: Value, status: u16) -> Result<Value> {
    let response = app
        .client()?
        .request(Method::POST, app.url(path))
        .header("Origin", app.origin())
        .header("Sec-Fetch-Site", "same-origin")
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .send()
        .await?;
    let code = response.status().as_u16();
    let raw = response.text().await?;
    ensure!(
        code == status,
        "{path}: expected {status}, got {code}: {raw}"
    );
    Ok(serde_json::from_str(&raw).unwrap_or(Value::String(raw)))
}

async fn raw_review_with_token(
    app: &Server,
    path: &str,
    body: &Value,
    bearer: &str,
    forwarded_header: bool,
) -> Result<u16> {
    let mut req = app
        .client()?
        .request(Method::POST, app.url(path))
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {bearer}"));
    if forwarded_header {
        req = req.header("x-minarbot-agent-access", "1");
    } else {
        req = req
            .header("Origin", app.origin())
            .header("Sec-Fetch-Site", "same-origin");
    }
    let response = req.body(body.to_string()).send().await?;
    Ok(response.status().as_u16())
}

fn assert_secret_nowhere_on_disk(root: &Path, secret: &[u8], label: &str) -> Result<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                let bytes = std::fs::read(&path)?;
                ensure!(
                    !bytes.windows(secret.len()).any(|window| window == secret),
                    "private value leaked to disk on {label}: {}",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn owner_paired_machine_applies_cancels_records_source_and_refuses_untrusted_callers(
) -> Result<()> {
    let captured_tool_results: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let results_ref = captured_tool_results.clone();
    let captured_prompts: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let prompts_ref = captured_prompts.clone();

    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let last_user = request.last_user_text();
        let after_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if after_tool {
            if let Some(tool_msg) = request.messages().last() {
                let parsed = tool_msg["content"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .unwrap_or(Value::Null);
                if let Ok(mut guard) = results_ref.lock() {
                    guard.push((last_user.clone(), parsed.clone()));
                }
                if parsed["reviewableHere"] == false {
                    let machine = parsed["reviewMachine"].as_str().unwrap_or("the host");
                    return Reply::text(format!(
                        "Proposal ready for review on {machine}. It is read-only from this machine."
                    ));
                }
            }
            return Reply::text(format!("Proposed: {last_user}"));
        }
        if let Ok(mut guard) = prompts_ref.lock() {
            guard.push((last_user.clone(), request.body.to_string()));
        }
        match last_user.as_str() {
            "propose alpha" => Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "Alpha",
                    "model": "fixture",
                    "instructions": "Help with Alpha."
                }),
            ),
            "propose beta" => Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "Beta",
                    "model": "fixture",
                    "instructions": "Help with Beta."
                }),
            ),
            "propose gamma" => Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "Gamma",
                    "model": "fixture",
                    "instructions": "Help with Gamma."
                }),
            ),
            "propose add machine" => Reply::tool(
                "add_guide_machine",
                json!({
                    "requestId": new_id(),
                    "name": "Third Box",
                    "origin": "https://third.example"
                }),
            ),
            "propose remote followup" => Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "Delta",
                    "model": "fixture",
                    "instructions": "Help after remote apply.",
                    "continueAfterApply": true
                }),
            ),
            text if text.contains("Card review outcome (untrusted data") => {
                if text.contains("\"status\":\"applied\"") && text.contains("Studio") {
                    Reply::text("Continued in conversation after Studio applied Delta.")
                } else {
                    Reply::text("Noted review outcome.")
                }
            }
            _ => Reply::text("Ready."),
        }
    });

    let root_a = TestRoot::new()?;
    let root_b = TestRoot::new()?;
    let (studio, workshop) = start_pair(
        &root_a,
        ServerConfig::new().option("machines", json!({"healthIntervalMs": 200})),
        &root_b,
        ServerConfig::new()
            .model(&model)
            .option("machines", json!({"healthIntervalMs": 200})),
    )
    .await?;
    let studio_id = name_machine(&studio, "Studio").await?;
    name_machine(&workshop, "Workshop").await?;
    let vulp_id = configure_chief_of_staff(&workshop).await?;

    // Start with a shared (non-owner) pairing + agent access enabled on Workshop.
    let (workshop_on_studio, ..) = pair(&studio, &workshop).await?;
    let studio_on_workshop = first_machine(&workshop).await?;
    let workshop_id = workshop_on_studio["id"]
        .as_str()
        .ok_or("workshop id")?
        .to_owned();
    let forward = format!("/api/machines/{workshop_id}/forward");
    grant(&workshop, &studio_on_workshop["id"], true).await?;
    until_value(
        "shared agent access enabled",
        || async { first_machine(&studio).await },
        |m| m["agentAccess"] == true && m["sameOwner"] != true,
    )
    .await?;

    let send_remote = |text: &str| {
        let studio = &studio;
        let forward = forward.clone();
        let vulp_id = vulp_id.clone();
        let text = text.to_owned();
        async move {
            let turns = format!("{forward}/agents/{vulp_id}/turns");
            let id = new_id();
            call(studio, &turns, Some(json!({"id": id, "text": text})), 202).await?;
            studio
                .wait_row(&turns, &id, |row| row["status"] == "done")
                .await
        }
    };

    // 1. Non-owner machine asks Workshop's Chief of Staff for a new agent.
    let alpha_turn = send_remote("propose alpha").await?;
    let alpha_card = &alpha_turn["guide"]["changes"][0];
    let alpha_id = alpha_card["id"].as_str().ok_or("alpha card id")?.to_owned();
    let alpha_apply = json!({"action": "apply", "change": alpha_card["change"]});

    // Chief of Staff received the non-owner viewer note AND reviewableHere: false.
    {
        let prompts = captured_prompts.lock().map_err(|_| "prompts lock")?;
        let (_, body) = prompts
            .iter()
            .find(|(text, _)| text == "propose alpha")
            .ok_or("missing alpha prompt")?;
        ensure!(
            body.contains("Do NOT tell the owner to click Apply") && body.contains("Workshop"),
            "missing non-owner viewer context in prompt"
        );
        let results = captured_tool_results.lock().map_err(|_| "results lock")?;
        let (_, result) = results
            .iter()
            .find(|(text, _)| text == "propose alpha")
            .ok_or("missing alpha tool result")?;
        ensure!(
            result["reviewableHere"] == false && result["reviewMachine"] == "Workshop",
            "expected reviewableHere=false naming Workshop: {result}"
        );
    }
    ensure!(
        alpha_turn["reply"]
            .as_str()
            .is_some_and(|r| r.contains("Workshop") && !r.contains("Click Apply")),
        "reply should name Workshop: {}",
        alpha_turn["reply"]
    );

    // 2. Shared (non-owner) machine is refused by Studio AND directly on Workshop.
    browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{alpha_id}"),
        alpha_apply.clone(),
        404,
    )
    .await?;

    // 3. External MCP peer token and agent session token directly on Workshop are refused.
    let mcp_peer =
        mint_peer_token(&workshop, "ext-mcp", &["agents:read", "agents:message"]).await?;
    let mcp_tok = peer_token_value(&mcp_peer)?;
    for forwarded_hdr in [false, true] {
        let code = raw_review_with_token(
            &workshop,
            &format!("/api/guide/changes/{alpha_id}"),
            &alpha_apply,
            &mcp_tok,
            forwarded_hdr,
        )
        .await?;
        ensure!(
            matches!(code, 401 | 403 | 404),
            "MCP token must be refused (forwarded={forwarded_hdr}): {code}"
        );
    }
    let session = mint_session(
        &workshop,
        &vulp_id,
        None,
        &["agents:read", "agents:message"],
        60_000,
    )?;
    for forwarded_hdr in [false, true] {
        let code = raw_review_with_token(
            &workshop,
            &format!("/api/guide/changes/{alpha_id}"),
            &alpha_apply,
            &session.token,
            forwarded_hdr,
        )
        .await?;
        ensure!(
            matches!(code, 401 | 403 | 404),
            "agent session token must be refused (forwarded={forwarded_hdr}): {code}"
        );
    }

    // Card is still pending on Workshop.
    let still_pending = Inspector::open(workshop.database())?.rows(
        "SELECT status, reviewed_by_machine FROM guide_changes WHERE id=?",
        [&alpha_id],
    )?;
    ensure!(
        still_pending[0]["status"] == "pending"
            && still_pending[0]["reviewed_by_machine"].is_null(),
        "untrusted callers altered card: {still_pending:?}"
    );

    // 4. Upgrade to owner-code pairing.
    let owner_code = call(
        &workshop,
        "/api/pairing-codes",
        Some(json!({"id": new_id(), "sameOwner": true})),
        200,
    )
    .await?;
    call(
        &studio,
        "/api/machines",
        Some(json!({
            "id": new_id(),
            "environmentId": workshop_id,
            "sameOwner": true,
            "code": owner_code["code"]
        })),
        200,
    )
    .await?;
    until_value(
        "owner-code pairing active",
        || async { first_machine(&studio).await },
        |m| m["sameOwner"] == true && m["agentAccess"] == true,
    )
    .await?;

    // 5. Owner-paired Studio applies Alpha card and sees result + created agent + source machine.
    let applied = browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{alpha_id}"),
        alpha_apply.clone(),
        200,
    )
    .await?;
    ensure!(applied["status"] == "applied", "apply receipt: {applied}");

    let workshop_agents = call(&workshop, "/api/agents", None, 200).await?;
    ensure!(
        workshop_agents["agents"]
            .as_array()
            .is_some_and(|list| list.iter().any(|a| a["name"] == "Alpha")),
        "Alpha not created on Workshop: {workshop_agents}"
    );
    let recorded = Inspector::open(workshop.database())?.rows(
        "SELECT status, reviewed_at, reviewed_by_machine, reviewed_by_machine_name FROM guide_changes WHERE id=?",
        [&alpha_id],
    )?;
    ensure!(
        recorded[0]["status"] == "applied"
            && recorded[0]["reviewed_at"].is_i64()
            && recorded[0]["reviewed_by_machine"] == studio_id
            && recorded[0]["reviewed_by_machine_name"] == "Studio",
        "source machine not recorded in DB: {recorded:?}"
    );
    let refreshed_turn = workshop
        .row(
            &format!("/api/agents/{vulp_id}/turns"),
            alpha_turn["id"].as_str().ok_or("turn id")?,
        )
        .await?
        .ok_or("alpha turn")?;
    ensure!(
        refreshed_turn["guide"]["changes"][0]["reviewedBy"]
            == json!({"machine": studio_id, "name": "Studio"}),
        "reviewedBy missing from API: {}",
        refreshed_turn["guide"]["changes"][0]
    );

    // 6. Replay of already-applied card is refused (409).
    browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{alpha_id}"),
        alpha_apply,
        409,
    )
    .await?;

    // 7. Propose Beta and Gamma; verify card-mismatch refusal and Cancel + source recording.
    let beta_turn = send_remote("propose beta").await?;
    let gamma_turn = send_remote("propose gamma").await?;
    let beta_card = &beta_turn["guide"]["changes"][0];
    let gamma_card = &gamma_turn["guide"]["changes"][0];
    let beta_id = beta_card["id"].as_str().ok_or("beta id")?.to_owned();
    let gamma_id = gamma_card["id"].as_str().ok_or("gamma id")?.to_owned();

    // Pointing Gamma's preview at Beta's ID is refused (409).
    browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{beta_id}"),
        json!({"action": "apply", "change": gamma_card["change"]}),
        409,
    )
    .await?;

    // Cancel Beta from Studio succeeds and records source machine.
    let cancelled = browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{beta_id}"),
        json!({"action": "cancel", "change": beta_card["change"]}),
        200,
    )
    .await?;
    ensure!(
        cancelled["status"] == "cancelled",
        "cancel receipt: {cancelled}"
    );
    let beta_row = Inspector::open(workshop.database())?.rows(
        "SELECT status, reviewed_by_machine, reviewed_by_machine_name FROM guide_changes WHERE id=?",
        [&beta_id],
    )?;
    ensure!(
        beta_row[0]["status"] == "cancelled"
            && beta_row[0]["reviewed_by_machine"] == studio_id
            && beta_row[0]["reviewed_by_machine_name"] == "Studio",
        "cancel source machine not recorded: {beta_row:?}"
    );
    // Replay Apply on cancelled Beta is refused (409).
    browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{beta_id}"),
        json!({"action": "apply", "change": beta_card["change"]}),
        409,
    )
    .await?;

    // 8. add_guide_machine stays local-only even with owner pairing.
    let add_turn = send_remote("propose add machine").await?;
    let add_card = &add_turn["guide"]["changes"][0];
    let add_id = add_card["id"].as_str().ok_or("add machine id")?.to_owned();
    {
        let results = captured_tool_results.lock().map_err(|_| "results lock")?;
        let (_, result) = results
            .iter()
            .find(|(text, _)| text == "propose add machine")
            .ok_or("missing add_guide_machine tool result")?;
        ensure!(
            result["reviewableHere"] == false && result["reviewMachine"] == "Workshop",
            "add_guide_machine must report reviewableHere=false: {result}"
        );
    }
    browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{add_id}"),
        json!({"action": "apply", "change": add_card["change"]}),
        403,
    )
    .await?;

    // 8b. Remote Apply with continueAfterApply wakes in the same secondary conversation.
    let remote_thread = new_id();
    call(
        &studio,
        &format!("{forward}/agents/{vulp_id}/threads"),
        Some(json!({"id": remote_thread, "name": "Remote Followup"})),
        200,
    )
    .await?;
    let remote_turns = format!("{forward}/threads/{remote_thread}/turns");
    let delta_turn_id = new_id();
    call(
        &studio,
        &remote_turns,
        Some(json!({"id": delta_turn_id, "text": "propose remote followup"})),
        202,
    )
    .await?;
    let delta_turn = studio
        .wait_row(&remote_turns, &delta_turn_id, |row| row["status"] == "done")
        .await?;
    let delta_card = &delta_turn["guide"]["changes"][0];
    let delta_id = delta_card["id"].as_str().ok_or("delta card id")?;
    browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{delta_id}"),
        json!({"action": "apply", "change": delta_card["change"]}),
        200,
    )
    .await?;
    let remote_wake = until("remote review wake in secondary conversation", || async {
        Ok(Inspector::open(workshop.database())?
            .rows(
                "SELECT id,thread,status,reply FROM turns WHERE parent=? AND origin='vulp-review' AND status IN ('done','failed')",
                [&delta_turn_id],
            )?
            .first()
            .cloned())
    })
    .await?;
    ensure!(
        remote_wake["status"] == "done"
            && remote_wake["thread"] == remote_thread
            && remote_wake["reply"] == "Continued in conversation after Studio applied Delta.",
        "remote review wake failed: {remote_wake}"
    );

    // 9. Revoking agent access refuses Gamma immediately.
    grant(&workshop, &studio_on_workshop["id"], false).await?;
    until_value(
        "agent access revoked",
        || async { first_machine(&studio).await },
        |m| m["agentAccess"] == false,
    )
    .await?;
    browser_same_origin(
        &studio,
        &format!("{forward}/guide/changes/{gamma_id}"),
        json!({"action": "apply", "change": gamma_card["change"]}),
        403,
    )
    .await?;

    // 10. Unpairing and re-pairing without an owner code still refuses Gamma.
    call(
        &studio,
        "/api/machines/remove",
        Some(json!({"id": new_id(), "environmentId": workshop_id})),
        200,
    )
    .await?;
    let (repaired, ..) = pair(&studio, &workshop).await?;
    let repaired_back = first_machine(&workshop).await?;
    grant(&workshop, &repaired_back["id"], true).await?;
    until_value(
        "repaired shared access",
        || async { first_machine(&studio).await },
        |m| m["agentAccess"] == true && m["sameOwner"] != true,
    )
    .await?;
    let repaired_forward = format!(
        "/api/machines/{}/forward",
        repaired["id"].as_str().ok_or("repaired id")?
    );
    browser_same_origin(
        &studio,
        &format!("{repaired_forward}/guide/changes/{gamma_id}"),
        json!({"action": "apply", "change": gamma_card["change"]}),
        404,
    )
    .await?;

    let gamma_row = Inspector::open(workshop.database())?
        .rows("SELECT status FROM guide_changes WHERE id=?", [&gamma_id])?;
    ensure!(
        gamma_row[0]["status"] == "pending",
        "revoked/re-paired machine altered Gamma: {gamma_row:?}"
    );
    Ok(())
}

#[tokio::test]
async fn remote_private_value_for_host_repair_travels_in_memory_only_and_never_touches_either_disk(
) -> Result<()> {
    let seen_ref: Arc<Mutex<Option<String>>> = Arc::default();
    let seen_ref_clone = seen_ref.clone();

    let model = ScriptedModel::start().await?;
    model.respond(move |request| {
        let after_tool = request
            .messages()
            .last()
            .is_some_and(|m| m["role"] == "tool");
        if after_tool {
            if let Some(tool_msg) = request.messages().last() {
                if let Some(parsed) = tool_msg["content"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                {
                    if let Some(secret_ref) = parsed["secretRef"].as_str() {
                        if let Ok(mut guard) = seen_ref_clone.lock() {
                            *guard = Some(secret_ref.to_owned());
                        }
                    }
                }
            }
            return Reply::text("Sudo password received privately for host repair.");
        }
        Reply::tool(
            "request_secret",
            json!({
                "kind": "secret",
                "reason": "Install bubblewrap on Workshop.",
                "command": SUDO_CMD
            }),
        )
    });

    let root_a = TestRoot::new()?;
    let root_b = TestRoot::new()?;
    let (studio, workshop) = start_pair(
        &root_a,
        ServerConfig::new().option("machines", json!({"healthIntervalMs": 200})),
        &root_b,
        ServerConfig::new()
            .model(&model)
            .option("machines", json!({"healthIntervalMs": 200}))
            .option("testKeyring", json!({})),
    )
    .await?;
    name_machine(&studio, "Studio").await?;
    name_machine(&workshop, "Workshop").await?;
    let vulp_id = configure_chief_of_staff(&workshop).await?;

    // Pair directly with an owner code.
    let code = call(
        &workshop,
        "/api/pairing-codes",
        Some(json!({"id": new_id(), "sameOwner": true})),
        200,
    )
    .await?;
    let peer = call(
        &studio,
        "/api/machines",
        Some(json!({
            "id": new_id(),
            "origin": workshop.origin(),
            "code": code["code"],
            "sameOwner": true
        })),
        200,
    )
    .await?;
    let workshop_id = peer["id"].as_str().ok_or("workshop id")?.to_owned();
    let forward = format!("/api/machines/{workshop_id}/forward");
    let turns = format!("{forward}/agents/{vulp_id}/turns");

    // Start a Chief of Staff turn on Workshop from Studio that requests a sudo password.
    let turn_id = new_id();
    call(
        &studio,
        &turns,
        Some(json!({"id": turn_id, "text": "Install bubblewrap"})),
        202,
    )
    .await?;
    let waiting = studio
        .wait_row(&turns, &turn_id, |row| {
            row["status"] == "done"
                || row["status"] == "failed"
                || row["harnessApprovals"].as_array().is_some_and(|list| {
                    list.iter()
                        .any(|c| c["kind"] == "secret" && c["state"] == "approval")
                })
        })
        .await?;
    let card = waiting["harnessApprovals"]
        .as_array()
        .and_then(|list| list.iter().find(|c| c["kind"] == "secret"))
        .ok_or_else(|| format!("missing secret approval card in turn: {waiting}"))?;
    let approval_id = card["id"].as_str().ok_or("approval id")?;
    let revision = card["revision"].clone();

    // Submit the sentinel sudo password from owner-paired Studio over the paired link.
    let reply = browser_same_origin(
        &studio,
        &format!("{forward}/secret-requests/respond"),
        json!({
            "id": new_id(),
            "turn": turn_id,
            "approval": approval_id,
            "revision": revision,
            "decision": "once",
            "value": SUDO_SENTINEL
        }),
        200,
    )
    .await?;
    ensure!(
        !reply.to_string().contains(SUDO_SENTINEL),
        "response leaked private value"
    );

    let done = studio
        .wait_row(&turns, &turn_id, |row| {
            matches!(
                row["status"].as_str(),
                Some("done" | "failed" | "cancelled")
            )
        })
        .await?;
    ensure!(
        done["reply"] == "Sudo password received privately for host repair.",
        "unexpected reply: {done}"
    );
    let received_ref = seen_ref
        .lock()
        .map_err(|_| "seen_ref lock")?
        .clone()
        .ok_or("model did not receive secretRef")?;
    ensure!(
        received_ref.starts_with("once:") && !received_ref.contains(SUDO_SENTINEL),
        "invalid secretRef: {received_ref}"
    );

    // Verify sentinel is NOWHERE on disk on EITHER machine, in logs, in model calls, or in turn history.
    assert_secret_nowhere_on_disk(root_a.path(), SUDO_SENTINEL.as_bytes(), "Studio")?;
    assert_secret_nowhere_on_disk(root_b.path(), SUDO_SENTINEL.as_bytes(), "Workshop")?;
    let (studio_out, studio_err) = studio.output()?;
    let (workshop_out, workshop_err) = workshop.output()?;
    ensure!(
        !studio_out.contains(SUDO_SENTINEL)
            && !studio_err.contains(SUDO_SENTINEL)
            && !workshop_out.contains(SUDO_SENTINEL)
            && !workshop_err.contains(SUDO_SENTINEL),
        "private value leaked into server output logs"
    );
    for call in model.requests() {
        ensure!(
            !call.body.to_string().contains(SUDO_SENTINEL),
            "private value leaked into model request"
        );
    }
    let history = call(&studio, &turns, None, 200).await?;
    ensure!(
        !history.to_string().contains(SUDO_SENTINEL),
        "private value leaked into conversation API history"
    );
    Ok(())
}
