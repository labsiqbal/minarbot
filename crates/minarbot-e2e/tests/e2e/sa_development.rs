//! The model sees only its current repository and the owner's explicit grants.
use crate::sa_support::{id, offers, settle};
use minarbot_testkit::{
    model::{ModelRequest, Reply, ScriptedModel},
    prelude::*,
    Server,
};

struct Workspace {
    app: Server,
    model: ScriptedModel,
    writer: String,
    reviewer: String,
    section: String,
    path: String,
}

impl Workspace {
    async fn start(root: &TestRoot) -> Result<Self> {
        let model = ScriptedModel::start().await?;
        model.respond(|_| Reply::text("Done"));
        // Run the scripted provider through the server's HTTP adapter. The
        // engine sandbox deliberately cannot reach a host loopback fixture.
        let app = root.start(ServerConfig::new()).await?;
        app.post(
            "/api/provider-instances",
            json!({
                "id":new_id(),"instanceId":"project-tools","kind":"openai-compatible",
                "displayName":"Project tools","enabled":true,"environment":[
                    {"name":"OPENAI_BASE_URL","value":model.base_url(),"secret":false},
                    {"name":"OPENAI_API_KEY","value":"local-test-credential","secret":true},
                    {"name":"OPENAI_DEFAULT_MODEL","value":"fixture","secret":false}
                ]
            }),
        )
        .await?;
        let create = |name: &str| {
            json!({"id":new_id(),"name":name,"model":"fixture",
            "instructions":"Help","learnFromConversations":false,"providerInstance":"project-tools"})
        };
        let writer = id(&app.post("/api/agents", create("Writer")).await?)?;
        let reviewer = id(&app.post("/api/agents", create("Reviewer")).await?)?;
        let project = app
            .post(
                "/api/projects",
                json!({
                    "id":new_id(),"name":"Tools","confirmWrite":true,
                    "members":[{"agent":writer,"write":true},{"agent":reviewer,"write":false}],
                    "folders":[{"mode":"new"}]
                }),
            )
            .await?;
        let path = format!("/api/projects/{}", id(&project)?);
        Ok(Self {
            app,
            model,
            writer,
            reviewer,
            section: id(&project["sections"][0])?,
            path,
        })
    }

    fn api(&self) -> String {
        format!("{}/development", self.path)
    }
    fn settings(&self, repo: &str) -> Value {
        json!({"id":new_id(),"revision":0,"repo":repo,"base":"main",
            "github":false,"sandbox":false,"prefixes":"topic/, fix/",
            "members":[{"agent":self.writer,"git":"role"},
                {"agent":self.reviewer,"git":"role"}]})
    }
    async fn talk(&self, agent: &str, text: &str) -> Result<Vec<ModelRequest>> {
        let path = format!("/api/channels/{}/turns", self.section);
        let key = new_id();
        let before = self.model.calls();
        self.app
            .post(&path, json!({"id":key,"recipient":agent,"text":text}))
            .await?;
        let row = settle(&self.app, &path, &key).await?;
        ensure!(row["status"] == "done", "turn failed: {}", row["error"]);
        Ok(self
            .model
            .requests()
            .into_iter()
            .skip(before)
            .filter(|r| offers(r, "search_memory"))
            .collect())
    }
}

