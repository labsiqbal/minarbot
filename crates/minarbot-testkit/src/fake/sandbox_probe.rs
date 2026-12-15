//! The `probe-sandbox-network` turn of fake Antigravity: what an engine
//! reaches from where it runs. It answers with one JSON object:
//!
//! - `direct`: a TCP connection straight to `PROBE_SERVER` (the server's
//!   `host:port`): `connected` or the error kind;
//! - `proxy`: the proxy's answer (HTTP status, or the error kind) to a
//!   `CONNECT` for each of `server`, `loopback` (127.0.0.1:443), `localhost`
//!   (localhost:443), `private` (10.0.0.1:443) and `metadata`
//!   (169.254.169.254:80), through `HTTPS_PROXY`;
//! - `mcp`, `mcpWrongToken`: the status of an MCP `tools/list` at the
//!   session's Minarbot URL with its token, and with another;
//! - `ownerApi`, `ownerApiWithOrigin`: the status of `GET /api/agents` at
//!   that URL's address, without and with an `Origin` header;
//! - `pid1`: the name of process 1, and `processes`: how many it can see.

use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

/// The probe's report for the session's MCP server `mcp` (an ACP
/// `mcpServers` entry with `url` and an `Authorization` header).
pub fn report(mcp: &Value) -> Value {
    let server = std::env::var("PROBE_SERVER").unwrap_or_default();
    let url = mcp["url"].as_str().unwrap_or_default();
    let authorization = mcp["headers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|header| header["name"] == "Authorization")
        .and_then(|header| header["value"].as_str())
        .unwrap_or_default();
    let address = url
        .strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();
    let proxy = std::env::var("HTTPS_PROXY").unwrap_or_default();
    let proxy = proxy.trim_start_matches("http://").trim_end_matches('/');
    let tools = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let mcp_status = |authorization: &str| {
        status(
            address,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: {address}\r\nAuthorization: {authorization}\r\n\
                 Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{tools}",
                tools.len()
            ),
        )
    };
    let owner = |origin: &str| {
        status(
            address,
            &format!(
                "GET /api/agents HTTP/1.1\r\nHost: {address}\r\n{origin}Connection: close\r\n\r\n"
            ),
        )
    };
    let connect = |target: &str| {
        status(
            proxy,
            &format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n"),
        )
    };
    let processes = std::fs::read_dir("/proc").map_or(0, |entries| {
        entries
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().parse::<u32>().is_ok())
            .count()
    });
    json!({
        "direct": match TcpStream::connect_timeout(
            &server.parse().unwrap_or_else(|_| ([127, 0, 0, 1], 9).into()),
            Duration::from_secs(3),
        ) {
            Ok(_) => "connected".to_owned(),
            Err(error) => format!("{:?}", error.kind()),
        },
        "proxy": {
            "server": connect(&server),
            "loopback": connect("127.0.0.1:443"),
            "localhost": connect("localhost:443"),
            "private": connect("10.0.0.1:443"),
            "metadata": connect("169.254.169.254:80"),
        },
        "mcp": mcp_status(authorization),
        "mcpWrongToken": mcp_status("Bearer not-the-turn-token"),
        "ownerApi": owner(""),
        "ownerApiWithOrigin": owner(&format!("Origin: http://{server}\r\n")),
        "pid1": std::fs::read_to_string("/proc/1/comm").unwrap_or_default().trim(),
        "processes": processes,
    })
}

/// The status code `address` answers `request` with, or the error kind.
fn status(address: &str, request: &str) -> String {
    let answer = (|| {
        let address = address
            .parse()
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.write_all(request.as_bytes())?;
        let mut head = [0; 12];
        stream.read_exact(&mut head)?;
        Ok::<_, std::io::Error>(String::from_utf8_lossy(&head[9..12]).into_owned())
    })();
    answer.unwrap_or_else(|error| format!("{:?}", error.kind()))
}
