//! Provider sign-in from a browser on another machine, setup's detected
//! providers, and Codex homes that run on an API-key provider.
//!
//! The fake CLIs print their sign-in link the way Codex and Claude Code do:
//! Codex a device link and one-time code, Claude a link and a prompt for the
//! pasted code (`native::SIGN_IN_CODE`).

use minarbot_testkit::{
    fake::native::{DEVICE_CODE, SIGN_IN_CODE},
    fakes::{self, Fake},
    prelude::*,
};
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn antigravity_checks_sign_in_and_accepts_the_landed_google_url() -> Result<()> {
    let root = TestRoot::new()?;
    let binary = root.dir("antigravity")?.join("agy");
    // Sign-in text and signed-out/API-key handshake recorded from agy 1.5.25.
    // The fixture returns status 0 when handed the pasted test URL.
    std::fs::write(
        &binary,
        r#"#!/bin/sh
set -eu
[ "$1" = acp ]
if [ "$#" = 2 ]; then
    [ "$2" = --login ] && [ "$BROWSER" = true ]
    printf '%s\n' \
      'Open this link in a browser to log in with Google:' \
      '' \
      '  https://accounts.google.com/o/oauth2/auth?access_type=offline&code_challenge_method=S256&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code' \
      '' \
      'Then paste the authorization code, or the full URL of the page you land on, and press Enter:'
    IFS= read -r code || code=
    if [ "$code" = 'https://antigravity.google/oauth-callback?code=fixture' ]; then
        exit 0
    fi
    printf '%s\n' 'login cancelled: no authorization code was entered' >&2
    exit 1
fi
read -r message
case "$message" in
  *'"name":"minarbot","version":"0.1.0"'*) exit 1 ;;
  *'"id":1'*'"method":"initialize"'*'"protocolVersion":1'*) ;;
  *) exit 1 ;;
esac
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"Antigravity ACP Server","version":"1.5.25"},"authMethods":[{"id":"oauth-personal","name":"Log in with Google","description":"Log in with your Google account"},{"id":"oauth-business","name":"Log in with Gemini Enterprise","description":"Log in with your Gemini Enterprise account"},{"id":"gemini-api-key","name":"Gemini API key","description":"Use an API key with Gemini Developer API"},{"id":"agent-platform","name":"Gemini Enterprise Agent Platform","description":"Use Gemini Enterprise Agent Platform (formerly Vertex AI) with Application Default Credentials"}],"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true,"audio":false,"embeddedContext":true},"sessionCapabilities":{"resume":{},"close":{},"load":{},"list":{},"additionalDirectories":{},"fork":{}},"auth":{"logout":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true},"autoReview":true}}}}}'
read -r message
if [ -n "${GEMINI_API_KEY:-}" ]; then
    [ "$GEMINI_API_KEY" = fixture-key ]
    case "$message" in
      *'"id":2'*'"method":"authenticate"'*'"methodId":"gemini-api-key"'*) ;;
      *) exit 1 ;;
    esac
    printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
    read -r message
    case "$message" in
      *'"id":3'*'"method":"session/list"'*'"params":{}'*) ;;
      *) exit 1 ;;
    esac
    printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"sessions":[]}}'
    exit 0
fi
case "$message" in
  *'"id":2'*'"method":"session/list"'*'"params":{}'*|*'"id":2'*'"method":"session/new"'*) ;;
  *) exit 1 ;;
esac
printf '%s\n' '{"jsonrpc":"2.0","error":{"code":-32000,"message":"Authentication required"},"id":2}'
case "$message" in
  *'"method":"session/new"'*)
    read -r message
    case "$message" in
      *'"id":3'*'"method":"authenticate"'*'"methodId":"oauth-personal"'*) ;;
      *) exit 1 ;;
    esac
    printf '%s\n' '{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"No browser is available here. Run agy acp --login in a terminal on this machine, then retry; or use a Gemini API key."}}'
  ;;
