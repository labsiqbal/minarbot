//! The owner can answer a direct chat without sending their input through a
//! model or the ordinary approval endpoint, even when the answer is retried.
use minarbot_testkit::{
    model::{Reply, ScriptedModel},
    prelude::*,
};

const RESPOND: &str = "/api/secret-requests/respond";
const USER: &str = "fixture-user-8b471";
const PASSWORD: &str = "dummy-pw-3f7019";
const COMMAND: &str =
    "test -s /tmp/private/username && test -s /tmp/private/password && cat /tmp/private/password";

fn check_private(raw: &[u8]) -> Result<()> {
    for marker in [USER, PASSWORD] {
        ensure!(
            !raw.windows(marker.len())
                .any(|window| window == marker.as_bytes()),
            "private field escaped its delivery path"
        );
    }
    Ok(())
}

fn check_provider(model: &ScriptedModel) -> Result<()> {
    let requests = model.requests();
    let replies = requests
        .iter()
        .filter(|r| r.called("request_secret"))
        .count();
    ensure!(
        replies > 0,
        "No provider request carried the private tool result"
    );
    for call in &requests {
        check_private(&serde_json::to_vec(&call.body)?)?;
    }
    eprintln!(
        "Checked {} provider calls including {replies} after a private request",
        requests.len()
    );
    Ok(())
}

fn plan(model: &ScriptedModel) {
    model.respond(|r| {
        let text = r.last_user_text();
        if r.messages()
            .last()
            .is_some_and(|last| last["role"] == "tool")
        {
            let result: Value = serde_json::from_str(&r.last_text()).unwrap_or_default();
            if text.ends_with("command") && result["secretRef"].is_string() {
                return Reply::tool_call(
                    &new_id(),
                    "run_shell",
                    json!({"command":COMMAND, "secretRef":result["secretRef"]}),
                );
            }
            if result["exitCode"] == 0 && result["output"] == "Private command output hidden." {
                return Reply::text("Command verified");
            }
            return Reply::text(result["status"].as_str().unwrap_or("refused"));
        }
        let args = if text.ends_with("code") {
            json!({"kind":"code", "origin":"https://example.org", "reason":"Confirm sign-in."})
        } else if text.ends_with("command") {
            json!({"kind":"login", "command":COMMAND, "reason":"Check the test files."})
        } else {
            json!({
                "kind":"login", "reason":"Connect to the test site.",
                "origin":"https://example.org", "suggestSave":true, "entry":"example"
            })
        };
        Reply::tool_call(&new_id(), "request_secret", args)
    });
}

async fn request(app: &Server, turns: &str, text: &str) -> Result<Value> {
    let id = new_id();
    app.post(turns, json!({"id":id,"text":text})).await?;
    let row = app
        .wait_row(turns, &id, |r| {
            r["harnessApprovals"][0]["kind"] == "secret"
                || r["status"] == "done"
                || r["status"] == "failed"
        })
        .await?;
    let card = &row["harnessApprovals"][0];
    ensure!(
        card["state"] == "approval" && row["componentReplies"].is_null(),
        "expected a private card, got {row}"
    );
    Ok(json!({"id":new_id(),"revision":card["revision"],"turn":id,"approval":card["id"]}))
}

async fn agent(app: &Server, id: &str) -> Result<String> {
    app.post(
        "/api/agents",
        json!({"id":id,"name":"Iris","model":"fixture","instructions":"Help."}),
    )
    .await?;
    Ok(format!("/api/agents/{id}/turns"))
}

async fn finished(app: &Server, turns: &str, body: &Value, status: &str) -> Result<()> {
    let row = app
        .wait_status(turns, body["turn"].as_str().ok_or("turn")?, "done")
        .await?;
    check_private(&serde_json::to_vec(&row)?)?;
    ensure!(
        row["reply"] == status,
        "unexpected tool outcome for {status}"
    );
    Ok(())
}

