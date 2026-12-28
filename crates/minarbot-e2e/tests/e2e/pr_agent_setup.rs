use crate::pr_support::{call, first_machine, pair};
use minarbot_testkit::{prelude::*, providers::AgentSpec, server::start_pair};

const CREATE: &str = "/api/machines/agents";
const POLICY: &str = "/api/machines/agent-setup";
const PERMISSION: &str = "Agent setup requires permission from both owners in Settings > Machines.";

async fn paired() -> Result<(Server, Server, Value, Value)> {
    let (a, b) = start_pair(
        &TestRoot::new()?,
        ServerConfig::new(),
        &TestRoot::new()?,
        ServerConfig::new(),
    )
    .await?;
    let (b_on_a, ..) = pair(&a, &b).await?;
    let a_on_b = first_machine(&b).await?;
    Ok((a, b, b_on_a["id"].clone(), a_on_b["id"].clone()))
}

async fn policy(app: &Server, peer: &Value, allowed: bool) -> Result<Value> {
    call(
        app,
        POLICY,
        Some(json!({"id":new_id(),"environmentId":peer,"allowed":allowed})),
        200,
    )
    .await
}

fn request(peer: &Value) -> Value {
    json!({"id":new_id(),"environmentId":peer,"agent":AgentSpec::new("Remote One").build()})
}

#[tokio::test]
async fn remote_agent_creation_defaults_to_denied() -> Result<()> {
    let (a, b, peer, _) = paired().await?;
    let before = b.get("/api/agents").await?;
    ensure!(
        first_machine(&a).await?["allowAgentSetup"] == false,
        "agent setup enabled by default"
    );
    let denied = call(&a, CREATE, Some(request(&peer)), 403).await?;
    ensure!(
        denied["error"] == PERMISSION,
        "wrong policy error: {denied}"
    );
    ensure!(
        b.get("/api/agents").await?["agents"] == before["agents"],
        "default denial changed the roster"
    );
    Ok(())
}

#[tokio::test]
async fn both_owners_must_enable_agent_setup() -> Result<()> {
    use minarbot_testkit::machine_bridge::{Extra, MachineBridge};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let observe: Extra = Arc::new(move |operation, _| {
        if operation == "peer-http" {
            count.fetch_add(1, Ordering::Relaxed);
        }
        None
    });
    let bridge = MachineBridge::new().extra(observe).bridge().await?;
    let (a, b) = start_pair(
        &TestRoot::new()?,
        ServerConfig::new()
            .computer_bridge(&bridge)
            .option("machines", json!({"healthIntervalMs": 300_000})),
        &TestRoot::new()?,
        ServerConfig::new(),
    )
    .await?;
    let (b_on_a, ..) = pair(&a, &b).await?;
    let a_on_b = first_machine(&b).await?;
    let before = b.get("/api/agents").await?;

    policy(&a, &b_on_a["id"], true).await?;
    let prior = requests.load(Ordering::Relaxed);
    let denied = call(&a, CREATE, Some(request(&b_on_a["id"])), 403).await?;
    ensure!(
        denied["error"] == PERMISSION,
        "wrong peer policy error: {denied}"
    );
    ensure!(
        requests.load(Ordering::Relaxed) > prior,
        "A did not contact B"
    );
    ensure!(
        b.get("/api/agents").await?["agents"] == before["agents"],
        "peer denial changed the roster"
    );

    policy(&a, &b_on_a["id"], false).await?;
    policy(&b, &a_on_b["id"], true).await?;
    let prior = requests.load(Ordering::Relaxed);
    let denied = call(&a, CREATE, Some(request(&b_on_a["id"])), 403).await?;
    ensure!(
        denied["error"] == PERMISSION,
        "wrong local policy error: {denied}"
    );
    ensure!(requests.load(Ordering::Relaxed) == prior, "A contacted B");
    ensure!(
        b.get("/api/agents").await?["agents"] == before["agents"],
        "local denial changed the roster"
    );
    Ok(())
}

