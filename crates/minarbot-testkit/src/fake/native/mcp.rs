//! The call fake Claude makes to Minarbot's stdio MCP server, as Claude Code
//! does when the model runs a Minarbot tool.

use super::{check, Result, WORKSPACE_SHELL};
use serde_json::{json, Value};
use std::time::Duration;

/// Call `run_shell` through the stdio MCP server named in `--mcp-config`.
pub(super) fn run_workspace_shell(raw_config: &str) -> Result<()> {
    use std::io::Write;
    let config: Value = serde_json::from_str(raw_config)?;
    let server = &config["mcpServers"]["minarbot"];
    let command = server["command"]
        .as_str()
        .ok_or("MCP stdio command missing")?;
    let args: Vec<String> = server["args"]
        .as_array()
        .map(|args| {
            args.iter()
                .filter_map(|arg| arg.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut child = std::process::Command::new(command)
        .args(&args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "run_shell", "arguments": {"command": WORKSPACE_SHELL, "check": true}}});
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(format!("{request}\n").as_bytes())?;
    }
    // A command that needs approval holds the call while the test answers
    // it, so wait up to 30 s.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            return Err("run_shell MCP call timed out".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut output = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        use std::io::Read;
        stdout.read_to_string(&mut output)?;
    }
    check(
        status.success(),
        format!("MCP stdio exited with {status}: {output}"),
    )?;
    let receipt: Value = serde_json::from_str(output.trim())?;
    let receipt = &receipt["result"];
    check(
        receipt.get("isError").is_none(),
        format!("run_shell failed: {receipt}"),
    )?;
    check(
        crate::protocol::tool_object(receipt)["exitCode"] == 0,
        format!("run_shell exit code: {receipt}"),
    )?;
    Ok(())
}
