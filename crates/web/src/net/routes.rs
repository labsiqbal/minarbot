//! Requests that the server takes long to answer on purpose: it reaches
//! another program, machine or service before it answers. Each gets the
//! time the server allows that work, plus ten seconds or more for the link,
//! so the owner never sees "did not answer in time" while the work is still
//! running. `cargo test -p xtask` checks each limit against the server bound
//! it names; a server bound that grows fails that check until the limit here
//! grows with it.
//!
//! These limits do not stretch on a busy server and do not stretch others:
//! see `PATIENCE` in `net`.

use super::{Limit, READ};

const fn named(start_seconds: u32) -> Limit {
    Limit {
        start: start_seconds * 1000,
        idle: READ.idle,
        stretches: false,
    }
}

/// A provider's model list, refresh, connection test and sign-in. The
/// longest model list runs `--help` (10 s, `outputs` in
/// `harness/process.rs`), then ACP discovery (15 s, `standard_acp_discover`),
/// and a refresh adds the sign-in check (3 s, `STATUS_TIMEOUT`). A test makes
/// two requests of `HTTP_TIMEOUT` (10 s); sign-in waits `LINK_WAIT` (20 s).
pub(crate) const PROVIDER: Limit = named(40);

/// A pasted sign-in code: `CODE_WAIT` (30 s) to hand it to the engine and
/// again for the engine to finish, then the sign-in check (3 s).
pub(crate) const SIGN_IN_CODE: Limit = named(75);

/// Models of an engine on a paired machine: the server gives that machine
/// 50 s (`PEER_AGENT_MODELS` in `machines/requests.rs`).
pub(crate) const PEER_MODELS: Limit = named(60);

/// Adding, removing or creating an agent on a paired machine: up to three
/// requests to that machine, 10 s each (`machines/requests.rs`).
pub(crate) const PEER: Limit = named(40);

/// Whether Tailscale is available: one `tailscale` command, 20 s
/// (`computer/tailscale.rs`).
pub(crate) const TAILSCALE_STATUS: Limit = named(30);

/// Turning Tailscale HTTPS on or off: up to four `tailscale` commands, 20 s
/// each.
pub(crate) const TAILSCALE: Limit = named(90);

/// Update status of paired machines. The server asks one machine after
/// another, up to three requests of 10 s each, with no bound on the whole;
/// this covers four machines.
pub(crate) const MACHINE_UPDATES: Limit = named(130);

/// Downloading an offline dictation model: 20 s to connect and 900 s for the
/// file (`media/voice/local`).
pub(crate) const VOICE_DOWNLOAD: Limit = named(930);

/// The transcription service's models and a live voice session: one request
/// of 25 s (`media/voice/remote.rs`).
pub(crate) const VOICE_SERVICE: Limit = named(35);

/// Dictation, on top of sending the recording: offline dictation may take
/// `INFERENCE_LIMIT` (300 s); the transcription service gets 25 s.
pub(crate) const DICTATION_SECONDS: u32 = 310;

/// Transcribing an attached audio file: the server allows the transcription
/// service 120 s (`media/transcription.rs`).
pub(crate) const FILE_TRANSCRIPTION: Limit = named(130);

/// Testing an MCP server, and a tool call from an MCP app: up to seven MCP
/// calls one after another (open, list tools, resources, templates and
/// prompts, call), 20 s each (`mcp/client.rs`, `RPC_TIMEOUT`).
pub(crate) const MCP: Limit = named(150);

/// Connected apps: up to five requests to the connected-apps service, 15 s
/// each (`connectors/composio.rs`).
pub(crate) const CONNECTED_APPS: Limit = named(85);

/// Turning an agent's computer on or off, and acting on it: the desktop gets
/// 65 s to become ready, after up to four container commands of
/// `COMMAND_TIMEOUT` (4 s), and an action 12 s (`computer/desktop.rs`).
pub(crate) const COMPUTER: Limit = named(110);

/// Git status, diffs and restores: up to six `git` commands, 15 s each
/// (`files/git.rs`).
pub(crate) const GIT: Limit = named(100);