esac
"#,
    )?;
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))?;
    let app = root.start(ServerConfig::new()).await?;
    let base = "/api/provider-instances";
    let created = app
        .post_expect(
            base,
            json!({
                "id":new_id(),"instanceId":"google","kind":"antigravity","binaryPath":binary,
            }),
            201,
        )
        .await?;
    ensure!(created["auth"]["status"] == "unauthenticated", "{created}");
    let models = app
        .get_expect(&format!("{base}/google/models"), 502)
        .await?;
    ensure!(
        message(&models) == "Sign in to Antigravity in Settings > Providers.",
        "{models}"
    );
    let start = app
        .post_expect(
            &format!("{base}/google/sign-in"),
            json!({
                "id":new_id(),"instanceId":"google",
            }),
            200,
        )
        .await?;
    ensure!(
        start["needsCode"] == true
            && start["url"].as_str().is_some_and(|url| url
                .starts_with("https://accounts.google.com/o/oauth2/auth?access_type=offline&")),
        "{start}"
    );
    app.post_expect(&format!("{base}/google/sign-in-code"), json!({
        "id":new_id(),"instanceId":"google","code":"https://antigravity.google/oauth-callback?code=fixture",
    }), 200).await?;

    let key = app
        .post_expect(
            base,
            json!({
                "id":new_id(),"instanceId":"gemini","kind":"antigravity","binaryPath":binary,
                "environment":{"GEMINI_API_KEY":{"value":"fixture-key","secret":true}},
            }),
            201,
        )
        .await?;
    ensure!(
        key["auth"] == json!({"status":"authenticated","method":"Gemini API key"}),
        "{key}"
    );
    ensure!(
        !key.to_string().contains("fixture-key"),
        "API key in response"
    );
    app.post_expect(
        &format!("{base}/gemini/sign-in"),
        json!({
            "id":new_id(),"instanceId":"gemini",
        }),
        400,
    )
    .await?;
    let refreshed = app
        .post_expect(
            &format!("{base}/gemini/refresh"),
            json!({
                "id":new_id(),"instanceId":"gemini",
            }),
            200,
        )
        .await?;
    ensure!(
        row(&refreshed, "gemini")?["auth"] == key["auth"],
        "{refreshed}"
    );
    Ok(())
}

async fn instance(app: &Server, id: &str, fake: Fake, home: &std::path::Path) -> Result<Value> {
    let kind = if fake == Fake::Claude {
        "claude"
    } else {
        "codex"
    };
    app.post_expect(
        "/api/provider-instances",
        json!({"id": new_id(), "instanceId": id, "kind": kind, "displayName": id,
            "enabled": true, "binaryPath": fakes::path(fake)?, "homePath": home}),
        201,
    )
    .await
}

fn row<'a>(list: &'a Value, id: &str) -> Result<&'a Value> {
    list["providers"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .ok_or_else(|| format!("{id} missing: {list}").into())
}

fn message(body: &Value) -> String {
    body["error"]["message"]
        .as_str()
        .or_else(|| body["error"].as_str())
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn codex_sign_in_returns_the_device_link_and_code_and_signs_the_home_in() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let home = root.path().join("profiles/codex-home");
    let created = instance(&app, "codex-device", Fake::Codex, &home).await?;
    ensure!(
        created["auth"]["status"] == "unauthenticated",
        "before: {created}"
    );

    let started = app
        .post_expect(
            "/api/provider-instances/codex-device/sign-in",
            json!({"id": new_id(), "instanceId": "codex-device"}),
            200,
        )
        .await?;
    ensure!(
        started["url"] == "https://auth.openai.com/codex/device"
            && started["code"] == DEVICE_CODE
            && started["needsCode"] == false,
        "started: {started}"
    );
    let list = app
        .wait_get("/api/provider-instances", |list| {
            row(list, "codex-device").is_ok_and(|row| row["auth"]["status"] == "authenticated")
        })
        .await?;
    ensure!(
        row(&list, "codex-device")?["auth"]["method"] == "ChatGPT",
        "after: {list}"
    );
    ensure!(
        home.join("auth.json").is_file(),
        "auth.json not in the instance home"
    );
    ensure!(
        home.metadata()?.permissions().mode() & 0o077 == 0,
        "new provider home is accessible to other users"
    );
    Ok(())
}

#[tokio::test]
async fn sign_in_explains_an_unusable_provider_home() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let file = root.path().join("profile.txt");
    std::fs::write(&file, "existing file")?;
    instance(&app, "blocked", Fake::Codex, &file).await?;
    let response = app
        .post_expect(
            "/api/provider-instances/blocked/sign-in",
            json!({"id": new_id(), "instanceId": "blocked"}),
            400,
        )
        .await?;
    ensure!(
        message(&response).contains("folder"),
        "no guidance: {response}"
    );
    ensure!(
        std::fs::read_to_string(file)? == "existing file",
        "file changed"
    );
    Ok(())
}

#[tokio::test]
async fn claude_sign_in_takes_the_pasted_code_and_reports_a_rejected_one() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let home = root.path().join("profiles/claude-home");
    instance(&app, "claude-paste", Fake::Claude, &home).await?;
    let start = || {
        app.post_expect(
            "/api/provider-instances/claude-paste/sign-in",
            json!({"id": new_id(), "instanceId": "claude-paste"}),
            200,
        )
    };
    let code = |code: &str| json!({"id": new_id(), "instanceId": "claude-paste", "code": code});
    let path = "/api/provider-instances/claude-paste/sign-in-code";

    let started = start().await?;
    ensure!(
        started["url"] == "https://claude.ai/oauth/authorize?code=true&state=fixture"
            && started["code"].is_null()
            && started["needsCode"] == true,
        "started: {started}"
    );
    let rejected = app.post_expect(path, code("wrong"), 400).await?;
    ensure!(
        message(&rejected) == "That code wasn't accepted.",
        "rejected: {rejected}"
    );
    // The CLI exited on the rejected code: a second paste needs a new sign-in.
    let expired = app.post_expect(path, code(SIGN_IN_CODE), 409).await?;
    ensure!(
        message(&expired) == "This sign-in expired. Start it again.",
        "expired: {expired}"
    );
    ensure!(
        !home.join(".credentials.json").exists(),
        "signed in on a rejected code"
    );

    start().await?;
    let signed = app.post_expect(path, code(SIGN_IN_CODE), 200).await?;
    ensure!(
        signed["id"] == "claude-paste"
            && signed["auth"]["status"] == "authenticated"
            && signed["auth"]["method"] == "Claude",
        "signed in: {signed}"
    );
    ensure!(
        home.join(".credentials.json").is_file(),
        "credentials not in the instance home"
    );
    Ok(())
}

