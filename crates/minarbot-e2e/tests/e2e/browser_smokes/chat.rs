//! Chat smokes: sending a message and composer attachments.

use super::*;

#[tokio::test]
async fn chat_creates_an_agent_streams_a_reply_and_keeps_history() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::deltas(["Pong ", "from the ", "smoke model."]));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    browser::smoke("chat", async |page: &Browser| {
        page.goto(&app.url("/")).await?;
        page.find("heading", "Set up Minarbot").await?;
        continue_setup(page).await?;
        wait_models(page).await?;
        page.fill("textbox", "Name", "Smoke Agent").await?;
        page.click("button", "Create agent").await?;
        page.find("heading", "Set up a project").await?;
        page.gone("textbox", "Name").await?;
        page.click("button", "Skip").await?;
        until("agent page", || async {
            Ok(page.url().await?.contains("/agents/").then_some(()))
        })
        .await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Ping from the smoke").await?;
        page.key("Enter").await?;
        page.wait_text("Pong from the smoke model.").await?;
        let asked = model.requests();
        ensure!(
            asked.len() == 1 && asked[0].last_user_text().contains("Ping from the smoke"),
            "model requests: {:?}",
            asked
                .iter()
                .map(|request| request.last_user_text())
                .collect::<Vec<_>>()
        );
        page.reload().await?;
        page.wait_text("Ping from the smoke").await?;
        page.wait_text("Pong from the smoke model.").await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn pasted_image_shows_a_thumbnail_in_the_composer_and_removes() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let bytes = minarbot_testkit::image::png(40, 30, [40, 120, 220, 255])?;
    let bytes = bytes
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    browser::smoke("composer-thumbnail", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.find("textbox", "Message Smoke Agent").await?;
        page.evaluate(&format!(
            "(() => {{ const data = new DataTransfer(); \
             data.items.add(new File([new Uint8Array([{bytes}])], 'pasted.png', {{ type: 'image/png' }})); \
             const box = document.getElementById('message'); box.focus(); \
             box.dispatchEvent(new ClipboardEvent('paste', {{ clipboardData: data, bubbles: true, cancelable: true }})); \
             return true; }})()"
        ))
        .await?;
        let group = page.find("group", "Composer attachments").await?;
        page.find_in("image", "pasted.png", Some(group)).await?;
        until("the thumbnail image to load", || async {
            let loaded = page
                .evaluate("document.querySelector('.composer-attachment__image')?.naturalWidth ?? 0")
                .await?;
            Ok((loaded.as_u64() == Some(40)).then_some(()))
        })
        .await?;
        page.click("button", "Remove pasted.png").await?;
        page.gone("image", "pasted.png").await?;
        Ok(())
    })
    .await
}