/// Sending a message: a write, after the server reads the text of up to
/// four attached PDF files, 5 s each (`files/preview.rs`).
pub(crate) const SEND: Limit = named(40);

/// Linking to a hub: up to four requests to the hub, 10 s each
/// (`computer/hub.rs`).
pub(crate) const HUB_LINK: Limit = named(50);

/// A backup and its size: the server copies the whole database before it
/// answers with the download link, and walks every agent folder to say how
/// big the backup will be. Neither has a bound of its own.
pub(crate) const BACKUP: Limit = named(120);

/// Checking CLI engine versions and upstream releases: six engines run in
/// parallel, each probing `--version` (`VERSION_TIMEOUT`, 3 s) and release
/// metadata (`HTTP_TIMEOUT`, 5 s) in `harness/cli_updates/mod.rs`.
pub(crate) const CLI_UPDATES_CHECK: Limit = named(20);

/// Updating one or all six CLI engines: initial and final status checks
/// plus, for up to six engines, pre/post `--version` probes and the
/// updater (`UPDATE_TIMEOUT`, 180 s in
/// `harness/cli_updates/installer.rs`).
pub(crate) const CLI_UPDATES_APPLY: Limit = named(1145);

/// Applying a Chief of Staff proposal card: prerequisite repair allows
/// `INSTALL_TIMEOUT` (300 s, `host_prerequisites/repair.rs`), and remote VPS
/// setup allows `SSH_INSTALL_TIMEOUT` (540 s, `mcp/guide_infra.rs`).
pub(crate) const GUIDE_CHANGE: Limit = named(550);

