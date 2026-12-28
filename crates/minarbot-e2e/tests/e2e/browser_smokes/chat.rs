//! Chat smokes: sending a message, composer attachments and file transfers.

use super::*;

mod agent_browser;
mod any_text;
mod chief_of_staff_approvals;
mod chief_of_staff_conversations;
mod composer_size;
mod computer;
mod continue_after_apply;
mod copy;
mod development;
mod drafts;
mod find;
mod frames;
mod handoff_status;
mod learning;
mod links;
mod markdown;
mod monitor;
mod needs_you;
mod notices;
mod parallel;
mod private_inputs;
mod remote;
mod send_stop;
mod steps;
mod tasks;
mod timeline;
mod transcript;
mod transfer;
mod voice;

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
        page.find("heading", "Meet your Chief of Staff").await?;
        wait_models(page).await?;
        page.fill("textbox", "Chief of Staff name", "Smoke Agent")
            .await?;
        page.click("button", "Start chatting with Smoke Agent")
            .await?;
        until("agent page", || async {
            Ok((!page.url().await?.contains("/welcome")).then_some(()))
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
        // An agent without a picture shows its mascot, not its initial.
        let faces = page
            .evaluate("[...document.querySelectorAll('.bs-avatar')].filter(avatar => avatar.closest('.sidebar, .conversation-header, .chat-header, header')).map(avatar => [!!avatar.querySelector('svg path[fill]'), avatar.textContent.trim()])")
            .await?;
        ensure!(
            faces.as_array().is_some_and(|faces| !faces.is_empty()
                && faces.iter().all(|face| face == &json!([true, ""]))),
            "avatars: {faces}"
        );
        // Every visible tab in the right-panel header has a rendered SVG icon
        // with non-zero dimensions (including the Chief of Staff Monitor tab).
        let tab_icons = page
            .evaluate(
                "[...document.querySelectorAll('.right-panel__header [role=tab]')] \
                 .filter(tab => !tab.hidden) \
                 .map(tab => { \
                   const svg = tab.querySelector('.appearance-icon > svg'); \
                   const rect = svg ? svg.getBoundingClientRect() : null; \
                   return [ \
                     tab.getAttribute('title') || tab.textContent.trim(), \
                     rect ? Math.round(rect.width) : 0, \
                     rect ? Math.round(rect.height) : 0, \
                   ]; \
                 })",
            )
            .await?;
        let tab_icons = tab_icons.as_array().ok_or("tab icons array")?;
        ensure!(
            tab_icons
                .iter()
                .any(|entry| entry.get(0) == Some(&json!("Monitor"))),
            "expected Monitor tab in Chief of Staff panel header: {tab_icons:?}"
        );
        let first_size = tab_icons
            .first()
            .and_then(|entry| Some((entry.get(1)?.as_u64()?, entry.get(2)?.as_u64()?)))
            .ok_or("missing panel tab icon")?;
        ensure!(
            first_size.0 > 0
                && first_size.1 > 0
                && tab_icons.iter().all(|entry| {
                    entry.get(1).and_then(Value::as_u64) == Some(first_size.0)
                        && entry.get(2).and_then(Value::as_u64) == Some(first_size.1)
                }),
            "every visible panel tab needs a matching non-zero icon: {tab_icons:?}"
        );
        let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
            .map(std::path::PathBuf::from)
            .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
        capture_themes(page, &artifacts, "agent-mascots").await?;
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

/// An image pasted while a message is still sending waits and attaches to the next one.
#[tokio::test]
async fn image_pasted_while_sending_attaches_to_the_next_message() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text("Got it."));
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
    browser::smoke("paste-while-sending", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.evaluate(&format!("({})('/turns', 'POST')", settings::HOLD_REQUESTS))
            .await?;
        page.fill_element(composer, "First message").await?;
        page.key("Enter").await?;
        page.find("button", "Sending...").await?;
        page.evaluate(&format!(
            "(() => {{ const data = new DataTransfer(); \
             data.items.add(new File([new Uint8Array([{bytes}])], 'pasted.png', {{ type: 'image/png' }})); \
             document.getElementById('message').dispatchEvent(new ClipboardEvent('paste', \
                 {{ clipboardData: data, bubbles: true, cancelable: true }})); return true; }})()"
        ))
        .await?;
        page.evaluate("window.__release()").await?;
        page.wait_text("Got it.").await?;
        let group = page.find("group", "Composer attachments").await?;
        page.find_in("image", "pasted.png", Some(group)).await?;
        Ok(())
    })
    .await
}