#[tokio::test]
async fn creates_on_the_peer_and_refreshes_the_roster_before_returning() -> Result<()> {
    use minarbot_testkit::{fakes::Fake, providers::fake_instance};
    let (a, b, peer, back) = paired().await?;
    fake_instance(&b, "remote-engine", Fake::Codex).await?;
    policy(&a, &peer, true).await?;
    policy(&b, &back, true).await?;
    let mut body = request(&peer);
    body["agent"]["providerInstance"] = json!("remote-engine");
    body["agent"]["role"] = json!("Planner");
    body["agent"]["modelOptions"] = json!({"reasoningEffort":"low"});
    body["agent"]["threadLimit"] = json!(4);
    body["agent"]["toolBudget"] = json!(50);
    let id = &body["agent"]["id"];
    let created = call(&a, CREATE, Some(body.clone()), 200).await?;
    ensure!(
        created
            == json!({"id":id,"name":"Remote One","role":"Planner","model":"fixture","status":"idle"}),
        "unexpected agent summary"
    );
    let directory = b.get("/api/agents").await?;
    let agent = directory["agents"]
        .as_array()
        .ok_or("missing directory")?
        .iter()
        .find(|agent| agent["id"] == *id)
        .ok_or("missing created agent")?;
    ensure!(
        agent["name"] == "Remote One" && agent["model"] == "fixture",
        "wrong name or model"
    );
    ensure!(
        agent["providerInstance"] == "remote-engine",
        "agent bound to the wrong provider"
    );
    ensure!(
        agent["thread_limit"] == 4
            && agent["tool_budget"] == 50
            && agent["modelOptions"] == json!({"reasoningEffort":"low"}),
        "peer did not save profile options: {agent}"
    );
    ensure!(
        first_machine(&a).await?["agents"]
            .as_array()
            .is_some_and(|agents| agents.contains(&created)),
        "roster missing new agent"
    );
    ensure!(
        a.get("/api/agents").await?["agents"] == json!([]),
        "agent was created locally"
    );
    Ok(())
}

#[tokio::test]
async fn remote_creation_replays_and_rejects_changed_input() -> Result<()> {
    let (a, b, peer, back) = paired().await?;
    policy(&a, &peer, true).await?;
    policy(&b, &back, true).await?;
    let mut body = request(&peer);
    let (initial, concurrent) = tokio::try_join!(
        call(&a, CREATE, Some(body.clone()), 200),
        call(&a, CREATE, Some(body.clone()), 200)
    )?;
    ensure!(
        concurrent == initial,
        "concurrent replay changed the summary"
    );
    ensure!(
        call(&a, CREATE, Some(body.clone()), 200).await? == initial,
        "replay changed the summary"
    );
    body["agent"]["name"] = json!("Changed name");
    call(&a, CREATE, Some(body.clone()), 409).await?;
    // A fresh envelope still reaches B's local agent-creation receipt.
    body["id"] = json!(new_id());
    let conflict = call(&a, CREATE, Some(body), 409).await?;
    ensure!(
        conflict["error"] == "ID was already used for a different agent.",
        "wrong conflict: {conflict}"
    );
    let directory = b.get("/api/agents").await?;
    ensure!(
        directory["agents"]
            .as_array()
            .is_some_and(|agents| agents.len() == 1),
        "replay duplicated the agent"
    );
    ensure!(
        directory["agents"][0]["name"] == "Remote One",
        "conflict changed the agent"
    );
    Ok(())
}

#[tokio::test]
async fn validates_the_remote_payload_and_forwards_peer_validation_errors() -> Result<()> {
    use crate::pr_support::{peer_call, send};
    let (a, b, peer, back) = paired().await?;
    policy(&a, &peer, true).await?;
    policy(&b, &back, true).await?;
    let before = b.get("/api/agents").await?;
    let mut invalid = request(&peer);
    invalid["agent"]["setup"] = json!(true);
    call(&a, CREATE, Some(invalid.clone()), 400).await?;

    let token = paired_token(&a)?;
    let path = "/api/peer/agents/create";
    peer_call(&b, path, Some(invalid["agent"].clone()), Some(&token), 400).await?;
    let valid = request(&peer);
    peer_call(&b, path, Some(valid["agent"].clone()), None, 401).await?;
    let (status, _) = send(&b, path, Some(&valid["agent"]), Some(&token), true).await?;
    ensure!(status == 400, "browser request admitted to peer transport");

    let mut invalid = request(&peer);
    invalid["agent"]["providerInstance"] = json!("missing-engine");
    let rejected = call(&a, CREATE, Some(invalid), 400).await?;
    ensure!(
        rejected["error"] == "Provider instance not found.",
        "wrong provider error: {rejected}"
    );
    let mut invalid = request(&peer);
    invalid["agent"]["model"] = json!("");
    let rejected = call(&a, CREATE, Some(invalid), 400).await?;
    ensure!(
        rejected["error"] == "Field model is invalid (maximum 160 characters).",
        "wrong model error: {rejected}"
    );
    for (field, value, error) in [
        (
            "threadLimit",
            33,
            "Parallel chats must be 1 to 32, or 0 for no limit.",
        ),
        ("toolBudget", 201, "Tool steps per task must be 10 to 200."),
    ] {
        let mut invalid = request(&peer);
        invalid["agent"][field] = json!(value);
        let rejected = call(&a, CREATE, Some(invalid), 400).await?;
        ensure!(
            rejected["error"] == error,
            "wrong {field} error: {rejected}"
        );
    }
    ensure!(
        b.get("/api/agents").await?["agents"] == before["agents"],
        "invalid input changed the roster"
    );
    Ok(())
}

