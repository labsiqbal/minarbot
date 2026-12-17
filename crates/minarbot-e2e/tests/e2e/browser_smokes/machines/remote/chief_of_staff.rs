//! Two-installation browser smokes for remote Chief of Staff card review and
//! private-value requests (#277).
use super::*;
use std::path::Path;

const SUDO_CMD: &str = "sudo sh -c 'DEBIAN_FRONTEND=noninteractive apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y bubblewrap'";
const SUDO_SENTINEL: &str = "BrowserSudoSentinel-7kQ4mN9pL2vR8wX3";

async fn setup_gateway_host(
    page: &Browser,
    server: &Server,
    name: &str,
    chief: &str,
) -> Result<()> {
    page.goto(&server.url("/")).await?;
    page.find("heading", "Set up Minarbot").await?;
    continue_setup(page).await?;
    wait_models(page).await?;
    page.fill("textbox", "Chief of Staff name", chief).await?;
    page.click("button", &format!("Start chatting with {chief}"))
        .await?;
    page.find("textbox", &format!("Message {chief}")).await?;
    page.find("link", &format!("{chief} Chief of Staff"))
        .await?;
    mark_document(page).await?;
    page.click("link", "Machine").await?;
    page.click("button", "Resources").await?;
    page.fill("textbox", "Name", name).await?;
    page.click("button", "Save name").await?;
    page.wait_text("Machine name saved.").await?;
    page.key("Escape").await?;
    page.gone("dialog", "This device").await?;
    page.key("Escape").await?;
    page.gone("heading", "Machines").await?;
    same_document(page, "editing gateway host name").await
}

fn script_chief_of_staff(model: &ScriptedModel) {
    model.respond(|request| {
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
                if parsed["reviewableHere"] == false {
                    let machine = parsed["reviewMachine"].as_str().unwrap_or("Workshop");
                    return Reply::text(format!(
                        "Proposal saved. Review and apply it on {machine}."
                    ));
                }
                if parsed["secretRef"].is_string() {
                    return Reply::text("Received the one-time sudo password privately.");
                }
            }
            return Reply::text(format!("Ready to review: {last_user}"));
        }
        match last_user.as_str() {
            "propose remote agent" => Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "Atlas",
                    "model": "smoke-fast",
                    "instructions": "Help remotely."
                }),
            ),
            "propose cancel agent" => Reply::tool(
                "create_agent",
                json!({
                    "requestId": new_id(),
                    "name": "Temporary",
                    "model": "smoke-fast",
                    "instructions": "Cancelled agent."
                }),
            ),
            "request sudo password" => Reply::tool(
                "request_secret",
                json!({
                    "kind": "secret",
                    "reason": "Install bubblewrap on Workshop.",
                    "command": SUDO_CMD
                }),
            ),
            _ => Reply::text("Ready."),
        }
    });
}