/// Distance in pixels from the transcript's scroll position to its end.
const TRANSCRIPT_GAP: &str = "(() => { const node = document.querySelector('.transcript'); \
    return node ? node.scrollHeight - node.clientHeight - node.scrollTop : -1; })()";

#[tokio::test]
async fn transcript_follows_each_new_message_to_the_end() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| {
        let asked = request.last_user_text();
        let mut deltas = (1..=40)
            .map(|line| format!("Line {line} of a long answer.\n\n"))
            .collect::<Vec<_>>();
        deltas.push(format!("Answered: {}", asked.trim()));
        Reply::deltas(deltas)
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("transcript-follow", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let at_end = async |label: &str| {
            until(label, || async {
                let gap = page.evaluate(TRANSCRIPT_GAP).await?;
                Ok(gap
                    .as_f64()
                    .filter(|gap| (0.0..2.0).contains(gap))
                    .map(|_| ()))
            })
            .await
        };
        // Messages sent here, then one sent elsewhere that arrives live.
        for round in 1..=3 {
            let composer = page.find("textbox", "Message Smoke Agent").await?;
            page.fill_element(composer, &format!("Question {round}"))
                .await?;
            page.key("Enter").await?;
            page.wait_text(&format!("Answered: Question {round}"))
                .await?;
            at_end(&format!("transcript end after reply {round}")).await?;
        }
        app.post(
            &format!("/api/agents/{agent}/turns"),
            json!({"id": new_id(), "text": "Question from another device"}),
        )
        .await?;
        page.wait_text("Answered: Question from another device")
            .await?;
        at_end("transcript end after a message from elsewhere").await?;
        // Scrolling up to read stops the following until the end is back.
        let center = page
            .evaluate("(() => { const box = document.querySelector('.transcript').getBoundingClientRect(); \
                return [box.x + box.width / 2, box.y + box.height / 2]; })()")
            .await?;
        page.call(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseWheel", "x": center[0], "y": center[1], "deltaX": 0, "deltaY": -100_000}),
        )
        .await?;
        until("transcript at the top", || async {
            let top = page.evaluate("document.querySelector('.transcript').scrollTop").await?;
            Ok((top == 0).then_some(()))
        })
        .await?;
        page.find("button", "Jump to latest").await?;
        app.post(
            &format!("/api/agents/{agent}/turns"),
            json!({"id": new_id(), "text": "Question while reading"}),
        )
        .await?;
        page.wait_text("Answered: Question while reading").await?;
        let top = page
            .evaluate("document.querySelector('.transcript').scrollTop")
            .await?;
        ensure!(top == 0, "the transcript moved while reading: {top}");
        Ok(())
    })
    .await
}

/// A queued message sent with **Send now** joins the running reply: the
/// agent answers it in the same turn, without stopping.
#[tokio::test]
async fn send_now_adds_a_queued_message_to_the_running_reply() -> Result<()> {
    add_to_running_reply("send-now-steer", async |page| {
        page.key("Enter").await?;
        let queued = page
            .find("listitem", "Queued message: Cover the edge case too")
            .await?;
        let send = page.find_in("button", "Send now", Some(queued)).await?;
        let title = page.on(send, "function() { return this.title; }").await?;
        ensure!(
            title == "Add this message to the current reply",
            "Send now title: {title}"
        );
        ensure!(
            page.on(
                send,
                "function() { return !!this.querySelector('svg.steer-icon'); }"
            )
            .await?
                == true,
            "missing steer icon on the queued message"
        );
        if let Some(directory) = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS") {
            page.screenshot(&std::path::PathBuf::from(directory).join("queue-steer.png"))
                .await?;
        }
        page.click_element(send).await
    })
    .await
}

