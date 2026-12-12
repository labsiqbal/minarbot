//! Agent access: with the owner's grant on the machine that runs the agents,
//! a paired machine uses them through the full agent API, forwarded over the
//! pairing. Without it, or outside agent routes, requests are refused.

use crate::pr_support::{call, first_machine, pair};
use minarbot_testkit::{
    model::{Reply, ScriptedModel},
    prelude::*,
    server::start_pair,
    wait::{until_value, until_within},
};

const ACCESS: &str = "/api/machines/agent-access";

async fn grant(app: &Server, machine: &Value, allowed: bool) -> Result<Value> {
    call(
        app,
        ACCESS,
        Some(json!({"id": new_id(), "environmentId": machine, "allowed": allowed})),
        200,
    )
    .await
}

#[tokio::test]
async fn a_permission_change_reaches_the_other_machine_before_its_next_health_check() -> Result<()>
{
    let config = || ServerConfig::new().option("machines", json!({"healthIntervalMs": 300_000}));
    let (a, b) = start_pair(&TestRoot::new()?, config(), &TestRoot::new()?, config()).await?;
    pair(&a, &b).await?;
    let back = first_machine(&b).await?;
    for allowed in [true, false] {
        grant(&b, &back["id"], allowed).await?;
        until_within(
            format!("host changed agent access to {allowed}"),
            std::time::Duration::from_secs(8),
            || async {
                let machine = first_machine(&a).await?;
                ensure!(
                    machine["allowAgentAccess"] == false,
                    "reverse grant changed"
                );
                Ok((machine["agentAccess"] == allowed).then_some(()))
            },
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_granted_machine_uses_the_peers_agents_through_the_full_api() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Hello from the other machine"));
    let (a, b) = start_pair(
        &TestRoot::new()?,
        ServerConfig::new().option("machines", json!({"healthIntervalMs": 200})),
        &TestRoot::new()?,
        ServerConfig::new().model(&model),
    )
    .await?;
    let agent = b
        .post(
            "/api/agents",
            json!({"runtime": "api", "id": new_id(), "name": "Remote", "model": "fixture", "instructions": "Help"}),
        )
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let (b_on_a, ..) = pair(&a, &b).await?;
    let a_on_b = first_machine(&b).await?;
    let forward = format!(
        "/api/machines/{}/forward",
        b_on_a["id"].as_str().ok_or("machine")?
    );

    // Off by default, on both sides.
    ensure!(
        first_machine(&a).await?["agentAccess"] == false && a_on_b["allowAgentAccess"] == false,
        "access on by default"
    );
    let off = call(&a, &format!("{forward}/agents"), None, 403).await?;
    ensure!(
        off["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("Agent access is off")),
        "denied: {off}"
    );

    // The owner of the agents grants it; the other machine learns it from
    // its next roster read.
    ensure!(
        grant(&b, &a_on_b["id"], true).await?["allowAgentAccess"] == true,
        "grant not shown"
    );
    until_value(
        "agent access on the paired machine",
        || async { first_machine(&a).await },
        |machine| machine["agentAccess"] == true,
    )
    .await?;

    let listed = call(&a, &format!("{forward}/agents"), None, 200).await?;
    ensure!(
        listed["agents"]
            .as_array()
            .is_some_and(|agents| agents.iter().any(|item| item["id"] == agent.as_str())),
        "forwarded agent list: {listed}"
    );

    // A message runs on the other machine and its reply comes back.
    let turns = format!("{forward}/agents/{agent}/turns");
    let turn = new_id();
    call(&a, &turns, Some(json!({"id": turn, "text": "hi"})), 202).await?;
    let done = a
        .wait_row(&turns, &turn, |row| row["status"] == "done")
        .await?;
    ensure!(
        done["reply"] == "Hello from the other machine",
        "forwarded turn: {done}"
    );
    let local = b
        .wait_row(&format!("/api/agents/{agent}/turns"), &turn, |row| {
            row["status"] == "done"
        })
        .await?;
    ensure!(local["origin"].is_null(), "owner turn origin: {local}");

    // Live updates stream through.
    let stream = a
        .client()?
        .get(a.url(&format!("{turns}/stream")))
        .send()
        .await?;
    ensure!(
        stream.status() == 200
            && stream
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                == Some("text/event-stream"),
        "stream: {} {:?}",
        stream.status(),
        stream.headers()
    );

    // The full agent form works there: provider instances, then a new agent
    // that the roster lists at once.
    call(&a, &format!("{forward}/provider-instances"), None, 200).await?;
    let created = call(
        &a,
        &format!("{forward}/agents"),
        Some(json!({"runtime": "api", "id": new_id(), "name": "Made here", "model": "fixture", "instructions": "Help"})),
        201,
    )
    .await?;
    let roster = first_machine(&a).await?;
    ensure!(
        roster["agents"]
            .as_array()
            .is_some_and(|agents| agents.iter().any(|item| item["id"] == created["id"])),
        "created agent in the roster: {roster}"
    );

    // Its pages open under the machine. CI builds no web app, so only a
    // missing route fails here.
    let page = a
        .client()?
        .get(a.url(&format!(
            "/machines/{}/agents/{agent}/conversations/{}",
            b_on_a["id"].as_str().ok_or("machine")?,
            new_id()
        )))
        .send()
        .await?;
    ensure!(page.status() != 404, "conversation page: {}", page.status());

    // Hiding the agent shows in the roster the paired machine reads.
    let visibility = format!("{forward}/agents/{agent}/visibility");
    call(
        &a,
        &visibility,
        Some(json!({"id": new_id(), "hidden": true, "revision": 0})),
        200,
    )
    .await?;
    until_value(
        "hidden agent in the roster",
        || async { first_machine(&a).await },
        |machine| {
            machine["agents"].as_array().is_some_and(|agents| {
                agents
                    .iter()
                    .any(|item| item["id"] == agent.as_str() && item["hidden"] == true)
            })
        },
    )
    .await?;

    // Restoring it there uses the revision the roster carries.
    let revision = first_machine(&a).await?["agents"]
        .as_array()
        .and_then(|agents| agents.iter().find(|item| item["id"] == agent.as_str()))
        .and_then(|item| item["visibilityRevision"].as_u64())
        .ok_or("roster visibility revision")?;
    let restored = call(
        &a,
        &visibility,
        Some(json!({"id": new_id(), "hidden": false, "revision": revision})),
        200,
    )
    .await?;
    let listed = b.get("/api/agents").await?;
    ensure!(
        listed["agents"].as_array().is_some_and(|agents| agents
            .iter()
            .any(|item| item["id"] == agent.as_str() && item["hidden"] == false)),
        "restored: {restored} {listed}"
    );

    // Reading folder status and resetting to the managed workspace pass, while
    // binding arbitrary host folders or reading host-only subroutes is refused.
    call(&a, &format!("{forward}/agents/{agent}/folder"), None, 200).await?;
    call(
        &a,
        &format!("{forward}/agents/{agent}/folder/reset"),
        Some(json!({"id": new_id(), "revision": 0})),
        200,
    )
    .await?;
    call(
        &a,
        &format!("{forward}/agents/{agent}/folder"),
        Some(json!({"id": new_id(), "revision": 1, "path": "/tmp", "mode": "read-only"})),
        404,
    )
    .await?;
    call(&a, &format!("{forward}/agents/{agent}/email"), None, 404).await?;

    // Only agent routes pass, and a request must carry a granted token.
    call(&a, &format!("{forward}/vault"), None, 404).await?;
    call(&a, &format!("{forward}/settings/decisions"), None, 404).await?;
    call(&a, &format!("{forward}/agents/{agent}/computer"), None, 404).await?;
    let forged = b
        .client()?
        .get(b.url("/api/agents"))
        .header("x-minarbot-agent-access", "1")
        .bearer_auth("not-a-peer-token")
        .send()
        .await?;
    ensure!(forged.status() == 401, "forged token: {}", forged.status());

    // Revoking takes effect at once on the machine that runs the agents.
    grant(&b, &a_on_b["id"], false).await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), stream.bytes())
        .await
        .map_err(|_| "the open turn stream outlived its grant")??;
    let revoked = call(&a, &format!("{forward}/agents"), None, 403).await?;
    ensure!(
        revoked["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("Agent access is off")),
        "revoked: {revoked}"
    );
    Ok(())
}

#[tokio::test]
async fn owner_codes_work_both_ways_but_never_upgrade_a_shared_code() -> Result<()> {
    let config = ServerConfig::new().option("machines", json!({"healthIntervalMs":300_000}));
    let (a, b) = start_pair(&TestRoot::new()?, config.clone(), &TestRoot::new()?, config).await?;
    let shared = call(&b, "/api/pairing-codes", Some(json!({"id":new_id()})), 200).await?;
    call(
        &a,
        "/api/machines",
        Some(json!({"id":new_id(),"origin":b.origin(),"code":shared["code"],"sameOwner":true})),
        400,
    )
    .await?;
    let peer = call(
        &a,
        "/api/machines",
        Some(json!({"id":new_id(),"origin":b.origin(),"code":shared["code"]})),
        200,
    )
    .await?;
    let back = first_machine(&b).await?;
    grant(&b, &back["id"], true).await?;
    until_value(
        "shared agent access",
        || async { first_machine(&a).await },
        |m| m["agentAccess"] == true,
    )
    .await?;
    let settings = format!(
        "/api/machines/{}/forward/conversations/settings",
        peer["id"].as_str().ok_or("peer id")?
    );
    call(&a, &settings, None, 404).await?;
    call(
        &a,
        "/api/machines/remove",
        Some(json!({"id":new_id(),"environmentId":peer["id"]})),
        200,
    )
    .await?;
    let owner = call(
        &b,
        "/api/pairing-codes",
        Some(json!({"id":new_id(),"sameOwner":true})),
        200,
    )
    .await?;
    call(
        &a,
        "/api/machines",
        Some(json!({"id":new_id(),"origin":b.origin(),"code":owner["code"]})),
        400,
    )
    .await?;
    call(
        &a,
        "/api/machines",
        Some(json!({"id":new_id(),"origin":b.origin(),"code":owner["code"],"sameOwner":true})),
        200,
    )
    .await?;
    for server in [&a, &b] {
        let machine = first_machine(server).await?;
        ensure!(
            machine["sameOwner"] == true
                && machine["agentAccess"] == true
                && machine["allowAgentAccess"] == true,
            "owner access did not work in both directions"
        );
        let base = format!(
            "/api/machines/{}/forward",
            machine["id"].as_str().ok_or("machine id")?
        );
        call(server, &format!("{base}/conversations/settings"), None, 200).await?;
        call(
            server,
            &format!("{base}/provider-instances/detected"),
            None,
            200,
        )
        .await?;
        call(server, &format!("{base}/machines"), None, 404).await?;
        call(
            server,
            &format!("{base}/pairing-codes"),
            Some(json!({"id":new_id()})),
            404,
        )
        .await?;
    }
    grant(&b, &back["id"], false).await?;
    call(&a, &settings, None, 403).await?;
    Ok(())
}

#[tokio::test]
async fn existing_pair_requires_a_fresh_owner_code_and_retries_never_regrant() -> Result<()> {
    let config = ServerConfig::new().option("machines", json!({"healthIntervalMs":300_000}));
    let (a, b) = start_pair(&TestRoot::new()?, config.clone(), &TestRoot::new()?, config).await?;
    let (peer, ..) = pair(&a, &b).await?;
    let back = first_machine(&b).await?;
    let code = call(
        &b,
        "/api/pairing-codes",
        Some(json!({"id":new_id(),"sameOwner":true})),
        200,
    )
    .await?;
    let shared = call(&b, "/api/pairing-codes", Some(json!({"id":new_id()})), 200).await?;
    let request = |value: &Value| json!({"id": new_id(),"environmentId":peer["id"],"code":value,"sameOwner":true});
    call(&a, "/api/machines", Some(request(&shared["code"])), 400).await?;
    let wrong = if code["code"] == "2222222222222222" {
        "3333333333333333"
    } else {
        "2222222222222222"
    };
    call(&a, "/api/machines", Some(request(&json!(wrong))), 400).await?;
    for (server, before) in [(&a, &peer), (&b, &back)] {
        let current = first_machine(server).await?;
        ensure!(
            current["id"] == before["id"]
                && current["sameOwner"] != true
                && current["agentAccess"] != true
                && current["allowAgentAccess"] != true,
            "failed conversion changed the pairing"
        );
    }
    // A machine with an earlier grant must not get a duplicate access scope.
    grant(&a, &peer["id"], true).await?;
    let command = request(&code["code"]);
    call(&a, "/api/machines", Some(command.clone()), 200).await?;
    for (server, before) in [(&a, &peer), (&b, &back)] {
        let m = first_machine(server).await?;
        ensure!(
            m["id"] == before["id"]
                && m["sameOwner"] == true
                && m["agentAccess"] == true
                && m["allowAgentAccess"] == true,
            "the original pair did not gain access both ways"
        );
        call(
            server,
            &format!(
                "/api/machines/{}/forward/conversations/settings",
                m["id"].as_str().ok_or("machine")?
            ),
            None,
            200,
        )
        .await?;
    }
    grant(&a, &peer["id"], false).await?;
    call(&a, "/api/machines", Some(command), 200).await?;
    ensure!(
        first_machine(&a).await?["allowAgentAccess"] == false,
        "retry re-enabled access"
    );
    call(&a, "/api/machines", Some(request(&code["code"])), 409).await?;
    ensure!(
        first_machine(&a).await?["allowAgentAccess"] == false,
        "used code re-enabled access"
    );
    Ok(())
}
