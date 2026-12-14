//! Requests from the managed server over the launcher's private control socket.
use crate::{launcher::Launcher, state::valid_request_id, Result};
use serde_json::{json, Value};
use std::{rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

impl Launcher {
    pub(crate) fn request(self: &Rc<Self>, request: Value) -> Result<Value> {
        let keys = if request["type"] == "apply" {
            &["type", "id", "target", "version"][..]
        } else if request["type"] == "trial" || request["type"] == "return" {
            &["type", "id"][..]
        } else {
            &["type"][..]
        };
        if request
            .as_object()
            .ok_or("Invalid control request.")?
            .keys()
            .any(|key| !keys.contains(&key.as_str()))
        {
            return Err("Invalid control request.".into());
        }
        match request["type"].as_str() {
            Some("apply") => self.accept(&request),
            Some("return") => self.request_return(request["id"].as_str().unwrap_or_default()),
            Some("trial") => {
                let id = request["id"]
                    .as_str()
                    .filter(|id| valid_request_id(id))
                    .ok_or("Invalid update request.")?;
                let state = self.state.borrow();
                let attempt = state
                    .last_attempt
                    .as_ref()
                    .filter(|a| a.id == id)
                    .ok_or("Unknown update trial.")?;
                Ok(json!({"committed":attempt.status=="done" && state.current==attempt.target}))
            }
            Some("status") => {
                let mut value = serde_json::to_value(&*self.state.borrow())?;
                value
                    .as_object_mut()
                    .ok_or("Invalid launcher state.")?
                    .remove("receipts");
                value["releasePublicKey"] = json!(minarbot_launcher::RELEASE_PUBLIC_KEY);
                value["canReturn"] = json!(self.can_return());
                Ok(value)
            }
            _ => Err("Unknown control request.".into()),
        }
    }
}
pub(crate) async fn control(launcher: Rc<Launcher>, mut socket: UnixStream) {
    let result = timeout(Duration::from_secs(15), async {
        let mut buffer = Vec::new();
        loop {
            let mut bytes = [0; 4097];
            let n = socket.read(&mut bytes).await?;
            if n == 0 {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
            buffer.extend_from_slice(&bytes[..n]);
            if buffer.len() > 4096 {
                return Ok(());
            }
            if let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                let response = serde_json::from_slice(&buffer[..end])
                    .map_err(Into::into)
                    .and_then(|request| launcher.request(request));
                let value = match response {
                    Ok(value) => value,
                    Err(error) => json!({"error":error.to_string()}),
                };
                socket.write_all(format!("{value}\n").as_bytes()).await?;
                socket.shutdown().await?;
                return Ok(());
            }
        }
    })
    .await;
    let _ = result;
}