#[tokio::test]
async fn steer_adds_a_draft_directly_to_the_running_reply() -> Result<()> {
    add_to_running_reply("composer-steer", async |page| {
        page.click("button", "Steer").await
    })
    .await
}

#[tokio::test]
async fn steer_shortcuts_add_a_draft_to_the_running_reply() -> Result<()> {
    for (name, modifiers) in [("ctrl-enter-steer", 2), ("cmd-enter-steer", 4)] {
        add_to_running_reply(name, async |page| {
            for kind in ["keyDown", "keyUp"] {
                page.call(
                    "Input.dispatchKeyEvent",
                    json!({"type":kind, "key":"Enter", "code":"Enter",
                        "windowsVirtualKeyCode":13, "modifiers":modifiers}),
                )
                .await?;
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

async fn add_to_running_reply(
    name: &str,
    submit: impl AsyncFnOnce(&Browser) -> Result<()>,
) -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    // The first reply lasts until the steer joined it.
    let joined = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gate = joined.clone();
    model.respond(move |request| {
        if request.mentions("Cover the edge case too") {
            Reply::text("Covered the edge case too.")
        } else {
            Reply::deltas(["Working on the main case."]).until(gate.clone())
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
    browser::smoke(name, async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Handle the main case").await?;
        page.key("Enter").await?;
        model.wait_calls(1).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Cover the edge case too").await?;
        let steer = page.find("button", "Steer").await?;
        ensure!(page.on(steer, "function() { return !!this.querySelector('svg.steer-icon'); }").await? == true,
            "missing steer icon in composer");
        submit(page).await?;
        page.gone("listitem", "Queued message: Cover the edge case too")
            .await?;
        joined.store(true, std::sync::atomic::Ordering::SeqCst);
        page.wait_text("Covered the edge case too.").await?;
        let asked = model.requests();
        ensure!(
            asked.len() == 2 && asked[1].last_user_text() == "Cover the edge case too",
            "model requests: {:?}",
            asked
                .iter()
                .map(|request| request.last_user_text())
                .collect::<Vec<_>>()
        );
        page.wait_no_text("Stopped for restart").await?;
        let layout = page
            .evaluate(
                "(() => { const turns = [...document.querySelectorAll('article.turn-block')]; \
                 const bubbles = turns[0] ? [...turns[0].querySelectorAll('.human-bubble')].map(node => node.textContent) : []; \
                 const added = turns[0]?.querySelector('[aria-label=\"Added while replying\"]'); \
                 const reply = turns[0]?.querySelector('.agent-message'); \
                 return { turns: turns.length, bubbles, before: !!added && !!reply && !!(added.compareDocumentPosition(reply) & Node.DOCUMENT_POSITION_FOLLOWING) }; })()",
            )
            .await?;
        ensure!(
            layout == json!({"turns": 1, "bubbles": ["Handle the main case", "Cover the edge case too"], "before": true}),
            "transcript layout: {layout}"
        );
        capture_themes(page, &artifacts, name).await?;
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
        page.phone(360, 800).await?;
        page.evaluate("document.querySelector('.a2ui-choices').scrollIntoView({block:'center'})")
            .await?;
        fits(page, "interactive form on a phone").await?;
        capture_themes(page, &artifacts, "a2ui-phone").await?;
        let fits_choices = page
            .evaluate(
                r#"(() => {
            const choices = document.querySelector('.a2ui-choices');
            const legend = choices.querySelector('legend').getBoundingClientRect();
            const list = choices.querySelector('.a2ui-choice-list');
            return list.getBoundingClientRect().top - legend.bottom === 8 &&
                list.scrollWidth <= list.clientWidth && choices.scrollWidth <= choices.clientWidth;
        })()"#,
            )
            .await?;
        ensure!(fits_choices == true, "choice picker spacing or overflow");
        page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": 1280, "height": 1180, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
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
