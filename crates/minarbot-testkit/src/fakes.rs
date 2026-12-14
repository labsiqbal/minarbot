//! Locating, installing and reading the logs of the fake harness peers.
//!
//! The peers are binaries of this crate (`src/bin/fake-*.rs`, logic in
//! [`crate::fake`]). Build them with the server before running e2e tests:
//! `cargo build -p minarbot-server -p minarbot-testkit`.

use crate::Result;
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// The fake peer binaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fake {
    /// Codex `app-server` JSON-RPC peer with scripted, prompt-keyed turns.
    Codex,
    /// Codex discovery probe that records its initial process environment.
    CodexProbe,
    /// Claude Code `--input-format stream-json` peer with scripted turns.
    Claude,
    /// Antigravity / OpenCode / Qwen ACP JSON-RPC peer with scripted turns.
    Antigravity,
    /// Pi `--mode rpc` JSON-lines peer with scripted turns.
    Pi,
    /// Codex `app-server` peer that asks an OpenAI-compatible model.
    Gateway,
    /// Owner SSH client, host-key handling and local/reverse forwarding.
    Ssh,
    /// Tailscale status and HTTPS Serve configuration.
    Tailscale,
}

impl Fake {
    pub fn binary_name(self) -> &'static str {
        match self {
            Self::Codex => "fake-codex",
            Self::CodexProbe => "fake-codex-probe",
            Self::Claude => "fake-claude",
            Self::Antigravity => "fake-antigravity",
            Self::Pi => "fake-pi",
            Self::Gateway => "fake-gateway",
            Self::Ssh => "fake-ssh",
            Self::Tailscale => "fake-tailscale",
        }
    }

    /// Native peer for a harness runtime name.
    pub fn native(runtime: &str) -> Result<Self> {
        match runtime {
            "codex" => Ok(Self::Codex),
            "claude" => Ok(Self::Claude),
            "antigravity" | "opencode" | "qwen" => Ok(Self::Antigravity),
            "pi" => Ok(Self::Pi),
            other => Err(format!("no native fake peer for runtime {other}").into()),
        }
    }
}

/// `target/<profile>` of the running test executable (`target/debug/deps/x`).
pub fn target_dir() -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let mut directory = executable
        .parent()
        .ok_or("test executable has no parent directory")?;
    if directory.file_name().is_some_and(|name| name == "deps") {
        directory = directory.parent().ok_or("deps directory has no parent")?;
    }
    Ok(directory.to_owned())
}

/// Path of a built fake peer (`MINARBOT_FAKE_BIN_DIR` overrides discovery).
pub fn path(fake: Fake) -> Result<PathBuf> {
    let directory = match std::env::var_os("MINARBOT_FAKE_BIN_DIR") {
        Some(directory) => PathBuf::from(directory),
        None => target_dir()?,
    };
    let binary = directory.join(fake.binary_name());
    if binary.is_file() {
        Ok(binary)
    } else {
        Err(format!(
            "{} is missing: run `cargo build -p minarbot-testkit` (it builds the fake peers)",
            binary.display()
        )
        .into())
    }
}

/// Link a fake into `directory` under `name`, so a test can delete that
/// executable without touching the build output. To replace it, remove it
/// first: writing through the link would change the build output.
///
/// A debug fake is over 100 MB. Copying one for every test floods the disk
/// with writeback, and each concurrent server's synchronous SQLite commit
/// then waits seconds for its `fsync`, so a hard link is used where the file
/// system allows one, and a copy otherwise.
pub fn install(fake: Fake, directory: impl AsRef<Path>, name: &str) -> Result<PathBuf> {
    let source = path(fake)?;
    let target = directory.as_ref().join(name);
    if fs::hard_link(&source, &target).is_err() {
        fs::copy(&source, &target)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700))?;
    }
    Ok(target)
}

/// A Codex home at `home` whose `config.toml` names an OpenAI-compatible
/// provider at `base_url` as `model_provider`, its key read from
/// `MINARBOT_PROVIDER_KEY`: how an owner points Codex at such a provider, and
/// where `fake-gateway` reads its model address.
pub fn codex_provider_home(
    home: impl AsRef<Path>,
    base_url: &str,
    model: Option<&str>,
) -> Result<PathBuf> {
    let home = home.as_ref();
    std::fs::create_dir_all(home)?;
    let model = model.map_or(String::new(), |model| {
        format!("model = {}\n", serde_json::json!(model))
    });
    std::fs::write(
        home.join("config.toml"),
        format!(
            "{model}model_provider = \"scripted\"\n\n[model_providers.scripted]\nname = \"Scripted model\"\nbase_url = {}\nenv_key = \"MINARBOT_PROVIDER_KEY\"\nwire_api = \"chat\"\nrequires_openai_auth = false\n",
            serde_json::json!(base_url.trim_end_matches('/'))
        ),
    )?;
    Ok(home.to_owned())
}

/// JSON-lines log a fake writes in its working directory.
pub fn read_log(path: impl AsRef<Path>) -> Result<Vec<Value>> {
    let path = path.as_ref();
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    };
    // A peer may be appending right now: ignore an unterminated last line.
    let complete = match text.rfind('\n') {
        Some(end) => &text[..=end],
        None => "",
    };
    complete
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

/// `fake-log.jsonl` of the native Codex/Claude peers.
pub fn native_log(workspace: impl AsRef<Path>) -> Result<Vec<Value>> {
    read_log(workspace.as_ref().join(crate::fake::native::LOG))
}

/// Process IDs of the descendants the native peers in `workspace` logged.
pub fn descendants(workspace: impl AsRef<Path>) -> Result<Vec<u64>> {
    Ok(native_log(workspace)?
        .iter()
        .filter(|row| row["type"] == "descendant")
        .filter_map(|row| row["pid"].as_u64())
        .collect())
}

/// `fake-gateway-log.jsonl` of the gateway peer.
pub fn gateway_log(workspace: impl AsRef<Path>) -> Result<Vec<Value>> {
    read_log(workspace.as_ref().join(crate::fake::gateway::LOG))
}

/// Entries of a native log whose `type` is `turn`.
pub fn turns(log: &[Value]) -> Vec<Value> {
    log.iter()
        .filter(|row| row["type"] == "turn")
        .cloned()
        .collect()
}
