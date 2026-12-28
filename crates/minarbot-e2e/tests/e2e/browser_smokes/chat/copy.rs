//! Copy buttons put a message's text on the system clipboard, through the
//! Clipboard API or, when the browser denies it, native copy.

use super::*;

/// Wait until the system clipboard, read as the page, holds `text`.
async fn copied(page: &Browser, text: &str) -> Result<()> {
    until_value(
        format!("the clipboard to hold {text:?}"),
        || page.evaluate("navigator.clipboard.readText()"),
        |held| held == text,
    )
    .await?;
    Ok(())
}

/// Resolve color-mix and transparent backgrounds in the browser, down to
/// the first opaque ancestor, before measuring the contrast of the label.
async fn code_contrast(page: &Browser) -> Result<Value> {
    page.evaluate(r#"(() => {
        const el=document.querySelector('[data-copy-code]');
        const ctx=document.createElement('canvas').getContext('2d',{willReadFrequently:true});
        const layers=[];
        for(let node=el;node;node=node.parentElement) layers.unshift(getComputedStyle(node).backgroundColor);
        const paint=c=>{ctx.fillStyle=c;ctx.fillRect(0,0,1,1)};
        const luminance=()=>[...ctx.getImageData(0,0,1,1).data].slice(0,3)
          .map(channel=>channel/255).map(v=>v<=0.04045?v/12.92:((v+0.055)/1.055)**2.4)
          .reduce((sum,n,i)=>sum+n*[0.2126,0.7152,0.0722][i],0);
        layers.forEach(paint);
        const bg=luminance();
        paint(getComputedStyle(el).color);
        const fg=luminance();
        return {label:el.textContent,width:el.getBoundingClientRect().width,background:getComputedStyle(el).backgroundColor,
            color:getComputedStyle(el).color,contrast:(Math.max(fg,bg)+.05)/(Math.min(fg,bg)+.05)};
    })()"#).await
}

async fn question_spacing(page: &Browser) -> Result<Value> {
    page.evaluate(r#"(() => {
        const body=document.querySelector('.question-card-body');
        const boxes=[...body.querySelectorAll('fieldset label')].map(el=>el.getBoundingClientRect());
        const legend=body.querySelector('legend').getBoundingClientRect();
        return {first:boxes[0].top-legend.bottom,between:boxes.slice(1).map((box,i)=>box.top-boxes[i].bottom),
            rows:boxes.map(b=>b.height),overflow:body.scrollWidth-body.clientWidth,
            announcements:document.querySelector('.transcript').innerText.split('Waiting for your answer').length-1,
            radio:[...body.querySelectorAll('fieldset input')].map(r=>r.getBoundingClientRect().width)};
    })()"#).await
}

