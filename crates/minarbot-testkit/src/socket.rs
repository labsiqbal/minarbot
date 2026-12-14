//! A WebSocket client for JSON text protocols, such as the Browser panel's.

use crate::Result;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, http::HeaderName, Message},
    MaybeTlsStream, WebSocketStream,
};

pub struct JsonSocket(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl JsonSocket {
    /// Connects to `url` (`http://` or `ws://`) as a page on `origin` would.
    pub async fn connect(url: &str, origin: &str) -> Result<Self> {
        Self::connect_with(url, origin, &[]).await
    }

    /// Connects as [`JsonSocket::connect`] does, sending `headers` too, such
    /// as a browser's cookie.
    pub async fn connect_with(url: &str, origin: &str, headers: &[(&str, &str)]) -> Result<Self> {
        let mut request = url.replacen("http", "ws", 1).into_client_request()?;
        request.headers_mut().insert("origin", origin.parse()?);
        for (name, value) in headers {
            request
                .headers_mut()
                .insert(HeaderName::from_bytes(name.as_bytes())?, value.parse()?);
        }
        let (stream, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(request),
        )
        .await
        .map_err(|_| "WebSocket upgrade timed out")??;
        Ok(Self(stream))
    }

    pub async fn send(&mut self, value: &Value) -> Result<()> {
        self.0.send(Message::Text(value.to_string().into())).await?;
        Ok(())
    }

    /// Waits up to `wait` for the server to end the connection, skipping
    /// any messages before that.
    pub async fn closed_within(&mut self, wait: Duration) -> Result<()> {
        tokio::time::timeout(wait, async {
            while let Some(message) = self.0.next().await {
                if message.is_err() || matches!(message, Ok(Message::Close(_))) {
                    return;
                }
            }
        })
        .await
        .map_err(|_| "the WebSocket stayed open".into())
    }

    /// The first JSON text message `accept` takes within `wait`; earlier
    /// messages are skipped.
    pub async fn until(
        &mut self,
        wait: Duration,
        accept: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        tokio::time::timeout(wait, async {
            while let Some(message) = self.0.next().await {
                if let Message::Text(text) = message? {
                    let value: Value = serde_json::from_str(&text)?;
                    if accept(&value) {
                        return Ok(value);
                    }
                }
            }
            Err("WebSocket closed".into())
        })
        .await
        .map_err(|_| "no matching WebSocket message in time")?
    }
}
