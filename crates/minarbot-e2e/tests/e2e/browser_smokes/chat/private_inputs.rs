//! Sign-in details belong in a private card even when Computer is off.
//! The owner alone chooses between a single use, a grant and declining.
use super::*;

#[cfg(target_os = "linux")]
mod site;

const USERNAME: &str = "dummy-user-5ad71";
const PASSWORD: &str = "dummy-password-7f2ec";

async fn request(page: &Browser, message: &str) -> Result<()> {
    page.fill("textbox", "Message Smoke Agent", message).await?;
    page.key("Enter").await?;
    page.find("region", "Private request").await?;
    page.wait_text("https://example.org").await?;
    page.wait_text("Your agent suggests saving").await?;
    ensure!(
        page.text().await?.matches("Waiting for your input").count() == 1,
        "The pending card should have a single status"
    );
    let check = page.find("checkbox", "Save to Vault").await?;
    ensure!(
        page.on(check, "function() { return this.checked; }")
            .await?
            == false,
        "A suggestion must not grant access"
    );
    page.find("button", "Use once").await?;
    Ok(())
}

async fn fill_private(page: &Browser) -> Result<()> {
    page.fill("textbox", "Username", USERNAME).await?;
    enter_secret(page, PASSWORD).await
}

async fn enter_secret(page: &Browser, value: &str) -> Result<()> {
    // Password inputs have no implicit ARIA role.
    let focused = page
        .evaluate(
            "(() => {
        const input = document.querySelector('.private-request input[type=password]');
        input?.focus();
        return !!input && document.activeElement === input;
    })()",
        )
        .await?;
    ensure!(focused == true, "Password field is inaccessible");
    page.call("Input.insertText", json!({"text":value})).await?;
    Ok(())
}

async fn no_private_values(page: &Browser, model: &ScriptedModel) -> Result<()> {
    let storage = page
        .evaluate(
            "JSON.stringify([document.body.innerText, localStorage, sessionStorage,
              history.state, [...document.querySelectorAll('input,textarea')].map(e => e.value)])",
        )
        .await?;
    for value in [USERNAME, PASSWORD] {
        ensure!(
            !storage.to_string().contains(value),
            "input retained on page"
        );
        for call in model.requests() {
            ensure!(
                !call.body.to_string().contains(value),
                "input reached the model"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn credentials_stay_out_of_messages_and_only_a_checked_box_grants_reuse() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|r| {
        if r.messages()
            .last()
            .is_some_and(|last| last["role"] == "tool")
        {
            let result: Value = serde_json::from_str(&r.last_text()).unwrap_or_default();
            return Reply::text(match result["status"].as_str() {
                Some("provided") => "Single use confirmed.",
                Some("saved") => "Reuse confirmed.",
                Some("declined") => "Request declined.",
                _ => "Unexpected private result.",
            });
        }
        Reply::tool_call(
            &new_id(),
            "request_secret",
            json!({
                "kind":"login","reason":"Sign in to check your bookings.",
                "origin":"https://example.org","suggestSave":true,"entry":"bookings"
            }),
        )
    });
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let app = root
        .start(
            ServerConfig::new()
                .option("dist", dist)
                .option("testKeyring", json!({})),
        )
        .await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let id = agent["id"].as_str().ok_or("agent id")?;
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    browser::smoke("private-input", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{id}"))).await?;
        request(page,"Sign me in for this visit.").await?;
        page.screenshot(&artifacts.join("private-desktop.png")).await?;
        fill_private(page).await?;
        page.click("button","Use once").await?;
        page.wait_text("Single use confirmed.").await?;
        page.wait_text("Provided for this task").await?;
        no_private_values(page,&model).await?;
        ensure!(app.get("/api/vault").await?==json!([]),"single use persisted");

        // An open desktop detail panel becomes a full-screen drawer on a phone.
        page.click("button", "Close details").await?;
        page.phone(375,812).await?;
        request(page,"I need to return frequently.").await?;
        page.click("checkbox","Save to Vault").await?;
        page.fill("textbox","Vault name","work-bookings").await?;
        page.wait_text("Allow Smoke Agent to reuse this entry").await?;
        let fits = page.evaluate(
            "document.documentElement.scrollWidth <= innerWidth &&
             [...document.querySelectorAll('.private-request, .private-request input, .private-request button')]
                 .every(el => el.getBoundingClientRect().right <= innerWidth)",
        ).await?;
        ensure!(fits==true,"private request overflows the phone");
        page.screenshot(&artifacts.join("private-phone.png")).await?;
        fill_private(page).await?;
        page.click("button","Save and use").await?;
        page.wait_text("Reuse confirmed.").await?;
        page.wait_text("Saved to Vault").await?;
        page.reload().await?;
        page.wait_text("Saved to Vault").await?;
        no_private_values(page,&model).await?;

        request(page,"Check the bookings again.").await?;
        page.click("checkbox","Save to Vault").await?;
        page.fill("textbox","Vault name","work-bookings").await?;
        fill_private(page).await?;
        page.click("button","Save and use").await?;
        page.wait_text("That name is already in Vault. Choose another name.").await?;
        ensure!(page.take_problems()==[format!("HTTP 409: POST {}",app.url("/api/secret-requests/respond"))],
            "Only the duplicate name should fail");
        until("focus on the duplicate name so the owner can correct it", || async {
            let can_edit = page.evaluate(
                "document.activeElement === document.querySelector('.private-request__vault input')
                 && document.activeElement.selectionStart === 0
                 && document.activeElement.selectionEnd === document.activeElement.value.length",
            ).await?;
            Ok((can_edit == true).then_some(()))
        }).await?;
        page.call("Input.insertText",json!({"text":"another-booking"})).await?;
        page.wait_no_text("That name is already in Vault. Choose another name.").await?;
        page.click("button","Decline").await?;
        page.wait_text("Request declined.").await?;
        no_private_values(page,&model).await?;
        page.goto(&app.url("/settings/vault")).await?;
        page.wait_text("work-bookings").await?;
        let entries=app.get("/api/vault").await?;
        ensure!(entries.as_array().is_some_and(|e|e.len()==1)
            && entries[0]["name"]=="work-bookings" && entries[0]["revision"]==1
            && entries[0]["agents"]==json!([id]),
            "unexpected grant");
        no_private_values(page,&model).await?;
        Ok(())
    }).await
}

