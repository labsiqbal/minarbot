//! Side-by-side Stable and Nightly channels: isolated state, independent feeds,
//! and SemVer prerelease upgrade ordering.

use minarbot_testkit::{
    base64::{engine::general_purpose::STANDARD, Engine},
    prelude::*,
    relay::{Answer, Relay},
    release_fixture::{self, MockLauncher},
};
use std::{collections::HashMap, sync::Arc};

fn signed_manifest(
    key: &ring::signature::Ed25519KeyPair,
    version: &str,
    commit: &str,
    notes: &str,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let id = format!("{version}-{}", &commit[..12]);
    let archive = format!("minarbot-{version}-linux-x86_64.tar.gz");
    let manifest = json!({
        "version": version,
        "id": id,
        "commit": commit,
        "archive": archive,
        "sha256": "a".repeat(64),
        "size": 1024,
        "notes": notes,
        "created": "2026-12-08T00:00:00Z",
    });
    let body = format!("{}\n", serde_json::to_string_pretty(&manifest)?).into_bytes();
    let sig = STANDARD.encode(key.sign(&body).as_ref()).into_bytes();
    Ok((body, sig))
}

#[tokio::test]
async fn stable_and_nightly_run_side_by_side_with_isolated_state_and_feeds() -> Result<()> {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "ed25519 pkcs8")?;
    let key =
        ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "ed25519 key")?;
    let pub_b64 = STANDARD.encode(ring::signature::KeyPair::public_key(&key).as_ref());

    let (stable_manifest, stable_sig) = signed_manifest(
        &key,
        "99.1.0",
        "1111111111111111111111111111111111111111",
        "Stable release 99.1.0",
    )?;
    let (nightly_manifest, nightly_sig) = signed_manifest(
        &key,
        "99.1.0-nightly.20261209.2",
        "2222222222222222222222222222222222222222",
        "Nightly trunk build 2",
    )?;

    let mut routes_map = HashMap::new();
    routes_map.insert(
        "/releases/latest/download/latest.json".to_owned(),
        stable_manifest,
    );
    routes_map.insert(
        "/releases/latest/download/latest.json.sig".to_owned(),
        stable_sig,
    );
    routes_map.insert(
        "/releases/download/nightly/nightly.json".to_owned(),
        nightly_manifest,
    );
    routes_map.insert(
        "/releases/download/nightly/nightly.json.sig".to_owned(),
        nightly_sig,
    );
    let shared = Arc::new(routes_map);

    let feed_origin = Relay::start(move |exchange| {
        let map = shared.clone();
        async move {
            match map.get(&exchange.path) {
                Some(body) => Ok(Answer::bytes(200, Vec::new(), body.clone())),
                None => Ok(Answer::empty(404, Vec::new())),
            }
        }
    })
    .await?;
    let feed_base = format!("{}/releases", feed_origin.origin());

    let stable_root = TestRoot::new()?;
    let nightly_root = TestRoot::new()?;
    let stable_releases = stable_root.dir("stable-releases")?;
    let nightly_releases = nightly_root.dir("nightly-releases")?;

    // Publish an older same-core nightly build (`99.1.0-nightly.20261208.1`)
    // as current on Nightly to verify nightly-to-nightly SemVer upgrade detection.
    let old_nightly = release_fixture::publish(
        &nightly_releases,
        "99.1.0-nightly.20261208.1",
        "aaaaaaaa11111111111111111111111111111111",
        "Nightly trunk build 1",
    )?;
    let old_nightly_id = old_nightly["id"]
        .as_str()
        .ok_or("nightly release id")?
        .to_owned();
    // Remove local feed/latest.json so the GitHub nightly.json feed drives available.
    let _ = std::fs::remove_file(nightly_releases.join("feed/latest.json"));
    let nightly_socket = nightly_root.path().join("nightly-launcher.sock");
    let _nightly_launcher = MockLauncher::start(
        &nightly_socket,
        move |_| json!({"protocol": 1, "current": old_nightly_id}),
    )
    .await?;

    let stable_app = stable_root
        .start(ServerConfig::new().option("channel", "stable").option(
            "updates",
            json!({
                "releasesDir": stable_releases,
                "testReleaseBaseUrl": feed_base,
                "testReleasePublicKey": pub_b64,
            }),
        ))
        .await?;

    let nightly_app = nightly_root
        .start(ServerConfig::new().option("channel", "nightly").option(
            "updates",
            json!({
                "releasesDir": nightly_releases,
                "launcherSocket": nightly_socket,
                "testReleaseBaseUrl": feed_base,
                "testReleasePublicKey": pub_b64,
            }),
        ))
        .await?;

    // 1. State isolation: creating an agent on Nightly never mutates Stable.
    nightly_app
        .post_expect(
            "/api/agents",
            json!({
                "runtime": "api",
                "id": new_id(),
                "name": "Nightly Self-Host Builder",
                "model": "fixture",
                "instructions": "Build Minarbot."
            }),
            201,
        )
        .await?;
    let stable_agents = stable_app.get_expect("/api/agents", 200).await?;
    let nightly_agents = nightly_app.get_expect("/api/agents", 200).await?;
    ensure!(
        stable_agents["agents"].as_array().map(Vec::len) == Some(0)
            && nightly_agents["agents"].as_array().map(Vec::len) == Some(1),
        "channel databases collided: stable={stable_agents}, nightly={nightly_agents}"
    );

    // 2. Independent channels & signed GitHub manifest feeds (`latest.json` vs `nightly.json`).
    let stable_updates = stable_app.get_expect("/api/updates", 200).await?;
    let nightly_updates = nightly_app.get_expect("/api/updates", 200).await?;
    ensure!(
        stable_updates["channel"] == "stable" && stable_updates["available"]["version"] == "99.1.0",
        "unexpected stable update state: {stable_updates}"
    );
    ensure!(
        nightly_updates["channel"] == "nightly"
            && nightly_updates["current"]["version"] == "99.1.0-nightly.20261208.1"
            && nightly_updates["available"]["version"] == "99.1.0-nightly.20261209.2",
        "unexpected nightly update state: {nightly_updates}"
    );
    Ok(())
}

#[tokio::test]
async fn machine_install_commands_follow_the_source_release_channel() -> Result<()> {
    for (channel, version) in [
        ("stable", "99.0.0"),
        ("nightly", "99.0.0-nightly.20261212.1"),
    ] {
        let root = TestRoot::new()?;
        let releases = root.dir("releases")?;
        let build = release_fixture::publish(
            &releases,
            version,
            "aaaaaaaa11111111111111111111111111111111",
            "Installed release",
        )?;
        release_fixture::select(
            &releases,
            "current",
            build["id"].as_str().ok_or("release id")?,
        )?;
        let app = root
            .start(
                ServerConfig::new()
                    .option("channel", channel)
                    .option("updates", json!({"releasesDir":releases})),
            )
            .await?;
        let token = app
            .post_expect("/api/install/tokens", json!({"id":new_id()}), 201)
            .await?;
        ensure!(
            token["channel"] == channel,
            "wrong channel for installation from {channel}"
        );
    }
    Ok(())
}
