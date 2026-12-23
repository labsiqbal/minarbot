//! Owner-paired (`sameOwner`) machines can manage Connected apps, Skills,
//! Learning, MCP connections, Decision model, and Email settings remotely,
//! while shared non-owner pairings are refused.

use crate::pr_support::{call, first_machine, pair};
use minarbot_testkit::{prelude::*, server::start_pair, wait::until_value};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn owner_paired_machine_manages_integrations_and_shared_peer_is_refused() -> Result<()> {
    let peer_root = TestRoot::new()?;
    let owner_root = TestRoot::new()?;
    let (peer, owner) = start_pair(
        &peer_root,
        ServerConfig::new()
            .option("machines", json!({"healthIntervalMs": 200}))
            .option("testKeyring", json!({})),
        &owner_root,
        ServerConfig::new()
            .option("machines", json!({"healthIntervalMs": 200}))
            .option("testKeyring", json!({})),
    )
    .await?;

    let owner_agent = owner
        .post_expect(
            "/api/agents",
            json!({
                "id": new_id(),
                "name": "WorkshopWorker",
                "model": "fixture",
                "instructions": "Help"
            }),
            201,
        )
        .await?["id"]
        .as_str()
        .ok_or("owner agent id")?
        .to_owned();

    // Shared non-owner pairing with agent access enabled.
    let (owner_on_peer, ..) = pair(&peer, &owner).await?;
    let peer_on_owner = first_machine(&owner).await?;
    let owner_id = owner_on_peer["id"].as_str().ok_or("owner id")?.to_owned();
    let fwd = |path: &str| format!("/api/machines/{owner_id}/forward/{path}");

    call(
        &owner,
        "/api/machines/agent-access",
        Some(json!({
            "id": new_id(),
            "environmentId": peer_on_owner["id"],
            "allowed": true
        })),
        200,
    )
    .await?;
    until_value(
        "shared agent access",
        || async { first_machine(&peer).await },
        |m| m["agentAccess"] == true && m["sameOwner"] != true,
    )
    .await?;

    for blocked in [
        "connected-apps/key",
        "connected-apps",
        "skills",
        "skills/starters",
        "skills/inherited",
        "mcp",
        "mcp/inherited",
        "settings/decisions",
        "email/settings",
        "voice",
        "device-pairing",
        "settings/computer",
        "data",
        "backup",
        "mcp-server/peer-tokens",
        "vault",
    ] {
        call(&peer, &fwd(blocked), None, 404).await?;
    }

    // Upgrade to owner-code pairing (`sameOwner: true`).
    let owner_code = call(
        &owner,
        "/api/pairing-codes",
        Some(json!({"id": new_id(), "sameOwner": true})),
        200,
    )
    .await?;
    call(
        &peer,
        "/api/machines",
        Some(json!({
            "id": new_id(),
            "environmentId": owner_id,
            "sameOwner": true,
            "code": owner_code["code"]
        })),
        200,
    )
    .await?;
    until_value(
        "owner pairing active",
        || async { first_machine(&peer).await },
        |m| m["sameOwner"] == true && m["agentAccess"] == true,
    )
    .await?;

    // Connected apps (Composio) reads succeed on owner.
    let key_status = call(&peer, &fwd("connected-apps/key"), None, 200).await?;
    ensure!(
        key_status.get("revision").is_some(),
        "missing connected-apps key revision: {key_status}"
    );
    call(&peer, &fwd("connected-apps"), None, 200).await?;
    call(&peer, &fwd("connected-apps/accounts"), None, 200).await?;

    // Skills create + install targets owner only, never peer.
    let created_skill = call(
        &peer,
        &fwd("skills"),
        Some(json!({
            "id": new_id(),
            "revision": 0,
            "name": "RemoteSkill",
            "description": "Created from peer",
            "content": "Follow remote instructions."
        })),
        200,
    )
    .await?;
    let skill_id = created_skill["id"].as_str().ok_or("skill id")?.to_owned();
    call(&peer, &fwd("skills/starters"), None, 200).await?;
    call(&peer, &fwd("skills/inherited"), None, 200).await?;
    let owner_skills = owner.get("/api/skills").await?;
    let peer_skills = peer.get("/api/skills").await?;
    ensure!(
        owner_skills["skills"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| r["id"] == skill_id)),
        "skill missing on owner: {owner_skills}"
    );
    ensure!(
        peer_skills["skills"]
            .as_array()
            .is_some_and(|rows| !rows.iter().any(|r| r["id"] == skill_id)),
        "skill leaked onto peer: {peer_skills}"
    );
    call(
        &peer,
        &fwd(&format!("agents/{owner_agent}/skills/{skill_id}")),
        Some(json!({
            "id": new_id(),
            "revision": 0,
            "version": 1,
            "enabled": true
        })),
        200,
    )
    .await?;

    // Learning reads and weight updates target owner only.
    call(
        &peer,
        &fwd(&format!("agents/{owner_agent}/learning")),
        None,
        200,
    )
    .await?;
    call(
        &peer,
        &fwd("learning/weights"),
        Some(json!({
            "outcome": 35,
            "interventions": 30,
            "efficiency": 20,
            "quality": 15
        })),
        200,
    )
    .await?;
    let owner_weights = owner.get("/api/learning/weights").await?;
    let peer_weights = peer.get("/api/learning/weights").await?;
    ensure!(
        owner_weights["outcome"] == 35 && peer_weights["outcome"] == 40,
        "learning weights mismatch owner={owner_weights} peer={peer_weights}"
    );

    // MCP connections reads work; External access tokens are manageable,
    // except revoking the live machine-pairing token itself.
    call(&peer, &fwd("mcp"), None, 200).await?;
    call(&peer, &fwd("mcp/inherited"), None, 200).await?;
    let peer_tokens = call(&peer, &fwd("mcp-server/peer-tokens"), None, 200).await?;
    let live_token_id = peer_tokens["items"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(|item| item["id"].as_str())
        .ok_or("live pairing token id")?
        .to_owned();
    call(
        &peer,
        &fwd(&format!("mcp-server/peer-tokens/{live_token_id}/revoke")),
        Some(json!({"id": new_id()})),
        409,
    )
    .await?;

    // Remaining self-hosted settings panels are accessible for owner-paired machines.
    call(&peer, &fwd("voice"), None, 200).await?;
    call(&peer, &fwd("device-pairing"), None, 200).await?;
    call(&peer, &fwd("settings/computer"), None, 200).await?;
    call(&peer, &fwd("data"), None, 200).await?;
    call(&peer, &fwd("backup"), None, 200).await?;

    // Vault reads and writes target owner only.
    call(&peer, &fwd("vault"), None, 200).await?;
    call(
        &peer,
        &fwd("vault"),
        Some(json!({
            "name": "remote-secret",
            "kind": "secret",
            "url": "https://example.com",
            "value": "secret-value-1234",
            "revision": 0,
            "agents": []
        })),
        200,
    )
    .await?;
    let owner_vault = owner.get("/api/vault").await?;
    let peer_vault = peer.get("/api/vault").await?;
    ensure!(
        owner_vault
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| r["name"] == "remote-secret")),
        "vault entry missing on owner: {owner_vault}"
    );
    ensure!(
        peer_vault
            .as_array()
            .is_some_and(|rows| !rows.iter().any(|r| r["name"] == "remote-secret")),
        "vault entry leaked onto peer: {peer_vault}"
    );

    // Background providers including Pi and Antigravity are accepted when explicitly chosen.
    owner
        .post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "pi-bg",
                "kind": "pi",
                "displayName": "Pi BG",
                "enabled": true,
                "binaryPath": "/bin/sh",
            }),
            201,
        )
        .await?;
    owner
        .post_expect(
            "/api/provider-instances",
            json!({
                "id": new_id(),
                "instanceId": "agy-bg",
                "kind": "antigravity",
                "displayName": "AGY BG",
                "enabled": true,
                "binaryPath": "/bin/sh",
            }),
            201,
        )
        .await?;
    let bg_before = call(&peer, &fwd("provider-instances/background"), None, 200).await?;
    let bg_rev = bg_before["revision"].as_i64().unwrap_or(0);
    let bg_saved = call(
        &peer,
        &fwd("provider-instances/background"),
        Some(json!({
            "id": new_id(),
            "enabled": true,
            "providerInstance": "pi-bg",
            "model": "",
            "revision": bg_rev
        })),
        200,
    )
    .await?;
    ensure!(
        bg_saved["providerInstance"] == "pi-bg" && bg_saved["enabled"] == true,
        "unexpected background model saved: {bg_saved}"
    );
    let bg_agy = call(
        &peer,
        &fwd("provider-instances/background"),
        Some(json!({
            "id": new_id(),
            "enabled": true,
            "providerInstance": "agy-bg",
            "model": "gemini-4-hydrogen-low",
            "revision": bg_saved["revision"]
        })),
        200,
    )
    .await?;
    ensure!(
        bg_agy["providerInstance"] == "agy-bg"
            && bg_agy["model"] == "gemini-4-hydrogen-low"
            && bg_agy["enabled"] == true,
        "unexpected Antigravity background model saved: {bg_agy}"
    );

    // Decision model settings mutate owner only.
    let decisions_before = call(&peer, &fwd("settings/decisions"), None, 200).await?;
    let dec_rev = decisions_before["revision"].as_i64().unwrap_or(0);
    let saved_decisions = call(
        &peer,
        &fwd("settings/decisions"),
        Some(json!({
            "id": new_id(),
            "revision": dec_rev,
            "enabled": true,
            "memory": true,
            "routing": true,
            "ui": true,
            "provider": "typesafe",
            "model": "",
            "key": {"provider": "typesafe", "value": "test-typesafe-key-1234"}
        })),
        200,
    )
    .await?;
    ensure!(
        saved_decisions["keys"]["typesafe"] == true,
        "decision key not saved: {saved_decisions}"
    );
    let peer_decisions = peer.get("/api/settings/decisions").await?;
    ensure!(
        peer_decisions["keys"]["typesafe"] != true,
        "decision key leaked onto peer: {peer_decisions}"
    );

    // Email settings mutate owner only; inbound webhook remains blocked.
    let email_before = call(&peer, &fwd("email/settings"), None, 200).await?;
    let email_rev = email_before["revision"].as_i64().unwrap_or(0);
    call(
        &peer,
        &fwd("email/settings"),
        Some(json!({
            "id": new_id(),
            "revision": email_rev,
            "domain": "workshop.example.com"
        })),
        200,
    )
    .await?;
    let owner_email = owner.get("/api/email/settings").await?;
    let peer_email = peer.get("/api/email/settings").await?;
    ensure!(
        owner_email["domain"] == "workshop.example.com" && peer_email["domain"].is_null(),
        "email domain mismatch owner={owner_email} peer={peer_email}"
    );

    // Host-local and write-disallowed subroutes stay blocked.
    call(&peer, &fwd("skills/inherited"), Some(json!({})), 404).await?;
    call(&peer, &fwd("email/inbound"), Some(json!({})), 404).await?;
    call(&peer, &fwd("machines"), None, 404).await?;
    call(
        &peer,
        &fwd("pairing-codes"),
        Some(json!({"id": new_id()})),
        404,
    )
    .await?;
    call(&peer, &fwd("vault/respond"), Some(json!({})), 404).await?;
    call(&peer, &fwd("backup/restore"), Some(json!({})), 404).await?;
    Ok(())
}
