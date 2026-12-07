//! Sends whose acknowledgement never arrives: the caller marks them
//! uncertain and never sends them again.

use super::*;

#[tokio::test]
async fn offline_send_remains_explicitly_uncertain_across_caller_restart_without_replay(
) -> Result<()> {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let mut f = start(
        move |_| {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(Step::text("Reply"))
            }
        },
        json!({}),
        None,
    )
    .await?;
    f.b.shutdown().await?;
    let id = new_id();
    f.send_message(&id, "Offline").await?;
    let uncertain = f
        .wait_message(|row| row["id"] == id.as_str() && row["state"] == "uncertain")
        .await?;
    ensure!(
        uncertain["error"]
            .as_str()
            .unwrap_or_default()
            .contains("uncertain"),
        "offline error: {uncertain}"
    );
    restart_same_port(&mut f.a).await?;
    f.send_message(&id, "Offline").await?;
    pause(500).await;
    ensure!(
        requests.load(Ordering::SeqCst) == 0,
        "offline message reached a model"
    );
    Ok(())
}

/// Bridge hook: the first `send_message` MCP call to `target` is sent and
/// answered, then reported to the server as a lost acknowledgement. With
/// `hold`, the loss is reported only after `release` opens.
fn lose_send_ack(
    target: Arc<Mutex<String>>,
    armed: Arc<Mutex<bool>>,
    accepted: Gate,
    release: Option<Gate>,
) -> Extra {
    Arc::new(move |operation: &str, args: &Value| {
        if operation != "peer-http" {
            return None;
        }
        let url = args["url"].as_str().unwrap_or_default().to_owned();
        let body: Value = args["body"]
            .as_str()
            .and_then(|body| serde_json::from_str(body).ok())
            .unwrap_or(Value::Null);
        let expected = format!("{}/mcp", locked(&target));
        let matches = url == expected
            && body["method"] == "tools/call"
            && body["params"]["name"] == "send_message";
        if !matches || !*locked(&armed) {
            return None;
        }
        *locked(&armed) = false;
        let (args, accepted, release) = (args.clone(), accepted.clone(), release.clone());
        Some(Box::pin(async move {
            let _ = peer_http_request(&args).await;
            accepted.open();
            if let Some(release) = release {
                release.wait().await;
            }
            Err(BridgeError::new(503, "Fixture lost acknowledgement"))
        }))
    })
}

async fn accepted_remote_send_is_never_replayed(mode: &'static str) -> Result<()> {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let target = Arc::new(Mutex::new(String::new()));
    let armed = Arc::new(Mutex::new(false));
    let accepted = Gate::new();
    let held = Gate::new();
    let hook = lose_send_ack(
        target.clone(),
        armed.clone(),
        accepted.clone(),
        (mode == "restart-sending").then(|| held.clone()),
    );
    let mut f = start(
        move |_| {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(Step::text("Accepted once"))
            }
        },
        json!({}),
        Some(hook),
    )
    .await?;
    *locked(&target) = f.b.origin().to_owned();
    *locked(&armed) = true;
    let result = async {
        let id = new_id();
        f.send_message(&id, "Once").await?;
        tokio::time::timeout(REMOTE_WAIT, accepted.wait())
            .await
            .map_err(|_| "send_message never reached B")?;
        if mode == "restart-sending" {
            let port = crate::pr_support::port(&f.a)?;
            let config = f.a.config().clone().option("port", port);
            let release = held.clone();
            let (restart, ()) = tokio::join!(f.a.restart_with(config), async move {
                pause(50).await;
                release.open();
            });
            restart?;
        } else {
            f.wait_message(|row| row["id"] == id.as_str() && row["state"] == "uncertain")
                .await?;
        }
        *locked(&armed) = false;
        restart_same_port(&mut f.a).await?;
        f.send_message(&id, "Once").await?;
        // B runs the accepted send in its own time; a replay would show up
        // as a second model call shortly after the first.
        wait_count("Beta ran the accepted send", &requests, 1).await?;
        pause(500).await;
        ensure!(
            requests.load(Ordering::SeqCst) == 1,
            "remote send replayed: {} model calls",
            requests.load(Ordering::SeqCst)
        );
        ensure!(
            f.beta_threads().await?.len() == 1,
            "remote send delivered twice"
        );
        let messages = f.messages().await?;
        ensure!(
            messages[0]["state"] == "uncertain",
            "lost acknowledgement state: {}",
            messages[0]
        );
        Ok(())
    }
    .await;
    held.open();
    result
}

#[tokio::test]
async fn accepted_remote_send_is_never_replayed_lost_ack() -> Result<()> {
    accepted_remote_send_is_never_replayed("lost-ack").await
}

#[tokio::test]
async fn accepted_remote_send_is_never_replayed_restart_sending() -> Result<()> {
    accepted_remote_send_is_never_replayed("restart-sending").await
}
