//! Decides when a started server counts as healthy.
use crate::{launcher::Launcher, Result};
use minarbot_launcher::files::{json, path_for};
use serde_json::Value;
use std::time::Duration;
use tokio::time::{sleep, timeout, Instant};

impl Launcher {
    pub(crate) async fn health(&self, id: &str) -> Result<()> {
        let version =
            json(&path_for(&self.config.releases, id)?.join("release.json"))?["version"].clone();
        let deadline = Instant::now() + self.config.timeout;
        while !self.stopping.get() && Instant::now() < deadline {
            if self.child_exited()? {
                return Err(self.exit_reason().await.into());
            }
            if timeout(
                Duration::from_millis(500),
                health_request(self.config.port, &version),
            )
            .await
            .is_ok_and(|v| v.is_ok())
            {
                return Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
        Err(if self.stopping.get() {
            "Launcher stopped during update."
        } else {
            "Candidate health check timed out or reported a different version."
        }
        .into())
    }
}
async fn health_request(port: u16, version: &Value) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(500))
        .build()?;
    let mut response = client
        .get(format!("http://127.0.0.1:{port}/api/environment"))
        .send()
        .await?;
    if response.status() != 200 || response.content_length().unwrap_or(0) >= 8192 {
        return Err("Invalid health response".into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > 16384 {
            return Err("Health response too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    if serde_json::from_slice::<Value>(&body)?["version"] != *version {
        return Err("Wrong health version".into());
    }
    Ok(())
}
