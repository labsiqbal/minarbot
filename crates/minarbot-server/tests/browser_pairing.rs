// Test drivers run outside the server process, which the lock and task
// rules in clippy.toml protect.
#![allow(clippy::disallowed_types, clippy::disallowed_methods)]
#[path = "support/server.rs"]
mod server;

use reqwest::{header, StatusCode};
use rustix::process::Signal;
use serde_json::{json, Value};
use server::{Result, TestRoot};

#[tokio::test]
async fn pairing_gates_remote_routes_without_locking_out_loopback() -> Result<()> {
    const HOST: &str = "minarbot.example";
    const ORIGIN: &str = "https://minarbot.example";
    let root = TestRoot::new()?;
    let server = root.start(json!({"allowedOrigins": [ORIGIN]})).await?;
    let local = &server.origin;
    let client = &server.client;

    let manage = format!("{local}/api/device-pairing");
    let agents = format!("{local}/api/agents");
    let status = client
        .get(&manage)
        .header(header::HOST, HOST)
        .send()
        .await?;
    assert_eq!(status.json::<Value>().await?["required"], false);
    assert_eq!(
        client
            .get(&agents)
            .header(header::HOST, HOST)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );

    let locked = client
        .post(&manage)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .json(&json!({"required":true}))
        .send()
        .await?;
    assert_eq!(locked.status(), StatusCode::FORBIDDEN);
    assert_eq!(locked.json::<Value>().await?["code"], "pair_browser_first");

    let issue = server
        .post("/api/device-pairing/code")
        .json(&json!({}))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(issue["url"], format!("{ORIGIN}/pair"));
    assert!(issue["qr"]
        .as_str()
        .ok_or("pairing response has no QR code")?
        .starts_with("data:image/svg+xml;base64,"));

    client
        .post(&manage)
        .header(header::ORIGIN, local)
        .json(&json!({"required":true}))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(client.get(&agents).send().await?.status(), StatusCode::OK);
    assert_eq!(
        server
            .get("/api/agents")
            .header("x-forwarded-for", "100.64.0.1")
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );

    for (path, browser) in [
        ("/api/agents", false),
        ("/api/machines", false),
        ("/api/environment", true),
    ] {
        let mut request = client
            .get(format!("{local}{path}"))
            .header(header::HOST, HOST);
        if browser {
            request = request.header(header::ORIGIN, ORIGIN);
        }
        let response = request.send().await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(
            response.json::<Value>().await?["code"],
            "device_pairing_required"
        );
    }
    // Another machine reads this machine's identity to pair with it.
    let identity = client
        .get(format!("{local}/api/environment"))
        .header(header::HOST, HOST)
        .send()
        .await?;
    assert_eq!(identity.status(), StatusCode::OK);
    let page = client.get(local).header(header::HOST, HOST).send().await?;
    assert_eq!(page.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(page.headers()[header::REFERRER_POLICY], "same-origin");
    assert!(page.text().await?.contains("Pair this device"));

    let paired = client
        .post(format!("{local}/pair"))
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(format!(
            "code={}&name=Test+phone",
            issue["code"]
                .as_str()
                .ok_or("pairing response has no code")?
        ))
        .send()
        .await?;
    assert_eq!(paired.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        paired.headers().get_all(header::SET_COOKIE).iter().count(),
        1
    );
    let cookie = paired.headers()[header::SET_COOKIE].to_str()?;
    assert!(cookie.ends_with("; HttpOnly; Secure; SameSite=Strict"));
    let cookie = cookie.split(';').next().ok_or("empty pairing cookie")?;
    assert_eq!(
        client
            .get(&agents)
            .header(header::HOST, HOST)
            .header(header::COOKIE, cookie)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    let status = client
        .get(&manage)
        .header(header::HOST, HOST)
        .header(header::COOKIE, cookie)
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(status["devices"][0]["name"], "Test phone");
    assert_eq!(status["devices"][0]["id"], status["current"]);
    client
        .post(format!("{manage}/revoke"))
        .header(header::ORIGIN, local)
        .json(&json!({"id":status["current"]}))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(
        client
            .get(&agents)
            .header(header::HOST, HOST)
            .header(header::COOKIE, cookie)
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(server.terminate(Signal::TERM).await?.success());
    Ok(())
}

fn hmac_sha256_hex(secret: &str, message: &str) -> String {
    use ring::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let tag = hmac::sign(&key, message.as_bytes());
    tag.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn signed_webhooks_deliver_when_browser_pairing_is_required() -> Result<()> {
    const HOST: &str = "minarbot.example";
    const ORIGIN: &str = "https://minarbot.example";
    let root = TestRoot::new()?;
    let server = root.start(json!({"allowedOrigins": [ORIGIN]})).await?;
    let local = &server.origin;
    let client = &server.client;

    // Enable browser pairing on the server.
    client
        .post(format!("{local}/api/device-pairing"))
        .header(header::ORIGIN, local)
        .json(&json!({"required": true}))
        .send()
        .await?
        .error_for_status()?;

    // Create a local agent and a webhook routine via trusted loopback.
    let agent = client
        .post(format!("{local}/api/agents"))
        .header(header::ORIGIN, local)
        .json(&json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "runtime": "api",
            "name": "Hook Agent",
            "model": "fixture",
            "instructions": "Handle events."
        }))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    let agent_id = agent["id"].as_str().ok_or("missing agent id")?;
    let routine = client
        .post(format!("{local}/api/agents/{agent_id}/routines"))
        .header(header::ORIGIN, local)
        .json(&json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "name": "Deploy Hook",
            "prompt": "Inspect event.",
            "trigger": "webhook",
            "nextAt": 1,
            "enabled": false
        }))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    let routine_id = routine["id"].as_str().ok_or("missing routine id")?;
    let hook = client
        .post(format!("{local}/api/routines/{routine_id}/webhook"))
        .header(header::ORIGIN, local)
        .json(&json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "revision": 0,
            "rotate": true,
            "eventName": "deploy",
            "filters": []
        }))
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    let route = hook["route"].as_str().ok_or("missing webhook route")?;
    let secret = hook["secret"].as_str().ok_or("missing webhook secret")?;

    // Signed external POST (non-loopback Host, no pairing cookie) passes pairing::gate.
    let delivery_id = "evt-pairing-1";
    let body = json!({"event": "deploy", "payload": {"ok": true}}).to_string();
    let now_secs = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs())
    .to_string();
    let sig = hmac_sha256_hex(
        secret,
        &format!(
            "{now_secs}
{delivery_id}
{body}"
        ),
    );
    let delivered = client
        .post(format!("{local}/api/webhooks/{route}"))
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-minarbot-time", &now_secs)
        .header("x-minarbot-id", delivery_id)
        .header("x-minarbot-signature", &sig)
        .body(body.clone())
        .send()
        .await?;
    // Without a connected provider instance, webhook validation passes and routine execution
    // either ignores/queues (202) rather than failing with 401 device_pairing_required.
    assert_eq!(delivered.status(), StatusCode::ACCEPTED);

    // Unsigned external POST fails HMAC verification (401), not admitted silently.
    let unsigned = client
        .post(format!("{local}/api/webhooks/{route}"))
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.clone())
        .send()
        .await?;
    assert_eq!(unsigned.status(), StatusCode::UNAUTHORIZED);
    assert_ne!(
        unsigned.json::<Value>().await?["code"],
        "device_pairing_required"
    );

    // Browser-origin POST without a paired device cookie is still blocked by pairing::gate.
    let browser_spoof = client
        .post(format!("{local}/api/webhooks/{route}"))
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-minarbot-time", &now_secs)
        .header("x-minarbot-id", "evt-pairing-2")
        .header("x-minarbot-signature", &sig)
        .body(body)
        .send()
        .await?;
    assert_eq!(browser_spoof.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        browser_spoof.json::<Value>().await?["code"],
        "device_pairing_required"
    );

    // GET on wait secret endpoints remains gated by Browser Pairing.
    let wait_get = client
        .get(format!("{local}/api/turn-waits/{}", uuid::Uuid::new_v4()))
        .header(header::HOST, HOST)
        .send()
        .await?;
    assert_eq!(wait_get.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        wait_get.json::<Value>().await?["code"],
        "device_pairing_required"
    );

    assert!(server.terminate(Signal::TERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn browsers_reach_machine_identity_only_through_minarbots_own_address() -> Result<()> {
    let root = TestRoot::new()?;
    let server = root.start(json!({})).await?;
    let local = &server.origin;
    let own = local.trim_start_matches("http://");
    let port = own.rsplit(':').next().ok_or("server port")?;
    let other = format!("rebound.example:{port}");
    // Other machines, the launcher and tools reach it under any address.
    let machine = server
        .get("/api/environment")
        .header(header::HOST, &other)
        .send()
        .await?;
    assert_eq!(machine.status(), StatusCode::OK);
    // A browser reaches it only under Minarbot's own address, from its own pages.
    for (host, site) in [
        (other.as_str(), "same-origin"),
        (own, "cross-site"),
        (own, "same-site"),
    ] {
        let browser = server
            .get("/api/environment")
            .header(header::HOST, host)
            .header("sec-fetch-site", site)
            .send()
            .await?;
        assert_eq!(browser.status(), StatusCode::FORBIDDEN, "{host} {site}");
    }
    let page = server
        .get("/api/environment")
        .header("sec-fetch-site", "same-origin")
        .send()
        .await?;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(server.terminate(Signal::TERM).await?.success());
    Ok(())
}

#[tokio::test]
async fn only_minarbots_own_pages_use_its_api_from_a_browser() -> Result<()> {
    let root = TestRoot::new()?;
    let server = root.start(json!({})).await?;
    let models = format!("/api/provider-instances/{}/models", uuid::Uuid::new_v4());
    for path in ["/api/agents", models.as_str()] {
        for site in ["same-site", "cross-site"] {
            let response = server
                .get(path)
                .header("sec-fetch-site", site)
                .send()
                .await?;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path} {site}");
        }
    }
    for site in [None, Some("same-origin"), Some("none")] {
        let mut request = server.get("/api/agents");
        if let Some(site) = site {
            request = request.header("sec-fetch-site", site);
        }
        assert_eq!(request.send().await?.status(), StatusCode::OK, "{site:?}");
    }
    assert!(server.terminate(Signal::TERM).await?.success());
    Ok(())
}
