use super::*;

async fn check_permission(page: &Browser, expected: &str) -> Result<()> {
    let field = page.find("combobox", "Permission access").await?;
    let actual = page.on(field, "function() { return this.value; }").await?;
    ensure!(actual == expected, "expected {expected}, got {actual}");
    Ok(())
}

#[tokio::test]
async fn changing_provider_keeps_agent_permissions_on_phone() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let home = root.dir("claude-home")?;
    std::fs::write(home.join(".credentials.json"), "{}")?;
    app.post_expect(
        "/api/provider-instances",
        json!({"id": new_id(), "instanceId": "smoke-claude", "kind": "claude",
            "displayName": "Smoke Claude", "enabled": true,
            "binaryPath": fakes::path(Fake::Claude)?, "homePath": home}),
        201,
    )
    .await?;
    minarbot_testkit::providers::AgentSpec::new("Existing")
        .instance("smoke-codex")
        .field("model", MODELS[0])
        .create(&app)
        .await?;

    browser::smoke("agent-permissions", async |page: &Browser| {
        page.phone(390, 844).await?;
        page.goto(&app.url("/agents")).await?;
        page.click("button", "New agent").await?;
        page.click("radio", "Manual").await?;
        page.fill("textbox", "Name", "Editor").await?;
        page.wait_text("Smoke Claude").await?;
        let provider = page.find("combobox", "Provider instance").await?;
        ensure!(
            page.on(provider, "function() { return this.value; }")
                .await?
                == "",
            "expected a choice of providers"
        );
        check_permission(page, "bypass").await?;
        page.select("Permission access", "Ask before sensitive actions")
            .await?;
        page.select("Provider instance", "Smoke Codex").await?;
        wait_models(page).await?;
        check_permission(page, "ask").await?;
        page.select("Model", MODELS[1]).await?;
        check_permission(page, "ask").await?;
        page.click("button", "Create agent").await?;
        page.find("textbox", "Message Editor").await?;
        page.reload().await?;
        page.click("button", "Actions for Editor").await?;
        page.click("menuitem", "Edit").await?;
        page.click("tab", "Model").await?;
        page.wait_text("Smoke Claude").await?;
        check_permission(page, "ask").await?;
        page.select("Provider instance", "Smoke Claude").await?;
        wait_models(page).await?;
        check_permission(page, "ask").await?;
        page.select("Permission access", "Auto-approve workspace edits")
            .await?;
        page.select("Provider instance", "Smoke Codex").await?;
        wait_models(page).await?;
        check_permission(page, "auto_edits").await
    })
    .await
}