#[tokio::test]
async fn a_new_sign_in_replaces_the_pending_one() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let home = root.dir("claude-home")?;
    instance(&app, "claude-twice", Fake::Claude, &home).await?;
    for _ in 0..2 {
        app.post_expect(
            "/api/provider-instances/claude-twice/sign-in",
            json!({"id": new_id(), "instanceId": "claude-twice"}),
            200,
        )
        .await?;
    }
    let signed = app
        .post_expect(
            "/api/provider-instances/claude-twice/sign-in-code",
            json!({"id": new_id(), "instanceId": "claude-twice", "code": SIGN_IN_CODE}),
            200,
        )
        .await?;
    ensure!(
        signed["auth"]["status"] == "authenticated",
        "signed in: {signed}"
    );
    Ok(())
}

#[tokio::test]
async fn sign_in_code_needs_a_started_sign_in_and_a_code() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let home = root.dir("claude-home")?;
    instance(&app, "claude-idle", Fake::Claude, &home).await?;
    let path = "/api/provider-instances/claude-idle/sign-in-code";
    let idle = app
        .post_expect(
            path,
            json!({"id": new_id(), "instanceId": "claude-idle", "code": SIGN_IN_CODE}),
            409,
        )
        .await?;
    ensure!(
        message(&idle) == "This sign-in expired. Start it again.",
        "idle: {idle}"
    );
    let blank = app
        .post_expect(
            path,
            json!({"id": new_id(), "instanceId": "claude-idle", "code": "  "}),
            400,
        )
        .await?;
    ensure!(
        message(&blank) == "Paste the code from the sign-in page.",
        "blank: {blank}"
    );
    Ok(())
}

#[tokio::test]
async fn codex_home_on_an_api_key_provider_is_signed_in_without_chatgpt() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new()).await?;
    let api = root.dir("codex-api")?;
    std::fs::write(
        api.join("config.toml"),
        "model = \"m\"\nmodel_provider = \"router\"\n[model_providers.router]\nname = \"Router\"\nbase_url = \"https://router.invalid/v1\"\n",
    )?;
    let openai = root.dir("codex-openai")?;
    std::fs::write(
        openai.join("config.toml"),
        "model_provider = \"proxy\"\n[model_providers.proxy]\nname = \"Proxy\"\nrequires_openai_auth = true\n",
    )?;
    let created = instance(&app, "codex-api", Fake::Codex, &api).await?;
    ensure!(
        created["auth"]["status"] == "authenticated" && created["auth"]["method"] == "Router",
        "api-key provider: {created}"
    );
    let created = instance(&app, "codex-openai", Fake::Codex, &openai).await?;
    ensure!(
        created["auth"]["status"] == "unauthenticated",
        "provider needing OpenAI auth: {created}"
    );
    Ok(())
}

#[tokio::test]
async fn detected_offers_each_installed_kind_until_it_has_an_instance() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .providers_unopened()
                .executable("claude", fakes::path(Fake::Claude)?)
                .executable("codex", fakes::path(Fake::Codex)?),
        )
        .await?;
    let detected = app
        .get_expect("/api/provider-instances/detected", 200)
        .await?;
    let kinds = detected["providers"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| row["kind"].clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // Claude comes first, so setup picks it before other usable kinds.
    ensure!(
        kinds == [json!("claude"), json!("codex")],
        "detected: {detected}"
    );
    let claude = row(&detected, "claude")?;
    ensure!(
        claude["displayName"] == "Claude"
            && claude["installed"] == true
            && claude["auth"]["status"] == "unauthenticated",
        "claude: {detected}"
    );
    let codex = row(&detected, "codex")?;
    ensure!(
        codex["displayName"] == "Codex" && codex["installed"] == true && codex["enabled"] == true,
        "codex: {detected}"
    );

    // An instance of the kind under any ID stops the offer.
    app.post_expect(
        "/api/provider-instances",
        json!({"id": new_id(), "instanceId": "work-claude", "kind": "claude",
            "displayName": "Work Claude", "enabled": true}),
        201,
    )
    .await?;
    let detected = app
        .get_expect("/api/provider-instances/detected", 200)
        .await?;
    ensure!(
        row(&detected, "claude").is_err(),
        "still offered: {detected}"
    );
    ensure!(row(&detected, "codex").is_ok(), "codex dropped: {detected}");
    Ok(())
}