#[tokio::test]
async fn the_chief_can_request_a_code_in_chat_without_computer_or_vault() -> Result<()> {
    const CODE: &str = "79316058";
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|r| {
        if r.called("request_secret") {
            return Reply::text("Code received.");
        }
        if !r.tool_names().iter().any(|t| t == "request_secret") {
            return Reply::text("No private request tool.");
        }
        Reply::tool_call(
            &new_id(),
            "request_secret",
            json!({"kind":"code", "reason":"Confirm this sign-in.", "origin":"https://example.org"}),
        )
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    browser::smoke("private-code", async |page: &Browser| {
        page.goto(&app.url("/")).await?;
        page.find("heading", "Set up Minarbot").await?;
        continue_setup(page).await?;
        page.find("heading", "Meet your Chief of Staff").await?;
        wait_models(page).await?;
        page.fill("textbox", "Chief of Staff name", "Ember").await?;
        page.click("button", "Start chatting with Ember").await?;
        page.fill("textbox", "Message Ember", "Request a code for this visit.")
            .await?;
        page.key("Enter").await?;
        page.find("region", "Private request").await?;
        page.wait_text("One-time code").await?;
        page.gone("checkbox", "Save to Vault").await?;
        page.gone("textbox", "Username").await?;
        enter_secret(page, CODE).await?;
        page.click("button", "Use once").await?;
        page.wait_text("Code received.").await?;
        page.wait_text("Provided for this task").await?;
        page.reload().await?;
        page.wait_text("Provided for this task").await?;
        ensure!(app.get("/api/vault").await? == json!([]), "Code was saved");
        ensure!(
            model
                .requests()
                .iter()
                .all(|r| !r.body.to_string().contains(CODE)),
            "Code reached the model"
        );
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_can_answer_on_a_phone_for_the_machine_that_runs_the_agent() -> Result<()> {
    use crate::pr_support::{call, first_machine};
    use minarbot_testkit::server::start_pair;
    let remote = catalog_model().await?;
    remote.respond(|call| {
        if call.called("request_secret") {
            Reply::text("Remote sign-in received.")
        } else {
            Reply::tool_call(
                &new_id(),
                "request_secret",
                json!({
                    "kind":"login","origin":"https://example.org","reason":"Connect to bookings.",
                    "suggestSave":true,"entry":"bookings"
                }),
            )
        }
    });
    let (a, b) = (TestRoot::new()?, TestRoot::new()?);
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let config = ServerConfig::new()
        .option("testKeyring", json!({}))
        .option("dist", dist)
        .option("machines", json!({"healthIntervalMs":500}));
    let (here, there) = start_pair(&a, config.clone(), &b, config).await?;
    seed_instance(&there, &b, &remote).await?;
    let profile = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&there)
        .await?;
    let agent = profile["id"].as_str().ok_or("id")?;
    let code = call(
        &there,
        "/api/pairing-codes",
        Some(json!({"id":new_id(),"sameOwner":true})),
        200,
    )
    .await?;
    call(
        &here,
        "/api/machines",
        Some(json!({"id":new_id(),"origin":there.origin(),"code":code["code"],"sameOwner":true})),
        200,
    )
    .await?;
    let machine = first_machine(&here).await?;
    let id = machine["id"].as_str().ok_or("machine id")?;
    let label = machine["name"].as_str().ok_or("machine name")?;
    browser::smoke("private-remote", async |page: &Browser| {
        page.phone(375, 812).await?;
        page.goto(&here.url(&format!("/machines/{id}/agents/{agent}")))
            .await?;
        request(page, "Ask for the remote login.").await?;
        page.wait_text(&format!("Smoke Agent on {label}")).await?;
        fill_private(page).await?;
        page.click("checkbox", "Save to Vault").await?;
        page.reload().await?;
        page.find("button", "Use once").await?;
        no_private_values(page, &remote).await?;
        fill_private(page).await?;
        page.click("checkbox", "Save to Vault").await?;
        page.click("button", "Save and use").await?;
        page.wait_text("Remote sign-in received.").await?;
        page.wait_text("Saved to Vault").await?;
        no_private_values(page, &remote).await?;
        ensure!(
            here.get("/api/vault").await? == json!([]),
            "login saved locally"
        );
        let entries = there.get("/api/vault").await?;
        ensure!(
            entries[0]["name"] == "bookings" && entries[0]["agents"] == json!([agent]),
            "missing remote grant"
        );
        Ok(())
    })
    .await
}