#[tokio::test]
async fn owner_decides_once_save_or_decline_and_only_the_granted_entry_survives_restart(
) -> Result<()> {
    let model = ScriptedModel::start().await?;
    plan(&model);
    let root = TestRoot::new()?;
    let mut app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("testKeyring", json!({})),
        )
        .await?;
    let id = new_id();
    let turns = agent(&app, &id).await?;

    let mut body = request(&app, &turns, "test once").await?;
    let path = format!(
        "{turns}/{}/harness-approvals/{}",
        body["turn"].as_str().ok_or("turn")?,
        body["approval"].as_str().ok_or("card")?
    );
    app.post_expect(
        &path,
        json!({"id":new_id(),"decision":"allow","revision":1}),
        409,
    )
    .await?;
    body["username"] = json!(USER);
    body["password"] = json!(PASSWORD);
    body["decision"] = json!("once");
    let mut wrong = body.clone();
    wrong["turn"] = json!(new_id());
    app.post_expect(RESPOND, wrong, 404).await?;
    let mut wrong = body.clone();
    wrong["revision"] = json!(2);
    app.post_expect(RESPOND, wrong, 409).await?;
    let mut wrong = body.clone();
    wrong["agent"] = json!(new_id());
    app.post_expect(RESPOND, wrong, 400).await?;
    let reply = app.post_expect(RESPOND, body.clone(), 200).await?;
    check_private(&serde_json::to_vec(&reply)?)?;
    finished(&app, &turns, &body, "provided").await?;
    ensure!(
        app.post_expect(RESPOND, body.clone(), 200).await? == reply,
        "retry changed outcome"
    );
    body["id"] = json!(new_id());
    app.post_expect(RESPOND, body, 409).await?;
    ensure!(
        app.get("/api/vault").await? == json!([]),
        "one use created an entry"
    );

    let mut declined = request(&app, &turns, "test decline").await?;
    declined["decision"] = json!("deny");
    app.post_expect(RESPOND, declined.clone(), 200).await?;
    finished(&app, &turns, &declined, "declined").await?;

    let mut otp = request(&app, &turns, "test code").await?;
    otp["value"] = json!(PASSWORD);
    otp["decision"] = json!("save");
    otp["entry"] = json!("otp");
    app.post_expect(RESPOND, otp.clone(), 400).await?;
    otp["decision"] = json!("once");
    otp.as_object_mut().ok_or("form")?.remove("entry");
    app.post_expect(RESPOND, otp.clone(), 200).await?;
    finished(&app, &turns, &otp, "provided").await?;

    let mut late = request(&app, &turns, "stop this task").await?;
    let stopped = late["turn"].as_str().ok_or("turn")?.to_owned();
    app.post(&format!("{turns}/{stopped}/cancel"), json!({"id":new_id()}))
        .await?;
    app.wait_status(&turns, &stopped, "cancelled").await?;
    late["username"] = json!(USER);
    late["password"] = json!(PASSWORD);
    late["decision"] = json!("save");
    late["entry"] = json!("too-late");
    app.post_expect(RESPOND, late, 409).await?;
    ensure!(
        app.get("/api/vault").await? == json!([]),
        "cancelled task created a login"
    );

    let mut saved = request(&app, &turns, "keep this login").await?;
    saved["username"] = json!(USER);
    saved["password"] = json!(PASSWORD);
    saved["decision"] = json!("save");
    saved["entry"] = json!("test-login");
    let reply = app.post_expect(RESPOND, saved.clone(), 200).await?;
    finished(&app, &turns, &saved, "saved").await?;
    ensure!(
        app.post_expect(RESPOND, saved.clone(), 200).await? == reply,
        "duplicate save"
    );
    let replay = saved.clone();
    let mut duplicate = request(&app, &turns, "new login").await?;
    for key in ["id", "approval", "turn", "revision"] {
        saved[key] = duplicate[key].clone();
    }
    app.post_expect(RESPOND, saved, 409).await?;
    duplicate["decision"] = json!("deny");
    app.post_expect(RESPOND, duplicate.clone(), 200).await?;
    finished(&app, &turns, &duplicate, "declined").await?;
    check_provider(&model)?;
    let entries = app.get("/api/vault").await?;
    check_private(&serde_json::to_vec(&entries)?)?;
    ensure!(
        entries.as_array().is_some_and(|list| list.len() == 1)
            && entries[0]["name"] == "test-login"
            && entries[0]["origin"] == "https://example.org"
            && entries[0]["agents"] == json!([id])
            && entries[0]["revision"] == 1,
        "unexpected Vault metadata: {entries}"
    );
    // The kit's keyring is memory-only. Restarting locks it. The encrypted
    // entry and grant must remain and the site must stay hidden while locked.
    app.restart().await?;
    let locked = app.get("/api/vault").await?;
    ensure!(
        locked.as_array().is_some_and(|e| e.len() == 1)
            && locked[0]["name"] == "test-login"
            && locked[0]["revision"] == 1
            && locked[0]["agents"] == json!([id])
            && locked[0]["origin"].is_null(),
        "Locked Vault lost its grant or exposed the site"
    );
    check_private(&serde_json::to_vec(&locked)?)?;
    // A duplicate action should return its receipt even with a locked keyring.
    ensure!(
        app.post_expect(RESPOND, replay, 200).await? == reply,
        "Saved receipt changed"
    );
    check_private(&serde_json::to_vec(&app.get(&turns).await?)?)?;
    app.shutdown().await?;
    check_private(&std::fs::read(root.database())?)?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_private_command_receives_files_and_never_returns_its_stdout() -> Result<()> {
    let model = ScriptedModel::start().await?;
    plan(&model);
    let root = TestRoot::new()?;
    let id = new_id();
    let workspace = root.dir("private-command")?;
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .workspace(&id, &workspace, true),
        )
        .await?;
    let turns = agent(&app, &id).await?;
    // No keyring is installed for this test. An invalid save must be
    // refused before trying to unlock it, and the same card stays usable.
    let mut code = request(&app, &turns, "check one-time code").await?;
    code["value"] = json!(PASSWORD);
    code["decision"] = json!("save");
    code["entry"] = json!("otp");
    app.post_expect(RESPOND, code.clone(), 400).await?;
    code["decision"] = json!("once");
    code.as_object_mut().ok_or("form")?.remove("entry");
    app.post_expect(RESPOND, code.clone(), 200).await?;
    finished(&app, &turns, &code, "provided").await?;

    let mut body = request(&app, &turns, "use this command").await?;
    body["decision"] = json!("once");
    body["username"] = json!(USER);
    body["password"] = json!(PASSWORD);
    app.post_expect(RESPOND, body.clone(), 200).await?;
    finished(&app, &turns, &body, "Command verified").await?;
    check_provider(&model)?;
    ensure!(!workspace.join("private").exists(), "secret files remained");
    Ok(())
}