fn assert_nowhere_on_disk(root: &Path, secret: &[u8], label: &str) -> Result<()> {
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

async fn enter_private_value(page: &Browser, value: &str) -> Result<()> {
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
    page.call("Input.insertText", json!({"text": value}))
        .await?;
    Ok(())
}

async fn paired_chief_of_staff(
    name: &str,
    owned: bool,
    journey: impl AsyncFnOnce(&Browser, &Browser, &TestRoot, &TestRoot, &ScriptedModel) -> Result<()>,
) -> Result<()> {
    let model = catalog_model().await?;
    script_chief_of_staff(&model);
    let dist = browser::client_dist()?.to_string_lossy().into_owned();
    let studio_config = ServerConfig::new()
        .real_clock()
        .option("machines", json!({"healthIntervalMs": 120_000}))
        .option("dist", dist.clone())
        .executable("claude", fakes::path(Fake::Claude)?);
    let workshop_config = ServerConfig::new()
        .real_clock()
        .model(&model)
        .option("machines", json!({"healthIntervalMs": 120_000}))
        .option("dist", dist)
        .option("testKeyring", json!({}));
    let studio_root = TestRoot::new()?;
    let workshop_root = TestRoot::new()?;
    let (studio, workshop) =
        start_pair(&studio_root, studio_config, &workshop_root, workshop_config).await?;
    browser::smoke(name, async |page: &Browser| {
        browser::smoke(&format!("{name}-host"), async |other: &Browser| {
            setup(page, &studio, "Studio", "Orion").await?;
            setup_gateway_host(other, &workshop, "Workshop", "Aster").await?;
            other.click("link", "Machine").await?;
            open_pairing_code(other).await?;
            if !owned {
                other.select("Pairing access", "Messages only").await?;
            }
            other.click("button", "Pair on this computer only").await?;
            other.find("region", "One-time pairing code").await?;
            let code = other
                .evaluate("document.querySelector('.machines-code__value').textContent")
                .await?;
            let address = other.find("textbox", "Address").await?;
            let address = other
                .on(address, "function() { return this.value; }")
                .await?;
            page.click("link", "Machine").await?;
            page.click("button", "Add machine").await?;
            page.click("menuitem", "Pair machine").await?;
            page.fill(
                "textbox",
                "Address",
                address.as_str().ok_or("missing address")?,
            )
            .await?;
            page.fill(
                "textbox",
                "Pairing code",
                code.as_str().ok_or("missing code")?,
            )
            .await?;
            page.click("button", "Pair machine").await?;
            page.wait_text("Paired with Workshop.").await?;
            other.wait_text("Paired with Studio.").await?;
            other.gone("dialog", "Show pairing code").await?;
            journey(page, other, &studio_root, &workshop_root, &model).await
        })
        .await
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_paired_machine_applies_cancels_and_completes_private_value_cards() -> Result<()> {
    paired_chief_of_staff(
        "remote-chief-owner",
        true,
        async |page, other, studio_root, workshop_root, model| {
            page.click("link", "Open workspace").await?;
            page.click("link", "Aster Chief of Staff").await?;
            page.find("textbox", "Message Aster").await?;

            // 1. Apply a Chief of Staff proposal card from Studio.
            page.fill("textbox", "Message Aster", "propose remote agent")
                .await?;
            page.key("Enter").await?;
            page.find("heading", "Create agent").await?;
            page.find("button", "Apply").await?;
            page.find("button", "Cancel").await?;
            page.click("button", "Apply").await?;
            page.wait_text("Applied").await?;
            page.wait_text("Reviewed from Studio").await?;
            page.find("link", "Agents 1").await?;

            // Workshop also reflects Applied + Reviewed from Studio.
            other.click("button", "Close settings").await?;
            other.wait_text("Applied").await?;
            other.wait_text("Reviewed from Studio").await?;

            // 2. Cancel a second Chief of Staff proposal card from Studio.
            page.fill("textbox", "Message Aster", "propose cancel agent")
                .await?;
            page.key("Enter").await?;
            page.find("button", "Cancel").await?;
            page.click("button", "Cancel").await?;
            page.wait_text("Cancelled").await?;
            page.find("link", "Agents 1").await?;

            // 3. Complete a private-value host-repair card from Studio; value never reaches disk.
            page.fill("textbox", "Message Aster", "request sudo password")
                .await?;
            page.key("Enter").await?;
            page.find("region", "Private request").await?;
            page.wait_text("Install bubblewrap on Workshop.").await?;
            enter_private_value(page, SUDO_SENTINEL).await?;
            page.click("button", "Use once").await?;
            page.wait_text("Provided for this task").await?;
            page.wait_text("Received the one-time sudo password privately.")
                .await?;

            let browser_state = page
                .evaluate(
                    "JSON.stringify([document.body.innerText, localStorage, sessionStorage,
                      history.state, [...document.querySelectorAll('input,textarea')].map(e => e.value)])",
                )
                .await?;
            ensure!(
                !browser_state.to_string().contains(SUDO_SENTINEL),
                "private value retained in browser state"
            );
            for req in model.requests() {
                ensure!(
                    !req.body.to_string().contains(SUDO_SENTINEL),
                    "private value reached model"
                );
            }
            assert_nowhere_on_disk(studio_root.path(), SUDO_SENTINEL.as_bytes(), "Studio")?;
            assert_nowhere_on_disk(workshop_root.path(), SUDO_SENTINEL.as_bytes(), "Workshop")?;
            same_document(page, "remote Chief of Staff review").await?;
            Ok(())
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn non_owner_machine_sees_read_only_chief_of_staff_card_with_machine_hint() -> Result<()> {
    paired_chief_of_staff(
        "remote-chief-shared",
        false,
        async |page, other, _, _, _| {
            // Enable agent access on Workshop without owner-code pairing.
            other.click("button", "Open Studio").await?;
            other.click("switch", "Agent access").await?;
            page.click("link", "Open workspace").await?;
            page.click("link", "Aster Chief of Staff").await?;
            page.find("textbox", "Message Aster").await?;

            page.fill("textbox", "Message Aster", "propose remote agent")
                .await?;
            page.key("Enter").await?;
            page.find("heading", "Create agent").await?;
            page.wait_text("Ready for review").await?;
            page.wait_text("paired without an owner code").await?;
            page.wait_text("review this change on Workshop").await?;
            page.wait_text("Review and apply it on Workshop.").await?;
            page.gone("button", "Apply").await?;
            page.gone("button", "Cancel").await?;
            same_document(page, "read-only shared Chief of Staff review").await?;
            Ok(())
        },
    )
    .await
}