#[tokio::test]
async fn code_copy_and_question_choices_are_readable_in_the_chat_theme() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|request| {
        if request.called("ask_user") {
            return Reply::text("Choice saved.");
        }
        if request.last_user_text().contains("Ask for a branch") {
            let choices = [
                "Latest stable release",
                "The current branch, including the accessibility fixes that still need review",
                "Create a branch with a separate worktree",
            ];
            return Reply::tool(
                "ask_user",
                json!({"question":"Which branch should I use for the preview?", "choices":choices}),
            );
        }
        Reply::text("Build the web client.\n\n```sh\ncargo xtask leptos --dev\n```")
    });
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Tester")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent")?;
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    browser::smoke("code-and-questions", async |page: &Browser| {
        let permissions = ["clipboardReadWrite", "clipboardSanitizedWrite"];
        page.call(
            "Browser.grantPermissions",
            json!({"origin":app.origin(),"permissions":permissions}),
        )
        .await?;
        page.call(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled":true}),
        )
        .await?;
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        page.fill("textbox", "Message Tester", "Show a build command")
            .await?;
        page.key("Enter").await?;
        page.find("button", "Copy code").await?;
        page.evaluate(
            r#"new Promise(resolve => {
            const root = document.documentElement;
            root.dataset.theme = 'dark';
            root.dataset.colorTheme = 'catppuccin';
            requestAnimationFrame(() => requestAnimationFrame(resolve));
        })"#,
        )
        .await?;
        let idle = code_contrast(page).await?;
        page.screenshot(&artifacts.join("code-catppuccin.png"))
            .await?;
        page.click("button", "Copy code").await?;
        copied(page, "cargo xtask leptos --dev\n").await?;
        page.find("button", "Copied").await?;
        let copied = code_contrast(page).await?;
        page.fill("textbox", "Message Tester", "Ask for a branch")
            .await?;
        page.key("Enter").await?;
        page.find("radio", "Latest stable release").await?;
        let desktop = question_spacing(page).await?;
        capture_themes(page, &artifacts, "questions").await?;
        page.phone(390, 844).await?;
        page.reload().await?;
        page.find("radio", "Latest stable release").await?;
        let phone = question_spacing(page).await?;
        capture_themes(page, &artifacts, "questions-phone").await?;
        fits(page, "question in chat").await?;
        page.click("radio", "Latest stable release").await?;
        page.click("button", "Answer").await?;
        page.wait_text("Choice saved.").await?;
        ensure!(
            idle["width"] == copied["width"],
            "copy button changed width"
        );
        for style in [idle, copied] {
            ensure!(
                style["contrast"].as_f64().unwrap_or_default() >= 4.5,
                "unreadable button {style}"
            );
        }
        for (layout, minimum) in [(desktop, 36.), (phone, 44.)] {
            let gap = layout["first"].as_f64().ok_or("gap")?;
            let intervals = layout["between"].as_array().ok_or("intervals")?;
            ensure!(
                layout["overflow"] == 0
                    && layout["announcements"] == 1
                    && (6.0..=12.0).contains(&gap)
                    && layout["rows"]
                        .as_array()
                        .ok_or("rows")?
                        .iter()
                        .all(|n| n.as_f64().unwrap_or_default() >= minimum)
                    && layout["radio"]
                        .as_array()
                        .ok_or("radio")?
                        .iter()
                        .all(|n| n.as_f64().unwrap_or_default() >= 16.)
                    && intervals.len() == 2
                    && intervals
                        .iter()
                        .all(|v| (v.as_f64().unwrap_or_default() - gap).abs() < 1.1),
                "uneven question choices {layout}"
            );
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn copy_buttons_copy_the_reply_and_the_message() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    model.respond(|_| Reply::text("Copy this reply."));
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Smoke Agent")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let agent = agent["id"].as_str().ok_or("agent id")?.to_owned();
    browser::smoke("copy-buttons", async |page: &Browser| {
        // The Clipboard API needs permission and a focused page.
        page.call(
            "Browser.grantPermissions",
            json!({"origin": app.origin(),
                "permissions": ["clipboardReadWrite", "clipboardSanitizedWrite"]}),
        )
        .await?;
        page.call("Emulation.setFocusEmulationEnabled", json!({"enabled": true}))
            .await?;
        page.goto(&app.url(&format!("/agents/{agent}"))).await?;
        let composer = page.find("textbox", "Message Smoke Agent").await?;
        page.fill_element(composer, "Copy this message").await?;
        page.key("Enter").await?;
        page.wait_text("Copy this reply.").await?;
        // Chat routes do not load the Computer screen's noVNC.
        let novnc = page
            .evaluate("performance.getEntriesByType('resource').some(entry => entry.name.includes('/novnc-'))")
            .await?;
        ensure!(novnc == false, "noVNC loaded without a screen");

        page.click("button", "Copy reply").await?;
        copied(page, "Copy this reply.").await?;

        // A denied Clipboard API falls back to native copy, which gives
        // focus back to the button.
        page.evaluate(
            "Object.defineProperty(navigator.clipboard, 'writeText', \
             { value: () => Promise.reject(new DOMException('Denied', 'NotAllowedError')) }) && true",
        )
        .await?;
        page.click("button", "Copy message").await?;
        copied(page, "Copy this message").await?;
        let focused = page
            .evaluate("document.activeElement?.getAttribute('aria-label')")
            .await?;
        ensure!(focused == "Copy message", "focus after copy: {focused}");
        Ok(())
    })
    .await
}
