//! The tab's network as a test shapes it: a slow link, and requests held
//! before they leave the browser.

use super::Browser;
use crate::{server::WAIT, Result};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const FETCH_BARRIER: &str = "__minarbot_fetch_barrier";

impl Browser {
    /// Throttle the tab to `kbit` kilobits per second each way with
    /// `latency` milliseconds of round trip, as Chrome's network panel does.
    /// `kbit` 0 lifts the limit and brings the tab back online.
    pub async fn throttle(&self, kbit: u32, latency: u32) -> Result<()> {
        let bytes = if kbit == 0 {
            -1.0
        } else {
            f64::from(kbit) * 1000.0 / 8.0
        };
        self.call(
            "Network.emulateNetworkConditions",
            json!({"offline": false, "latency": latency,
                "downloadThroughput": bytes, "uploadThroughput": bytes}),
        )
        .await?;
        Ok(())
    }

    /// Pause every request whose URL matches `pattern` (`*` and `?` are
    /// wildcards) before it is sent. [`Browser::paused`] hands them to the
    /// test, which resumes them with [`Browser::resume`] or keeps them
    /// waiting, as a server that does not answer would.
    pub async fn pause_requests(&self, pattern: &str) -> Result<()> {
        self.pause_patterns(vec![json!({
            "urlPattern": pattern,
            "requestStage": "Request"
        })])
        .await
    }

    /// Enable CDP Fetch interception for `patterns` and, when an HTTP(S)
    /// document is already loaded, wait until the renderer's subresource
    /// loader routes a probe `fetch` through the interceptor.
    ///
    /// Chromium answers `Fetch.enable` from the browser process before the
    /// asynchronous `UpdateSubresourceLoaderFactories` update reaches the
    /// renderer, so a `fetch` triggered immediately after `Fetch.enable`
    /// under CPU load can otherwise bypass interception.
    pub async fn pause_patterns(&self, mut patterns: Vec<Value>) -> Result<()> {
        let probe_base = self
            .evaluate(
                "location.protocol === 'http:' || location.protocol === 'https:' \
                 ? location.origin + location.pathname : ''",
            )
            .await?
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if probe_base.is_empty() {
            self.call("Fetch.enable", json!({"patterns": patterns}))
                .await?;
            return Ok(());
        }
        let token = format!("{FETCH_BARRIER}-{}", crate::new_id());
        patterns.push(json!({
            "urlPattern": format!("*{token}*"),
            "requestStage": "Request"
        }));
        self.call("Fetch.enable", json!({"patterns": patterns}))
            .await?;
        self.wait_fetch_active(&probe_base, &token).await
    }

    async fn wait_fetch_active(&self, probe_base: &str, token: &str) -> Result<()> {
        let deadline = Instant::now() + WAIT;
        let mut attempt = 0_u32;
        loop {
            let marker = format!("{token}={attempt}");
            let url = format!("{probe_base}?{marker}");
            self.evaluate(&format!(
                "(() => {{ \
                    const state = {{ done: false }}; \
                    window.__minarbotFetchBarrier = state; \
                    fetch({}, {{ cache: 'no-store' }}) \
                        .then(() => {{ state.done = true; }}) \
                        .catch(() => {{ state.done = true; }}); \
                    return true; \
                }})()",
                json!(url)
            ))
            .await?;
            loop {
                if let Some(paused) = self.take_paused_matching(&marker) {
                    let id = paused["requestId"].as_str().ok_or("paused barrier id")?;
                    match self
                        .call(
                            "Fetch.fulfillRequest",
                            json!({"requestId": id, "responseCode": 200, "body": ""}),
                        )
                        .await
                    {
                        Err(error) if error.to_string().contains("Invalid InterceptionId") => {}
                        other => {
                            other?;
                        }
                    }
                    let _ = self.evaluate("delete window.__minarbotFetchBarrier").await;
                    return Ok(());
                }
                if self
                    .evaluate("Boolean(window.__minarbotFetchBarrier?.done)")
                    .await?
                    == true
                {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = self.evaluate("delete window.__minarbotFetchBarrier").await;
                    return Err("timed out waiting for Fetch.enable to activate in renderer".into());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if Instant::now() >= deadline {
                let _ = self.evaluate("delete window.__minarbotFetchBarrier").await;
                return Err("timed out waiting for Fetch.enable to activate in renderer".into());
            }
            attempt += 1;
        }
    }

    fn take_paused_matching(&self, needle: &str) -> Option<Value> {
        let mut state = self.state.lock().ok()?;
        let index = state.paused.iter().position(|request| {
            request["request"]["url"]
                .as_str()
                .is_some_and(|url| url.contains(needle))
        })?;
        Some(state.paused.remove(index))
    }

    /// Ends a paused request as a connection reset would, before the server
    /// sees it.
    pub async fn fail(&self, request: &Value) -> Result<()> {
        let id = request["requestId"].as_str().ok_or("paused request id")?;
        self.call(
            "Fetch.failRequest",
            json!({"requestId": id, "errorReason": "ConnectionReset"}),
        )
        .await?;
        Ok(())
    }

    /// Requests paused since the last call: each has `requestId` and
    /// `request` (`url`, `method`).
    pub fn paused(&self) -> Vec<Value> {
        self.state
            .lock()
            .map(|mut state| std::mem::take(&mut state.paused))
            .unwrap_or_default()
    }

    /// Send a paused request on. A request the page gave up on meanwhile
    /// is gone, which is not an error.
    pub async fn resume(&self, request: &Value) -> Result<()> {
        let id = request["requestId"].as_str().ok_or("paused request id")?;
        match self
            .call("Fetch.continueRequest", json!({"requestId": id}))
            .await
        {
            Err(error) if error.to_string().contains("Invalid InterceptionId") => Ok(()),
            other => other.map(drop),
        }
    }

    /// Stop pausing requests; requests still paused are sent on.
    pub async fn stop_pausing(&self) -> Result<()> {
        for request in self.paused() {
            self.resume(&request).await?;
        }
        self.call("Fetch.disable", json!({})).await?;
        Ok(())
    }
}
