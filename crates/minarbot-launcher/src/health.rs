//! Decides when a started server counts as healthy.
//!
//! A server proves itself on `/api/launcher/health`: it writes to its database, reads
//! the row back and removes it. A release from before that endpoint answers without the
//! endpoint's header, and only then does answering `/api/environment` with the right
//! version count, as it did for those releases.
use crate::{launcher::Launcher, Result};
use minarbot_launcher::files::{json, path_for};
use serde_json::Value;
use std::time::Duration;
use tokio::time::{sleep, timeout, Instant};

/// Marks a response from the health endpoint itself, so an older server's answer to an
/// unknown path is never mistaken for a failed check.
const HEALTH_HEADER: &str = "x-minarbot-launcher-health";

enum Probe {
    Healthy,
    Absent,
    Failing(String),
}

impl Launcher {
    pub(crate) async fn health(&self, id: &str) -> Result<()> {
        let version =
            json(&path_for(&self.config.releases, id)?.join("release.json"))?["version"].clone();
        let deadline = Instant::now() + self.config.timeout;
        let mut failing = None;
        while !self.stopping.get() && Instant::now() < deadline {
            if self.child_exited()? {
                return Err(self.exit_reason().await.into());
            }
            let probe = async {
                match probe(self.config.port, &version).await? {
                    Probe::Absent => environment(self.config.port, &version)
                        .await
                        .map(|()| Probe::Healthy),
                    probe => Ok(probe),
                }
            };
            match timeout(Duration::from_millis(1500), probe).await {
                Ok(Ok(Probe::Healthy)) => return Ok(()),
                Ok(Ok(Probe::Failing(reason))) => failing = Some(reason),
                _ => {}
            }
            sleep(Duration::from_millis(100)).await;
        }
        Err(if self.stopping.get() {
            "Launcher stopped during update.".into()
        } else if let Some(reason) = failing {
            format!("Candidate could not use its database: {reason}")
        } else {
            "Candidate health check timed out or reported a different version.".into()
        }
        .into())
    }
}
fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(1500))
        .build()?)
}
async fn body(mut response: reqwest::Response) -> Result<Value> {
    if response.content_length().unwrap_or(0) >= 8192 {
        return Err("Invalid health response".into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > 16384 {
            return Err("Health response too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&body)?)
}
async fn probe(port: u16, version: &Value) -> Result<Probe> {
    let response = client()?
        .get(format!("http://127.0.0.1:{port}/api/launcher/health"))
        .send()
        .await?;
    let marked = response.headers().get(HEALTH_HEADER).is_some();
    let status = response.status();
    // Read the answer to the end either way, as a client that hangs up early can break
    // a simple server's reply.
    let value = body(response).await;
    if !marked {
        return Ok(Probe::Absent);
    }
    let value = value?;
    if value["version"] != *version {
        return Err("Wrong health version".into());
    }
    if status == 200 && value["database"] == "ok" {
        return Ok(Probe::Healthy);
    }
    let reason: String = value["error"]
        .as_str()
        .unwrap_or("The health check failed.")
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    Ok(Probe::Failing(reason))
}
async fn environment(port: u16, version: &Value) -> Result<()> {
    let response = client()?
        .get(format!("http://127.0.0.1:{port}/api/environment"))
        .send()
        .await?;
    if response.status() != 200 {
        return Err("Invalid health response".into());
    }
    if body(response).await?["version"] != *version {
        return Err("Wrong health version".into());
    }
    Ok(())
}
