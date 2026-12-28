//! The stdio MCP bridge Claude Code starts as `minarbot-server --mcp-stdio`:
//! it forwards each JSON-RPC line to Minarbot's `/mcp` and writes the reply.
//!
//! Every request gets an answer and only the end of standard input ends the
//! bridge. A request it cannot forward or a reply it cannot deliver becomes a
//! JSON-RPC error for that request, so one failed call never takes Minarbot's
//! tools away for the rest of the turn.

use crate::files::rich_html::MCP_INPUT_LIMIT;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// The largest reply the bridge delivers. It is above what every tool returns
/// within its own limits: a screenshot of up to 8 MiB of base64, an
/// `html_preview` of up to 2 MiB, or 256 KiB of `run_shell` output however it
/// is escaped.
pub const REPLY_LIMIT: usize = 16 * 1024 * 1024;
/// Bytes kept from the end of an oversized request line, where Claude Code
/// writes the request's `id`.
const TAIL: usize = 128;

pub async fn run() -> crate::db::Result<()> {
    let url = url::Url::parse(&std::env::var("MINARBOT_MCP_URL")?)?;
    if url.scheme() != "http"
        || !url.host_str().is_some_and(|v| {
            v.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        })
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/mcp"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Invalid local MCP address".into());
    }
    let token = std::env::var("MINARBOT_MCP_TOKEN")?;
    let bridge = Bridge::new(url, token, REPLY_LIMIT)?;
    bridge
        .serve(std::io::stdin().lock(), std::io::stdout().lock())
        .await
}

pub(crate) struct Bridge {
    client: reqwest::Client,
    url: url::Url,
    token: String,
    limit: usize,
}

/// One line of standard input.
enum Line {
    Request(Vec<u8>),
    /// A line over [`MCP_INPUT_LIMIT`], with its last bytes.
    Oversized(Vec<u8>),
}

impl Bridge {
    pub(crate) fn new(url: url::Url, token: String, limit: usize) -> crate::db::Result<Self> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(130))
            .build()?;
        Ok(Self {
            client,
            url,
            token,
            limit,
        })
    }

    /// Answers each request line of `input` on `output` until `input` ends.
    pub(crate) async fn serve(
        &self,
        mut input: impl BufRead,
        mut output: impl Write,
    ) -> crate::db::Result<()> {
        while let Some(line) = read_line(&mut input)? {
            let reply = match line {
                Line::Request(line) => match serde_json::from_slice::<Value>(&line) {
                    Ok(message) => self.forward(&message).await,
                    Err(_) if line.iter().all(u8::is_ascii_whitespace) => None,
                    Err(_) => Some(failure(&Value::Null, -32700, "The request is not valid JSON.")),
                },
                Line::Oversized(tail) => Some(failure(
                    &tail_id(&tail),
                    -32600,
                    &format!(
                        "The request is larger than {} KiB, so Minarbot did not run it. Send less at once, for example a smaller file.",
                        MCP_INPUT_LIMIT / 1024
                    ),
                )),
            };
            if let Some(reply) = reply {
                serde_json::to_writer(&mut output, &reply)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// Minarbot's answer to `message`. A notification gets none, even when
    /// forwarding it failed.
    async fn forward(&self, message: &Value) -> Option<Value> {
        let id = message.get("id")?;
        Some(match self.exchange(message).await {
            Ok(reply) => reply,
            Err(Failed::TooLarge) => failure(
                id,
                -32603,
                &format!(
                    "The reply was larger than {} MiB, so Minarbot did not deliver it. The tool may have run; ask for a smaller result, for example fewer lines of output.",
                    self.limit / (1024 * 1024)
                ),
            ),
            Err(Failed::Request) => failure(id, -32603, "MCP request failed."),
            Err(Failed::Invalid) => failure(id, -32603, "Minarbot's reply was not valid JSON."),
        })
    }

    async fn exchange(&self, message: &Value) -> Result<Value, Failed> {
        let mut request = self
            .client
            .post(self.url.clone())
            .bearer_auth(&self.token)
            .json(message);
        if message["method"] == "tools/call"
            && message["params"]["name"].as_str().is_some_and(|name| {
                // These wait for the owner or for a long command.
                matches!(name, "run_shell" | "dev_server")
                    || crate::files::components::TOOLS.contains(&name)
            })
        {
            request = request.timeout(std::time::Duration::from_secs(
                crate::files::components::FORM_WAIT_SECONDS + 10,
            ));
        }
        let mut response = request.send().await.map_err(|_| Failed::Request)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Failed::Request)? {
            if bytes.len() + chunk.len() > self.limit {
                return Err(Failed::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        if !response.status().is_success() {
            return Err(Failed::Request);
        }
        serde_json::from_slice(&bytes).map_err(|_| Failed::Invalid)
    }
}

enum Failed {
    Request,
    TooLarge,
    Invalid,
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

/// Reads one line of at most [`MCP_INPUT_LIMIT`] bytes. A longer line is
/// read to its end in bounded memory, keeping only its last bytes.
fn read_line(input: &mut impl BufRead) -> std::io::Result<Option<Line>> {
    let mut line = Vec::new();
    let mut tail = Vec::new();
    let mut oversized = false;
    loop {
        let buffer = input.fill_buf()?;
        if buffer.is_empty() {
            break;
        }
        let (chunk, done) = match buffer.iter().position(|&b| b == b'\n') {
            Some(at) => (&buffer[..=at], true),
            None => (buffer, false),
        };
        let used = chunk.len();
        if oversized || line.len() + chunk.len() > MCP_INPUT_LIMIT + 1 {
            if !oversized {
                tail = std::mem::take(&mut line);
                oversized = true;
            }
            tail.extend_from_slice(chunk);
            let excess = tail.len().saturating_sub(TAIL);
            tail.drain(..excess);
        } else {
            line.extend_from_slice(chunk);
        }
        input.consume(used);
        if done {
            break;
        }
    }
    Ok(if oversized {
        Some(Line::Oversized(tail))
    } else if line.is_empty() {
        None
    } else {
        Some(Line::Request(line))
    })
}

/// The `id` that ends an oversized request line, as Claude Code writes them.
fn tail_id(tail: &[u8]) -> Value {
    let text = String::from_utf8_lossy(tail);
    let text = text.trim_end().strip_suffix('}').unwrap_or_default();
    let Some((_, id)) = text.rsplit_once("\"id\":") else {
        return Value::Null;
    };
    match serde_json::from_str::<Value>(id.trim()) {
        Ok(id @ (Value::Number(_) | Value::String(_))) => id,
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests;