/// A trip planner with most of the basic catalog, waiting for its button.
fn trip_surface() -> Value {
    json!({"messages": [{"version": "1.0", "createSurface": {"surfaceId": "trip",
    "dataModel": {"form": {"city": "Bandung", "nights": 3, "breakfast": true, "interests": ["food"]},
        "hotels": [{"name": "Hotel Braga", "price": "Rp 850.000 / night"},
            {"name": "Dago Hills Lodge", "price": "Rp 1.200.000 / night"}]},
    "components": [
        {"id": "root", "component": "Column", "children": ["head", "summary", "fields", "interests", "nights", "breakfast", "divider", "hotels_title", "hotels", "actions"]},
        {"id": "head", "component": "Column", "children": ["title", "subtitle"]},
        {"id": "title", "component": "Text", "text": "Plan your Bandung trip", "variant": "h2"},
        {"id": "subtitle", "component": "Text", "text": "Pick a few details and I will draft the itinerary.", "variant": "caption"},
        {"id": "summary", "component": "Row", "align": "center", "children": ["summary_icon", "summary_text"]},
        {"id": "summary_icon", "component": "Icon", "name": "calendarToday"},
        {"id": "summary_text", "component": "Text", "text": {"@call": "formatString", "args": {"value": "${/form/nights} nights in ${/form/city}"}}},
        {"id": "fields", "component": "Row", "children": ["city", "date"]},
        {"id": "city", "component": "TextField", "label": "City", "value": {"@path": "/form/city"}, "weight": 1},
        {"id": "date", "component": "DateTimeInput", "label": "Arrival", "value": {"@path": "/form/date"}, "enableDate": true, "weight": 1},
        {"id": "interests", "component": "ChoicePicker", "label": "Interests", "variant": "multipleSelection", "displayStyle": "chips",
            "value": {"@path": "/form/interests"},
            "options": [{"label": "Food", "value": "food"}, {"label": "Nature", "value": "nature"}, {"label": "Museums", "value": "museums"}, {"label": "Shopping", "value": "shopping"}]},
        {"id": "nights", "component": "Slider", "label": "Nights", "min": 1, "max": 7, "steps": 6, "value": {"@path": "/form/nights"}},
        {"id": "breakfast", "component": "CheckBox", "label": "Include breakfast", "value": {"@path": "/form/breakfast"}},
        {"id": "divider", "component": "Divider"},
        {"id": "hotels_title", "component": "Text", "text": "Where to stay", "variant": "h4"},
        {"id": "hotels", "component": "List", "children": {"componentId": "hotel", "path": "/hotels"}},
        {"id": "hotel", "component": "Card", "child": "hotel_row"},
        {"id": "hotel_row", "component": "Row", "align": "center", "justify": "spaceBetween", "children": ["hotel_text", "hotel_pick"]},
        {"id": "hotel_text", "component": "Column", "children": ["hotel_name", "hotel_price"]},
        {"id": "hotel_name", "component": "Text", "text": {"@path": "name"}},
        {"id": "hotel_price", "component": "Text", "text": {"@path": "price"}, "variant": "caption"},
        {"id": "hotel_pick", "component": "Button", "child": "hotel_pick_label", "variant": "borderless",
            "action": {"event": {"name": "hotel", "context": {"name": {"@path": "name"}}}}},
        {"id": "hotel_pick_label", "component": "Text", "text": "Choose"},
        {"id": "actions", "component": "Row", "justify": "end", "children": ["later", "plan"]},
        {"id": "later", "component": "Button", "child": "later_label", "action": {"event": {"name": "later", "context": {}}}},
        {"id": "later_label", "component": "Text", "text": "Not now"},
        {"id": "plan", "component": "Button", "child": "plan_label", "variant": "primary",
            "action": {"event": {"name": "plan", "context": {"city": {"@path": "/form/city"}}}}},
        {"id": "plan_label", "component": "Row", "align": "center", "children": ["plan_icon", "plan_text"]},
        {"id": "plan_icon", "component": "Icon", "name": "send"},
        {"id": "plan_text", "component": "Text", "text": "Plan trip"}
    ]}}]})
}

/// An agent's A2UI surface renders with the basic catalog's look, takes
/// input and sends the pressed button back.
#[tokio::test]
async fn a2ui_surface_renders_takes_input_and_sends_its_action() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| {
        if request.called("show_surface") {
            Reply::text("Planning the trip now.")
        } else {
            Reply::tool_call("surface", "show_surface", trip_surface())
        }
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    browser::smoke("a2ui-surface", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Help me plan a trip").await?;
        page.key("Enter").await?;
        let surface = page.find("group", "trip").await?;
        page.find_in("heading", "Plan your Bandung trip", Some(surface))
            .await?;
        page.fill("textbox", "City", "Lembang").await?;
        page.wait_text("3 nights in Lembang").await?;
        page.click("button", "Nature").await?;
        // A taller window shows the whole surface in one screenshot.
        page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": 1280, "height": 1180, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
        page.evaluate("document.querySelector('.a2ui-surface').scrollIntoView({block: 'center'})")
            .await?;
        capture_themes(page, &artifacts, "a2ui-surface").await?;
        page.click("button", "Plan trip").await?;
        page.wait_text("Planning the trip now.").await?;
        page.wait_text("Sent").await?;
        capture_themes(page, &artifacts, "a2ui-surface-sent").await?;
        let result = model
            .requests()
            .last()
            .and_then(|request| request.tool_results().last().cloned())
            .unwrap_or_default();
        let result: Value = serde_json::from_str(result["content"].as_str().unwrap_or("{}"))?;
        ensure!(
            result["action"]["name"] == "plan" && result["action"]["context"]["city"] == "Lembang",
            "surface result: {result}"
        );
        Ok(())
    })
    .await
}
