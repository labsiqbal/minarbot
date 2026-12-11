//! Local stdio MCP transport (`stdio://<program>?arg=...`).
//!
//! Spawns a local MCP server process without a shell, speaks newline-delimited
//! JSON-RPC 2.0 over stdin/stdout with strict timeouts and byte caps, and kills
//! the child process on drop.

use super::{error, Failure, Result};
use serde_json::{json, Value};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

const MAX_ARGS: usize = 32;
const MAX_LINE_BYTES: usize = 512 * 1024;
const RPC_TIMEOUT: Duration = Duration::from_secs(20);

pub fn is_stdio_url(url: &str) -> bool {
    url.starts_with("stdio://")
}

/// Parses and validates a canonical `stdio://<program>[?arg=...&arg=...]` URL.
pub fn parse_stdio_url(raw: &str) -> Result<(String, Vec<String>)> {
    let rest = raw
        .strip_prefix("stdio://")
        .ok_or_else(|| error(400, "Invalid stdio MCP command URL."))?;
    let (program_raw, query_raw) = rest.split_once('?').unwrap_or((rest, ""));
    let program = url::form_urlencoded::parse(format!("p={program_raw}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    if program.is_empty()
        || program.len() > 512
        || program.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(error(
            400,
            "Invalid stdio MCP command. Provide a binary name or path without whitespace.",
        ));
    }
    let mut args = Vec::new();
    if !query_raw.is_empty() {
        for (k, v) in url::form_urlencoded::parse(query_raw.as_bytes()) {
            if k != "arg" {
                return Err(error(400, "Unsupported stdio MCP query parameter."));
            }
            if args.len() >= MAX_ARGS
                || v.len() > 1024
                || v.chars()
                    .any(|c| c == '\0' || (c.is_control() && c != '\t'))
            {
                return Err(error(400, "Invalid stdio MCP argument."));
            }
            args.push(v.into_owned());
        }
    }
    Ok((program, args))
}

pub fn canonical_stdio_url(raw: &str) -> Result<String> {
    let (program, args) = parse_stdio_url(raw)?;
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for arg in &args {
        ser.append_pair("arg", arg);
    }
    let qs = ser.finish();
    let encoded_prog: String = url::form_urlencoded::byte_serialize(program.as_bytes()).collect();
    if qs.is_empty() {
        Ok(format!("stdio://{encoded_prog}"))
    } else {
        Ok(format!("stdio://{encoded_prog}?{qs}"))
    }
}

pub(super) struct StdioSession {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    seq: i64,
    bytes: usize,
}

impl StdioSession {
    pub(super) async fn open(url: &str) -> Result<Self> {
        let (program, args) = parse_stdio_url(url)?;
        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|_| {
            error(
                502,
                format!("Could not start local stdio MCP command '{program}'."),
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| error(502, "MCP stdio pipe unavailable."))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| error(502, "MCP stdio pipe unavailable."))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout).lines(),
            seq: 0,
            bytes: 0,
        })
    }

    pub(super) async fn notify(&mut self, method: &str) -> Result<()> {
        let mut line = json!({"jsonrpc":"2.0","method":method}).to_string();
        line.push('\n');
        timeout(RPC_TIMEOUT, self.stdin.write_all(line.as_bytes()))
            .await
            .map_err(|_| error(502, "MCP stdio notification timed out."))?
            .map_err(|_| error(502, "MCP stdio write failed."))?;
        let _ = timeout(RPC_TIMEOUT, self.stdin.flush()).await;
        Ok(())
    }

    pub(super) async fn rpc_with_limit(
        &mut self,
        method: &str,
        params: Value,
        document_limit: Option<usize>,
    ) -> Result<Value> {
        self.seq += 1;
        let id = self.seq;
        let mut line = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string();
        line.push('\n');
        timeout(RPC_TIMEOUT, self.stdin.write_all(line.as_bytes()))
            .await
            .map_err(|_| error(502, "MCP stdio request timed out."))?
            .map_err(|_| error(502, "MCP stdio write failed."))?;
        timeout(RPC_TIMEOUT, self.stdin.flush())
            .await
            .map_err(|_| error(502, "MCP stdio flush timed out."))?
            .map_err(|_| error(502, "MCP stdio flush failed."))?;

        let limit = document_limit.unwrap_or(MAX_LINE_BYTES);
        let deadline = tokio::time::Instant::now() + RPC_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(error(502, "MCP stdio response timed out."));
            }
            let next = timeout(remaining, self.stdout.next_line())
                .await
                .map_err(|_| error(502, "MCP stdio response timed out."))?
                .map_err(|_| error(502, "MCP stdio read failed."))?;
            let Some(raw) = next else {
                return Err(error(
                    502,
                    "Local stdio MCP process exited before answering.",
                ));
            };
            if document_limit.is_none() {
                self.bytes += raw.len();
            }
            if raw.len() > limit || (document_limit.is_none() && self.bytes > MAX_LINE_BYTES) {
                return Err(error(502, "MCP stdio response exceeded size limit."));
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() || !trimmed.starts_with('{') {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if msg.get("id") != Some(&json!(id)) {
                continue;
            }
            if msg.get("error").is_some() {
                return Err(error(502, "Local stdio MCP server returned an error."));
            }
            return msg.get("result").cloned().ok_or_else(|| {
                Failure::new(502, "data_error", "MCP stdio response missing result.")
            });
        }
    }

    pub(super) async fn close(mut self) {
        let _ = self.child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_validates_stdio_urls() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let (prog, args) = parse_stdio_url("stdio://npx?arg=-y&arg=%40mcp%2Fserver-memory")
            .map_err(|e| e.message)?;
        assert_eq!(prog, "npx");
        assert_eq!(args, vec!["-y", "@mcp/server-memory"]);

        let canon = canonical_stdio_url("stdio://%2Fusr%2Fbin%2Fnode?arg=server.js")
            .map_err(|e| e.message)?;
        assert_eq!(canon, "stdio://%2Fusr%2Fbin%2Fnode?arg=server.js");

        assert!(parse_stdio_url("stdio://").is_err());
        assert!(parse_stdio_url("stdio://bad cmd").is_err());
        assert!(parse_stdio_url("stdio://npx?foo=bar").is_err());
        assert!(parse_stdio_url("https://example.com").is_err());
        Ok(())
    }
}