#[tokio::test]
async fn offline_create_can_retry_after_the_peer_restarts() -> Result<()> {
    let (a, mut b, peer, back) = paired().await?;
    policy(&a, &peer, true).await?;
    policy(&b, &back, true).await?;
    let config = b
        .config()
        .clone()
        .option("port", crate::pr_support::port(&b)?);
    b.shutdown().await?;
    let body = request(&peer);
    let offline = call(&a, CREATE, Some(body.clone()), 503).await?;
    ensure!(
        offline["error"] == "Paired machine is offline.",
        "wrong offline error: {offline}"
    );
    b.start_stopped(config).await?;
    let mut retry = body.clone();
    retry["id"] = json!(new_id());
    let created = call(&a, CREATE, Some(retry), 200).await?;
    ensure!(
        created["id"] == body["agent"]["id"],
        "retry created the wrong agent"
    );
    ensure!(
        call(&a, CREATE, Some(body), 200).await? == created,
        "offline attempt blocked a replay"
    );
    Ok(())
}

#[tokio::test]
async fn disabling_or_unpairing_revokes_agent_creation() -> Result<()> {
    let (a, b, peer, back) = paired().await?;
    policy(&a, &peer, true).await?;
    policy(&b, &back, true).await?;
    let before = b.get("/api/agents").await?;
    let tokens = b.get("/api/mcp-server/peer-tokens").await?;
    ensure!(
        tokens["items"][0]["scopes"]
            .as_array()
            .is_some_and(|s| s.contains(&json!("agents:create"))),
        "agent setup scope missing"
    );
    policy(&b, &back, false).await?;
    let denied = call(&a, CREATE, Some(request(&peer)), 403).await?;
    ensure!(
        denied["error"] == PERMISSION,
        "wrong revoked policy error: {denied}"
    );
    ensure!(
        b.get("/api/agents").await?["agents"] == before["agents"],
        "revoked peer created an agent"
    );

    // Unpair while both grants are on, so each side must remove its granted scope.
    policy(&b, &back, true).await?;
    call(
        &a,
        "/api/machines/remove",
        Some(json!({"id":new_id(),"environmentId":peer})),
        200,
    )
    .await?;
    call(&a, CREATE, Some(request(&peer)), 403).await?;
    for app in [&a, &b] {
        let tokens = app.get("/api/mcp-server/peer-tokens").await?;
        let token = &tokens["items"][0];
        ensure!(token["revoked"].is_number(), "unpaired token still active");
        let scopes = token["scopes"].as_array().ok_or("missing token scopes")?;
        ensure!(
            !scopes.contains(&json!("agents:create")),
            "unpaired token kept agent setup scope"
        );
    }
    Ok(())
}

fn paired_token(app: &Server) -> Result<String> {
    use minarbot_testkit::{db::Inspector, machine_bridge::decrypt_peer_token};
    let database = app.database();
    let peer = Inspector::open(&database)?.row("SELECT origin,token FROM paired_machines", [])?;
    decrypt_peer_token(
        &database,
        peer["token"].as_str().ok_or("missing encrypted token")?,
        peer["origin"].as_str().ok_or("missing origin")?,
    )
}

#[tokio::test]
async fn remote_creation_keeps_peer_tokens_and_provider_configuration_on_their_machine(
) -> Result<()> {
    use crate::pr_support::leaks;
    use minarbot_testkit::fakes::{self, Fake};
    let (mut a, mut b, peer, back) = paired().await?;
    let provider_secret = "fixture-credential-733fa1";
    b.post_expect(
        "/api/provider-instances",
        json!({
            "id":new_id(),"instanceId":"private-engine","displayName":"Private Engine",
            "kind":"codex","binaryPath":fakes::path(Fake::Codex)?,
            "launchArgs":[provider_secret],
            "environment":[{"name":"FIXTURE_KEY","value":provider_secret,"secret":true}]
        }),
        201,
    )
    .await?;
    let mut body = request(&peer);
    body["agent"]["providerInstance"] = json!("private-engine");
    let instruction = "Private instruction 3fb093";
    body["agent"]["instructions"] = json!(instruction);
    let secrets = vec![
        paired_token(&a)?,
        paired_token(&b)?,
        provider_secret.to_owned(),
        instruction.to_owned(),
    ];
    let responses = [
        policy(&a, &peer, true).await?,
        policy(&b, &back, true).await?,
        call(&a, CREATE, Some(body), 200).await?,
        a.get("/api/machines").await?,
        a.get("/api/agents").await?,
    ];
    for response in responses {
        ensure!(
            secrets
                .iter()
                .all(|secret| !response.to_string().contains(secret)),
            "response leaked private data"
        );
    }
    a.shutdown().await?;
    b.shutdown().await?;
    ensure!(
        leaks(a.root().path(), &secrets)?.is_empty(),
        "caller persisted private data"
    );
    Ok(())
}