#[tokio::test]
async fn a_private_login_fills_both_fields_without_giving_the_model_the_values() -> Result<()> {
    use minarbot_testkit::{desktop::DesktopFixture, image};

    let root = TestRoot::new()?;
    let desktop = DesktopFixture::start(image::png(1280, 800, [255; 4])?).await?;
    let model = ScriptedModel::start().await?;
    model.respond(|r| {
        let results: Vec<Value> = r
            .tool_results()
            .iter()
            .filter_map(|m| serde_json::from_str(m["content"].as_str()?).ok())
            .collect();
        let Some(request) = results.first() else {
            return Reply::tool_call(
                &new_id(),
                "request_secret",
                json!({
                    "kind":"login", "reason":"Open your bookings.", "origin":"https://example.org"
                }),
            );
        };
        if !request["secretRef"]
            .as_str()
            .is_some_and(|s| s.starts_with("once:"))
            || results.iter().skip(1).any(|r| r["status"] != "done")
        {
            return Reply::text("Login failed");
        }
        let (field, target) = match results.len() {
            1 => ("username", "user-field"),
            2 => ("password", "password-field"),
            _ => return Reply::text("Filled both fields"),
        };
        Reply::tool_call(
            &new_id(),
            "computer_fill_secret",
            json!({
                "entry":request["secretRef"], "which":field, "ref":target
            }),
        )
    });
    let mut app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .computer_bridge(desktop.bridge())
                .option("desktop", desktop.options(json!({"idleMs":60_000}))),
        )
        .await?;
    let id = new_id();
    let turns = agent(&app, &id).await?;
    let path = format!("/api/agents/{id}/computer");
    app.post(&path, json!({"id":new_id(),"revision":0,"enabled":true}))
        .await?;
    app.post(&format!("{path}/start"), json!({})).await?;
    let mut body = request(&app, &turns, "Sign in for this visit").await?;
    body["username"] = json!(USER);
    body["password"] = json!(PASSWORD);
    let mut locked = body.clone();
    locked["decision"] = json!("save");
    locked["entry"] = json!("held");
    app.post_expect(RESPOND, locked, 503).await?;
    body["decision"] = json!("once");
    app.post_expect(RESPOND, body.clone(), 200).await?;
    finished(&app, &turns, &body, "Filled both fields").await?;

    let commands = desktop.commands();
    let fills: Vec<_> = commands
        .iter()
        .filter(|c| c.operation == "secret-fill")
        .collect();
    ensure!(fills.len() == 2, "Expected one fill per field");
    for (fill, value, field) in [
        (fills[0], USER, "user-field"),
        (fills[1], PASSWORD, "password-field"),
    ] {
        ensure!(
            fill.args.len() == 5 && fill.args[..4] == ["https://example.org", "", value, field],
            "The helper received the wrong site or field"
        );
    }
    check_provider(&model)?;
    ensure!(
        app.get("/api/vault").await? == json!([]),
        "A one-time login was saved"
    );
    app.shutdown().await?;
    check_private(&std::fs::read(root.database())?)?;
    Ok(())
}

