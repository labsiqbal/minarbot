//! `run_shell` on this machine, for an agent whose "Shell uses this machine"
//! switch is on.

use super::*;
use crate::harness::store::approval::host_shell;

pub(super) const DEFAULT_TIMEOUT_MS: u64 = 120_000;
/// Below the idle limit of a turn, so a silent command ends before its turn.
pub(super) const MAX_TIMEOUT_MS: i64 = 540_000;

const DESCRIPTION: &str = "Run a shell command on this machine as the owner, starting in your bound workspace: the owner's tools, home folder, sign-ins (git, gh, SSH) and network work. Nothing confines it, so change only what the task needs. Approval follows your permission mode. Set check:true for custom tests or saved-data validation; output becomes verification evidence. Reuse that receipt. Relative cwd only. Timeout 100-540000 ms, default 120000. Combined output capped at 256 KiB; descendants are killed on exit, timeout or cancellation. A command with secretRef runs in the sandbox instead, without home, sign-ins or network, for up to 60000 ms. Never retry uncertain effects automatically.";

/// What a command of the owner's needs to find their tools and sign-ins.
/// Everything else in the server's environment stays out.
const INHERITED: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "SSH_AUTH_SOCK",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// The environment of the owner's own commands.
pub(crate) fn environment(state: &AppState) -> Vec<(&'static str, String)> {
    let path = crate::harness::path(state);
    let path = if path.is_empty() {
        "/usr/local/bin:/usr/bin:/bin".to_owned()
    } else {
        path
    };
    INHERITED
        .iter()
        .filter_map(|key| Some((*key, std::env::var(key).ok()?)))
        .chain([("PATH", path)])
        .collect()
}

pub(super) fn command(state: &AppState, cwd: &std::path::Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("/bin/sh");
    command
        .arg("-s")
        .current_dir(cwd)
        .env_clear()
        .envs(environment(state))
        .env("TERM", "dumb")
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    command
}

/// Describes `run_shell` as it works for this turn's agent.
pub(super) fn adjust_specs(
    db: &Connection,
    turn: &Value,
    writable: bool,
    specs: &mut [Value],
) -> Result<()> {
    let Some(spec) = specs
        .iter_mut()
        .find(|spec| spec["function"]["name"] == "run_shell")
    else {
        return Ok(());
    };
    if writable && host_shell(db, turn)? {
        spec["function"]["description"] = json!(DESCRIPTION);
        spec["function"]["parameters"]["properties"]["timeoutMs"]["maximum"] =
            json!(MAX_TIMEOUT_MS);
    }
    Ok(())
}
