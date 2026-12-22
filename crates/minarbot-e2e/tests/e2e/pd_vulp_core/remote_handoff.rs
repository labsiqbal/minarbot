use super::*;
use minarbot_testkit::{server::start_pair, wait::until_value};

async fn start_remote_pair(
    root_a: &TestRoot,
    root_b: &TestRoot,
    a_model: &ScriptedModel,
    b_model: &ScriptedModel,
) -> Result<(Server, Server, String)> {
    let config_a = ServerConfig::new()
        .real_clock()
        .model(a_model)
        .option("machines", json!({"healthIntervalMs": 300_000}));
    let config_b = ServerConfig::new()
        .real_clock()
        .model(b_model)
        .option("machines", json!({"healthIntervalMs": 300_000}));
    let (a, b) = start_pair(root_a, config_a, root_b, config_b).await?;
    let cyrus = browser(
        &b,
        "/api/agents",
        Some(json!({
            "id": new_id(),
            "name": "Cyrus",
            "role": "Systems",
            "model": "fixture",
            "providerInstance": "codex-test-gateway",
            "instructions": "Run diagnostics."
        })),
        201,
    )
    .await?;
    let cyrus_id = cyrus["id"].as_str().ok_or("cyrus id")?.to_owned();
    let owner_code = browser(
        &b,
        "/api/pairing-codes",
        Some(json!({"id": new_id(), "sameOwner": true})),
        200,
    )
    .await?;
    browser(
        &a,
        "/api/machines",
        Some(json!({
            "id": new_id(),
            "origin": b.origin(),
            "code": owner_code["code"],
            "sameOwner": true
        })),
        200,
    )
    .await?;
    Ok((a, b, cyrus_id))
}

#[tokio::test]
async fn vulp_hands_off_to_paired_remote_specialist_and_reports_completion() -> Result<()> {
    let tool_results: Arc<Mutex<Vec<Value>>> = Arc::default();
    let captured_results = tool_results.clone();
    let model_a = ScriptedModel::start().await?;
    model_a.respond(move |request| {
        let last = request.messages().last().cloned().unwrap_or(Value::Null);
        if last["role"] == "tool" {
            let content = last["content"].as_str().unwrap_or("");
            if let Ok(mut guard) = captured_results.lock() {
                guard.push(serde_json::from_str(content).unwrap_or_else(|_| json!(content)));
            }
            if content.contains("remoteItems") {
                return Reply::tool(
                    "handoff_to_agent_thread",
                    json!({
                        "requestId": new_id(),
                        "agent": "Cyrus",
                        "task": "Run diagnostics on the paired machine."
                    }),
                );
            }
            return Reply::text("Handed off to Cyrus on the paired machine.");
        }
        if request.last_user_text() == "ask cyrus" {
            return Reply::tool("list_guide_agents", json!({}));
        }
        Reply::text("Ready.")
    });

    let model_b = ScriptedModel::start().await?;
    model_b.respond(|_| Reply::text("Diagnostics complete on paired machine."));

    let root_a = TestRoot::new()?;
    let root_b = TestRoot::new()?;
    let (a, b, cyrus_id) = start_remote_pair(&root_a, &root_b, &model_a, &model_b).await?;
    let b_env = browser(&b, "/api/environment", None, 200).await?;
    let b_id = b_env["id"].as_str().ok_or("b env id")?.to_owned();

    // Ensure A's cached roster for B includes Cyrus and agent access is active.
    let machines = until_value(
        "remote roster includes Cyrus",
        || async { browser(&a, "/api/machines", None, 200).await },
        |v| {
            v["machines"].as_array().is_some_and(|list| {
                list.iter().any(|m| {
                    m["id"] == b_id
                        && m["status"] == "online"
                        && m["agentAccess"] == true
                        && m["agents"]
                            .as_array()
                            .is_some_and(|agents| agents.iter().any(|ag| ag["name"] == "Cyrus"))
                })
            })
        },
    )
    .await?;
    ensure!(
        machines["machines"]
            .as_array()
            .is_some_and(|l| !l.is_empty()),
        "expected paired machine list: {machines}"
    );

    let agents_a = browser(&a, "/api/agents", None, 200).await?;
    let vulp_id = agents_a["guide"]["id"]
        .as_str()
        .ok_or("vulp id")?
        .to_owned();
    browser(
        &a,
        &format!("/api/agents/{vulp_id}/edit"),
        Some(json!({
            "id": new_id(),
            "revision": agents_a["guide"]["revision"],
            "model": "fixture",
            "providerInstance": "codex-test-gateway"
        })),
        200,
    )
    .await?;

    let turn = send_turn(&a, &format!("/api/agents/{vulp_id}/turns"), "ask cyrus").await?;
    let results = tool_results.lock().map_err(|_| "lock")?.clone();
    ensure!(
        results
            .iter()
            .any(|r| r["remoteItems"].to_string().contains("Cyrus on")),
        "list_guide_agents missing remoteItems: {results:?}"
    );
    let handoff_turn_id = turn["id"].as_str().ok_or("handoff turn id")?.to_owned();
    let handoff = &turn["guide"]["handoffs"][0];
    let remote_thread = handoff["thread"]
        .as_str()
        .ok_or("remote handoff thread id")?
        .to_owned();
    ensure!(
        handoff["kind"] == "agent_thread"
            && handoff["agent"] == format!("{cyrus_id}@{b_id}")
            && handoff["url"]
                == format!("/machines/{b_id}/agents/{cyrus_id}/conversations/{remote_thread}"),
        "unexpected remote handoff payload: {handoff}"
    );

    // Wait for B's thread to get created with a clean title and complete.
    let remote_threads = browser(&b, &format!("/api/agents/{cyrus_id}/threads"), None, 200).await?;
    let thread_row = remote_threads
        .as_array()
        .and_then(|list| list.iter().find(|t| t["id"] == remote_thread))
        .ok_or("remote thread missing on B")?;
    let title = thread_row["name"].as_str().unwrap_or("");
    ensure!(
        !title.contains("[Handoff from ") && title.contains("Run diagnostics"),
        "expected clean remote thread title, got: {title}"
    );

    // Wait for A's CoS conversation to receive the automatic completion report
    // and for the original handoff card to transition to done.
    until_value(
        "remote handoff completion report on A",
        || async { browser(&a, &format!("/api/agents/{vulp_id}/turns"), None, 200).await },
        |rows| {
            rows.as_array().is_some_and(|list| {
                let reported = list.iter().any(|row| {
                    row["status"] == "done"
                        && row["reply"].as_str().is_some_and(|reply| {
                            reply.contains("Handoff completed")
                                && reply.contains("Cyrus on")
                                && reply.contains("Diagnostics complete on paired machine.")
                        })
                });
                let card_done = list.iter().any(|row| {
                    row["id"] == handoff_turn_id
                        && row["guide"]["handoffs"][0]["targetStatus"] == "done"
                });
                reported && card_done
            })
        },
    )
    .await?;
    Ok(())
}