#[tokio::test]
async fn reuse_on_a_later_task_stops_when_the_grant_changes() -> Result<()> {
    use minarbot_testkit::{desktop::DesktopFixture, image};

    let root = TestRoot::new()?;
    let desktop = DesktopFixture::start(image::png(1280, 800, [255; 4])?).await?;
    let model = ScriptedModel::start().await?;
    model.respond(|r| {
        if !r.messages().last().is_some_and(|m| m["role"] == "tool") {
            if r.last_user_text().ends_with("save") {
                return Reply::tool_call(
                    &new_id(),
                    "request_secret",
                    json!({"kind":"login", "reason":"Open bookings.",
                           "origin":"https://example.org","suggestSave":true}),
                );
            }
            return Reply::tool_call(&new_id(), "computer_list_vault", json!({}));
        }
        let answer: Value = serde_json::from_str(&r.last_text()).unwrap_or_default();
        if answer["status"] == "saved" {
            return Reply::text("Saved");
        }
        if answer["entries"] == json!([]) {
            return Reply::text("No grant");
        }
        if answer["entries"][0]["origin"] == "https://example.org" {
            return Reply::tool_call(
                &new_id(),
                "computer_fill_secret",
                json!({"entry":answer["entries"][0]["name"],"which":"password","ref":"password-field"}),
            );
        }
        Reply::text(if answer["status"] == "done" { "Reused" } else { "Unexpected" })
    });
    let app = root
        .start(
            ServerConfig::new()
                .model(&model)
                .option("testKeyring", json!({}))
                .computer_bridge(desktop.bridge())
                .option("desktop", desktop.options(json!({"idleMs":60_000}))),
        )
        .await?;
    let id = new_id();
    let turns = agent(&app, &id).await?;
    let mut body = request(&app, &turns, "Sign in and save").await?;
    body["username"] = json!(USER);
    body["password"] = json!(PASSWORD);
    body["decision"] = json!("save");
    body["entry"] = json!("bookings");
    app.post_expect(RESPOND, body.clone(), 200).await?;
    finished(&app, &turns, &body, "Saved").await?;

    let other = new_id();
    app.post(
        "/api/agents",
        json!({"id":other,"name":"June",
        "model":"fixture","instructions":"Help."}),
    )
    .await?;
    for agent in [&id, &other] {
        app.post(
            &format!("/api/agents/{agent}/computer"),
            json!({"id":new_id(),"revision":0,"enabled":true}),
        )
        .await?;
    }
    app.post(&format!("/api/agents/{id}/computer/start"), json!({}))
        .await?;
    async fn try_again(app: &Server, agent: &str, expected: &str) -> Result<()> {
        let turns = format!("/api/agents/{agent}/turns");
        let turn = new_id();
        app.post(&turns, json!({"id":turn,"text":"Open my bookings again."}))
            .await?;
        finished(app, &turns, &json!({"turn":turn}), expected).await
    }
    try_again(&app, &other, "No grant").await?;
    try_again(&app, &id, "Reused").await?;
    app.post(
        "/api/vault",
        json!({
            "kind":"login", "name":"bookings", "revision":1, "agents":[]
        }),
    )
    .await?;
    try_again(&app, &id, "No grant").await?;
    let commands = desktop.commands();
    let fills: Vec<_> = commands
        .iter()
        .filter(|c| c.operation == "secret-fill")
        .collect();
    ensure!(
        fills.len() == 1 && fills[0].args.get(2).is_some_and(|s| s == PASSWORD),
        "Only the granted agent should have filled the saved password once"
    );
    check_provider(&model)?;
    Ok(())
}