/// The limit for `method` on `path` with `query`, when the server takes long
/// to answer it on purpose. A request forwarded to a paired machine gets the
/// limit of the route it reaches there.
pub(crate) fn of(method: &str, path: &str, query: &str) -> Option<Limit> {
    let mut parts = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
    if let ["api", "machines", _, "forward", ..] = parts.as_slice() {
        parts.drain(1..4);
    }
    if let ["api", "projects", _, "mcp" | "connected-apps", ..] = parts.as_slice() {
        parts.drain(1..3);
    }
    let post = method.eq_ignore_ascii_case("POST");
    let transcription = query
        .trim_start_matches('?')
        .split('&')
        .any(|pair| pair == "transcription=1");
    Some(match (post, parts.as_slice()) {
        (_, ["api", "provider-instances", _, "models"])
        | (true, ["api", "provider-instances", _, "refresh" | "test" | "sign-in" | "signin"]) => {
            PROVIDER
        }
        (false, ["api", "provider-instances", "cli-updates"])
        | (true, ["api", "provider-instances", "cli-updates", "check"]) => CLI_UPDATES_CHECK,
        (true, ["api", "provider-instances", "cli-updates", "apply"]) => CLI_UPDATES_APPLY,
        (true, ["api", "provider-instances", _, "sign-in-code"]) => SIGN_IN_CODE,
        (true, ["api", "machines", "agent-models"]) => PEER_MODELS,
        (true, ["api", "machines"] | ["api", "machines", "remove" | "agents"]) => PEER,
        (false, ["api", "machines", "tailscale"]) => TAILSCALE_STATUS,
        (true, ["api", "machines", "tailscale"]) => TAILSCALE,
        (false, ["api", "updates", "machines"]) => MACHINE_UPDATES,
        (true, ["api", "voice", "download"]) => VOICE_DOWNLOAD,
        (true, ["api", "voice", "models" | "session"]) => VOICE_SERVICE,
        (true, ["api", _, _, "files", _]) if transcription => FILE_TRANSCRIPTION,
        (true, ["api", "mcp", "test"] | ["api", _, _, "mcp-apps", _, "call"]) => MCP,
        (_, ["api", "connected-apps", ..]) => CONNECTED_APPS,
        (true, ["api", "agents", _, "computer", rest @ ..])
            if !matches!(rest, ["vnc-ticket" | "input"]) =>
        {
            COMPUTER
        }
        (_, ["api", _, _, "panel", "git", ..] | ["api", "projects" | "agents", _, "git", ..]) => {
            GIT
        }
        (
            true,
            ["api", "agents" | "threads" | "channels", _, "turns" | "goal"]
            | ["api", "agents" | "threads" | "channels", _, "turns", _, "edit"],
        ) => SEND,
        (true, ["api", "hub-link", ..]) => HUB_LINK,
        (_, ["api", "backup"]) => BACKUP,
        (true, ["api", "guide", "changes", _]) => GUIDE_CHANGE,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_routes_get_their_limits_and_others_keep_theirs() -> Result<(), String> {
        let cases = [
            (
                "GET",
                "/api/provider-instances/p1/models",
                "",
                Some(PROVIDER),
            ),
            (
                "POST",
                "/api/provider-instances/p1/sign-in-code",
                "",
                Some(SIGN_IN_CODE),
            ),
            ("POST", "/api/provider-instances/p1/delete", "", None),
            ("GET", "/api/provider-instances", "", None),
            ("POST", "/api/machines", "", Some(PEER)),
            ("GET", "/api/machines", "", None),
            ("GET", "/api/machines/tailscale", "", Some(TAILSCALE_STATUS)),
            ("POST", "/api/machines/tailscale", "", Some(TAILSCALE)),
            ("POST", "/api/voice/download", "", Some(VOICE_DOWNLOAD)),
            (
                "POST",
                "/api/threads/t1/files/f1",
                "?transcription=1",
                Some(FILE_TRANSCRIPTION),
            ),
            ("POST", "/api/threads/t1/files", "", None),
            ("POST", "/api/projects/p1/mcp/test", "", Some(MCP)),
            ("POST", "/api/agents/a1/mcp-apps/x/call", "", Some(MCP)),
            (
                "GET",
                "/api/projects/p1/connected-apps",
                "?search=a",
                Some(CONNECTED_APPS),
            ),
            ("POST", "/api/agents/a1/computer/start", "", Some(COMPUTER)),
            ("POST", "/api/agents/a1/computer", "", Some(COMPUTER)),
            ("POST", "/api/agents/a1/computer/vnc-ticket", "", None),
            ("GET", "/api/agents/a1/computer", "", None),
            ("GET", "/api/agents/a1/panel/git/diff", "?path=a", Some(GIT)),
            ("GET", "/api/projects/p1/git", "?folder=a", Some(GIT)),
            ("POST", "/api/channels/c1/turns", "", Some(SEND)),
            ("POST", "/api/agents/a1/turns/t1/edit", "", Some(SEND)),
            ("POST", "/api/agents/a1/turns/t1/cancel", "", None),
            ("GET", "/api/agents/a1/turns", "", None),
            (
                "POST",
                "/api/machines/m1/forward/agents/a1/turns",
                "",
                Some(SEND),
            ),
            (
                "GET",
                "/api/machines/m1/forward/projects/p1/git",
                "",
                Some(GIT),
            ),
            ("POST", "/api/backup", "", Some(BACKUP)),
            ("GET", "/api/backup", "", Some(BACKUP)),
            ("POST", "/api/backup/dismiss", "", None),
            ("POST", "/api/guide/changes/c1", "", Some(GUIDE_CHANGE)),
            ("GET", "/api/guide/changes/c1", "", None),
            (
                "POST",
                "/api/machines/m1/forward/guide/changes/c1",
                "",
                Some(GUIDE_CHANGE),
            ),
            (
                "GET",
                "/api/provider-instances/cli-updates",
                "",
                Some(CLI_UPDATES_CHECK),
            ),
            (
                "POST",
                "/api/provider-instances/cli-updates/check",
                "",
                Some(CLI_UPDATES_CHECK),
            ),
            (
                "POST",
                "/api/provider-instances/cli-updates/apply",
                "",
                Some(CLI_UPDATES_APPLY),
            ),
            (
                "POST",
                "/api/machines/m1/forward/provider-instances/cli-updates/apply",
                "",
                Some(CLI_UPDATES_APPLY),
            ),
        ];
        for (method, path, query, expected) in cases {
            if of(method, path, query) != expected {
                return Err(format!("{method} {path}{query}"));
            }
        }
        Ok(())
    }
}
