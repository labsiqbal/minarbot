//! Chat smokes: sending a message and composer attachments.

use super::*;

mod remote;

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
        // An agent without a picture shows its mascot, not its initial.
        let faces = page
            .evaluate("[...document.querySelectorAll('.bs-avatar')].filter(avatar => avatar.closest('.sidebar, .conversation-header, .chat-header, header')).map(avatar => [!!avatar.querySelector('svg path[fill]'), avatar.textContent.trim()])")
            .await?;
        ensure!(
            faces.as_array().is_some_and(|faces| !faces.is_empty()
                && faces.iter().all(|face| face == &json!([true, ""]))),
            "avatars: {faces}"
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
        page.evaluate("document.querySelector('.transcript').scrollTop = 0")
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
    browser::smoke("send-now-steer", async |page: &Browser| {
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Handle the main case").await?;
        page.key("Enter").await?;
        model.wait_calls(1).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Cover the edge case too").await?;
        page.key("Enter").await?;
        let queued = page.find("listitem", "Queued message: Cover the edge case too").await?;
        let send = page.find_in("button", "Send now", Some(queued)).await?;
        let title = page.on(send, "function() { return this.title; }").await?;
        ensure!(
            title == "Add this message to the current reply",
            "Send now title: {title}"
        );
        page.click_element(send).await?;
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
        capture_themes(page, &artifacts, "send-now-steer").await?;
        Ok(())
    })
    .await
}