#[tokio::test]
async fn only_my_machine_can_answer_and_the_entry_lives_on_the_agent_host() -> Result<()> {
    use crate::pr_support::{call, first_machine, pair};
    use minarbot_testkit::{server::start_pair, wait::until_value};
    let model = ScriptedModel::start().await?;
    plan(&model);
    let (client, host) = start_pair(
        &TestRoot::new()?,
        ServerConfig::new().option("machines", json!({"healthIntervalMs":200})),
        &TestRoot::new()?,
        ServerConfig::new()
            .model(&model)
            .option("testKeyring", json!({})),
    )
    .await?;
    let agent_id = new_id();
    let turns = agent(&host, &agent_id).await?;
    let (peer, ..) = pair(&client, &host).await?;
    let other = first_machine(&host).await?;
    let prefix = format!(
        "/api/machines/{}/forward",
        peer["id"].as_str().ok_or("machine")?
    );
    let endpoint = format!("{prefix}/secret-requests/respond");
    let access =
        |allowed: bool| json!({"id":new_id(),"environmentId":other["id"],"allowed":allowed});
    call(&host, "/api/machines/agent-access", Some(access(true)), 200).await?;
    until_value(
        "shared access",
        || async { first_machine(&client).await },
        |m| m["agentAccess"] == true,
    )
    .await?;
    let mut answer = request(&host, &turns, "test remote").await?;
    answer["decision"] = json!("save");
    answer["entry"] = json!("remote-login");
    answer["username"] = json!(USER);
    answer["password"] = json!(PASSWORD);
    call(&client, &endpoint, Some(answer.clone()), 404).await?;
    call(&client, &format!("{prefix}/vault"), None, 404).await?;
    ensure!(
        host.get("/api/vault").await? == json!([]),
        "shared peer saved a login"
    );

    let code = call(
        &host,
        "/api/pairing-codes",
        Some(json!({"id":new_id(),"sameOwner":true})),
        200,
    )
    .await?;
    call(
        &client,
        "/api/machines",
        Some(
            json!({"id":new_id(),"environmentId":peer["id"],"sameOwner":true,"code":code["code"]}),
        ),
        200,
    )
    .await?;
    ensure!(
        call(&client, &format!("{prefix}/vault"), None, 200).await? == json!([]),
        "unexpected vault metadata before saving"
    );
    call(
        &client,
        &format!("{prefix}/vault/respond"),
        Some(json!({})),
        404,
    )
    .await?;
    call(
        &host,
        "/api/machines/agent-access",
        Some(access(false)),
        200,
    )
    .await?;
    until_value(
        "revoked",
        || async { first_machine(&client).await },
        |m| m["agentAccess"] == false,
    )
    .await?;
    call(&client, &endpoint, Some(answer.clone()), 403).await?;
    ensure!(
        host.get("/api/vault").await? == json!([]),
        "revoked peer saved a login"
    );
    call(&host, "/api/machines/agent-access", Some(access(true)), 200).await?;
    until_value(
        "restored",
        || async { first_machine(&client).await },
        |m| m["agentAccess"] == true,
    )
    .await?;
    let ack = call(&client, &endpoint, Some(answer.clone()), 200).await?;
    check_private(&serde_json::to_vec(&ack)?)?;
    finished(&host, &turns, &answer, "saved").await?;
    ensure!(
        client.get("/api/vault").await? == json!([]),
        "saved on answering machine"
    );
    let entry = host.get("/api/vault").await?;
    ensure!(
        entry[0]["name"] == "remote-login" && entry[0]["agents"] == json!([agent_id]),
        "wrong owner or grant"
    );
    let forwarded_vault = call(&client, &format!("{prefix}/vault"), None, 200).await?;
    check_private(&serde_json::to_vec(&forwarded_vault)?)?;
    ensure!(
        forwarded_vault[0]["name"] == "remote-login"
            && forwarded_vault[0]["agents"] == json!([agent_id]),
        "owner-paired machine could not read host vault metadata"
    );
    let history = call(
        &client,
        &format!("{prefix}/agents/{agent_id}/turns"),
        None,
        200,
    )
    .await?;
    check_private(&serde_json::to_vec(&history)?)?;
    check_provider(&model)?;
    Ok(())
}