#[tokio::test]
async fn grants_are_local_and_never_use_unrelated_tokens() -> Result<()> {
    let root = TestRoot::new()?;
    let space = Workspace::start(&root).await?;
    let api = space.api();
    let app = &space.app;
    let defaults = app.get(&api).await?;
    ensure!(
        defaults["github"] == false
            && defaults["sandbox"] == false
            && defaults["tokenReady"] == false,
        "default grant: {defaults}"
    );
    let start = space.talk(&space.writer, "list tools").await?;
    ensure!(
        !start.is_empty()
            && start
                .iter()
                .all(|r| !offers(r, "github_open_pr") && !offers(r, "github_read_pr")),
        "granted by default"
    );
    let mut setting = space.settings("team/demo");
    setting["github"] = json!(true);
    app.post_expect(&api, setting.clone(), 409).await?;
    let env = format!("{}/environment", space.path);
    let token = "github_pat_testProjectOnly0000000000";
    let saved = app
        .post(
            &env,
            json!({"id":new_id(),"name":"GITHUB_TOKEN","value":token}),
        )
        .await?;
    ensure!(
        !saved.to_string().contains(token),
        "token exposed by Environment"
    );
    for (key, value, code) in [
        ("repo", json!("team/demo/other"), 400),
        ("base", json!("topic/base"), 400),
        ("prefixes", json!("topic/,../"), 400),
        ("prefixes", json!(""), 400),
        ("prefixes", json!("*"), 400),
        ("revision", json!(1), 409),
    ] {
        let mut changed = setting.clone();
        changed[key] = value;
        app.post_expect(&api, changed, code).await?;
    }
    let mut invalid = setting.clone();
    invalid["members"][1]["git"] = json!("write");
    app.post_expect(&api, invalid, 400).await?;
    let enabled = app.post(&api, setting.clone()).await?;
    let retried = app.post(&api, setting).await?;
    ensure!(
        retried == enabled
            && enabled["sandbox"] == true
            && enabled["revision"] == 1
            && !enabled.to_string().contains(token),
        "retry or disclosure: {enabled}"
    );
    let w = space.talk(&space.writer, "list tools").await?;
    let r = space.talk(&space.reviewer, "list tools").await?;
    ensure!(
        w.iter().any(|r| offers(r, "github_open_pr")
            && r.body["tools"].to_string().contains("topic/,fix/")
            && offers(r, "github_read_pr")
            && !offers(r, "dev_server")
            && r.body["tools"].to_string().contains("team/demo")),
        "writer grants missing"
    );
    ensure!(
        r.iter().any(|r| offers(r, "github_read_pr"))
            && r.iter().all(|r| !offers(r, "github_open_pr")),
        "reviewer grant"
    );
    ensure!(
        w.iter().chain(&r).all(|r| !r.system().contains(token)),
        "secret in project prompt"
    );
    // The owner can allow one member less than its role does.
    let mut limited = space.settings("team/demo");
    limited["revision"] = json!(1);
    limited["github"] = json!(true);
    limited["members"][0]["git"] = json!("read");
    limited["members"][1]["git"] = json!("off");
    let saved = app.post(&api, limited).await?;
    ensure!(
        saved["members"][0]["git"] == "read" && saved["members"][1]["git"] == "off",
        "limits: {saved}"
    );
    let w = space.talk(&space.writer, "list tools").await?;
    let r = space.talk(&space.reviewer, "list tools").await?;
    ensure!(
        w.iter().any(|r| offers(r, "github_read_pr"))
            && w.iter().all(|r| !offers(r, "github_open_pr"))
            && r.iter().all(|r| !offers(r, "github_read_pr")),
        "limits ignored"
    );
    let other = app
        .post(
            "/api/projects",
            json!({"id":new_id(),"name":"Another",
        "members":[{"agent":space.writer,"write":false}]}),
        )
        .await?;
    let before = space.model.calls();
    for path in [
        format!("/api/channels/{}/turns", id(&other["sections"][0])?),
        format!("/api/agents/{}/turns", space.writer),
    ] {
        let key = new_id();
        app.post(&path, json!({"id":key,"text":"list tools"}))
            .await?;
        let row = settle(app, &path, &key).await?;
        ensure!(row["status"] == "done", "outside project: {}", row["error"]);
    }
    ensure!(
        space
            .model
            .requests()
            .iter()
            .skip(before)
            .all(|r| !offers(r, "github_open_pr") && !offers(r, "github_read_pr")),
        "cross-project grant"
    );
    let vars = app.get(&env).await?;
    app.post(
        &format!("{env}/remove"),
        json!({"id":new_id(),"name":"GITHUB_TOKEN",
        "updated":vars["items"][0]["updated"],"confirmed":true}),
    )
    .await?;
    let after = app.get(&api).await?;
    ensure!(
        after["github"] == false && after["tokenReady"] == false && after["sandbox"] == true,
        "removal: {after}"
    );
    Ok(())
}
