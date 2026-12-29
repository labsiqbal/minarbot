//! Project isolation works independently of per-repository GitHub access.
use super::*;

#[tokio::test]
async fn development_access_is_scoped_and_usable_on_mobile() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let agent = minarbot_testkit::providers::AgentSpec::new("Writer")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let reviewer = minarbot_testkit::providers::AgentSpec::new("Reviewer")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let project = app
        .post(
            "/api/projects",
            json!({"id":new_id(),"name":"Development project","confirmWrite":true,
        "members":[{"agent":agent["id"],"write":true},{"agent":reviewer["id"],"write":false}],
        "folders":[{"mode":"new"}]}),
        )
        .await?;
    let id = project["id"].as_str().ok_or("project")?;
    let artifacts = std::env::var_os("MINARBOT_SMOKE_ARTIFACTS")
        .map(std::path::PathBuf::from)
        .unwrap_or(fakes::target_dir()?.join("smoke-artifacts"));
    browser::smoke("project-development",async |page:&Browser|{
        page.goto(&app.url(&format!("/projects/{id}"))).await?;
        page.click("tab","Development").await?;
        page.fill("textbox","GitHub repository","team/app").await?;
        let git=page.find("switch","GitHub access").await?;
        ensure!(page.on(git,"function(){return this.disabled}").await?==true,"GitHub available without token");
        page.click("switch","Project sandbox").await?;
        page.fill("textbox","Allowed branch prefixes","feature/, fix/").await?;
        page.click("button","Save changes").await?;
        page.wait_text("Development settings saved.").await?;
        let api=format!("/api/projects/{id}/development");
        let settings=app.get(&api).await?;
        ensure!(settings["github"]==false && settings["sandbox"]==true && settings["prefixes"]=="feature/,fix/",
                "unexpected development settings: {settings}");
        page.reload().await?;
        page.find("textbox","Allowed branch prefixes").await?;
        capture_themes(page,&artifacts,"project-development").await?;
        app.post(&format!("/api/projects/{id}/environment"), json!({
            "id":new_id(),"name":"GITHUB_TOKEN","value":"github_pat_syntheticOnly00000000000"
        })).await?;
        page.phone(360,800).await?;
        page.reload().await?;
        page.click("switch","GitHub access").await?;
        let lock=page.find("switch","Project sandbox").await?;
        ensure!(page.on(lock,"function(){return this.disabled && this.getAttribute('aria-checked')==='true'}").await?==true,
            "GitHub should require the project sandbox");
        // Each role already says what the member may do.
        for (name,access) in [("Writer","Push and open drafts"),("Reviewer","Read")] {
            let select=page.find("combobox",&format!("GitHub access for {name}")).await?;
            ensure!(page.on(select,"function(){return this.selectedOptions[0].textContent}").await?==access,
                "{name} should start with {access}");
        }
        let reader=page.find("combobox","GitHub access for Reviewer").await?;
        ensure!(page.on(reader,"function(){return [...this.options].every(o=>!o.textContent.includes('Push'))}").await?==true,
            "read-only member can push");
        page.select("GitHub access for Writer","Read").await?;
        fits(page,"Development settings").await?;
        let selected=page.find("tab","Development").await?;
        ensure!(page.on(selected,r#"function(){
            const box=this.getBoundingClientRect(), list=this.parentElement.getBoundingClientRect();
            return this.getAttribute("aria-selected")==="true" &&
                box.left>=list.left-1 && box.right<=list.right+1;
        }"#).await?==true,"Selected tab is clipped on mobile after reload");
        let width=page.evaluate(r#"(() => {
            const panel=document.querySelector('.project-development');
            return [...panel.querySelectorAll('.development-member,.k-row,.development-fields'),panel]
                .every(el=>el.scrollWidth<=el.clientWidth+1);
        })()"#).await?;
        ensure!(width==true,"Development panel is too wide");
        capture_themes(page,&artifacts,"project-development-phone").await?;
        page.click("button","Save changes").await?;
        page.wait_text("Development settings saved.").await?;
        let settings=app.get(&api).await?;
        ensure!(settings["github"]==true && settings["sandbox"]==true
            && settings["members"][0]["git"]=="read" && settings["members"][1]["git"]=="role",
            "unexpected member access: {settings}");
        Ok(())
    }).await
}
