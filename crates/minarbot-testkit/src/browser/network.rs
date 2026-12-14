//! The tab's network as a test shapes it: a slow link, and requests held
//! before they leave the browser.

use super::Browser;
use crate::Result;
use serde_json::{json, Value};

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
        self.call(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": pattern, "requestStage": "Request"}]}),
        )
        .await?;
        Ok(())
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
