//! macOS Seatbelt (`/usr/bin/sandbox-exec`) launcher, policy builder, and
//! host-side Keychain credential staging for Sandboxed agents.
//!
//! Policy generation and Keychain naming helpers compile on every platform so
//! they are verified by unit tests on Linux as well as macOS.

use super::{write_private, Missing};
use crate::data::error;
use crate::harness::Result;
use crate::sandbox::{
    canonical_path,
    macos_tools::{self, MacosToolSurface},
    seatbelt, NetworkPolicy, PathRule, SandboxPolicy, SANDBOX_EXEC,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const SECURITY_BIN: &str = "/usr/bin/security";
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CREDENTIAL_BYTES: usize = 1024 * 1024;
const MAX_KEYCHAIN_STDERR_BYTES: usize = 4096;

pub(super) const NO_SANDBOX_EXEC: Missing = Missing {
    reason: "Needs sandbox-exec",
    message: "Sandboxed mode needs /usr/bin/sandbox-exec, which was not found on this Mac, so this agent did not start. Switch it to Personal to run it here.",
};

pub(super) const SEATBELT_BLOCKED: Missing = Missing {
    reason: "Host blocks sandbox-exec",
    message: "Sandboxed mode could not start a macOS Seatbelt sandbox on this host, so this agent did not start. Switch it to Personal to run it here.",
};

const SEATBELT_PROBE_PROFILE: &str = "(version 1)\n(deny default)\n(allow process-exec)\n(allow file-read* (literal \"/\") (subpath \"/usr/lib\") (subpath \"/System\") (literal \"/usr/bin/true\"))";

pub(super) fn missing_on(installed: bool, runs: impl FnOnce() -> bool) -> Option<Missing> {
    if !installed {
        Some(NO_SANDBOX_EXEC)
    } else if !runs() {
        Some(SEATBELT_BLOCKED)
    } else {
        None
    }
}

/// Probes `/usr/bin/sandbox-exec` with a minimal deny-default profile.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn missing() -> Option<Missing> {
    missing_on(Path::new(SANDBOX_EXEC).is_file(), || {
        Command::new(SANDBOX_EXEC)
            .args(["-p", SEATBELT_PROBE_PROFILE, "/usr/bin/true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// Reserves one free loopback TCP port on `127.0.0.1` for an engine (OpenCode)
/// that requires a single explicit `--port` bind inside Seatbelt.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn reserve_loopback_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
        .map_err(|_| error(503, "Could not reserve a local port for OpenCode."))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|_| error(503, "Could not read reserved local port for OpenCode."))
}

/// Inputs to [`build_agent_policy`]. Exposed as a pure struct so Linux unit
/// tests can verify every engine and workspace mode against synthetic paths.
pub(crate) struct AgentPolicyInput<'a> {
    pub(crate) runtime: &'a str,
    pub(crate) executable: &'a Path,
    pub(crate) server_binary: &'a Path,
    pub(crate) workspace: &'a Path,
    pub(crate) writable: bool,
    pub(crate) sandbox_home: &'a Path,
    pub(crate) host_home: Option<&'a Path>,
    pub(crate) hydrated_path: &'a str,
    pub(crate) tool_surface: &'a MacosToolSurface,
    pub(crate) proxy_port: u16,
    pub(crate) minarbot_port: u16,
    pub(crate) opencode_port: Option<u16>,
}

/// Builds the macOS Seatbelt [`SandboxPolicy`] and filtered `PATH` for a
/// Sandboxed agent turn.
///
/// ## Guarantees weaker than Linux `bwrap`
///
/// Compared with Linux's mount, PID, IPC, and network namespaces, macOS
/// Seatbelt has these inherent differences that Minarbot documents alongside
/// the mode:
///
/// 1. **Metadata visibility (`file-read-metadata`):** Sandboxed processes can
///    `stat()` paths outside the sandbox (seeing whether a file or directory
///    exists, its size, mode, and timestamps), though `open()` and `readdir()`
///    are denied by the kernel.
/// 2. **No network namespace / local servers:** Outbound TCP is allowlisted
///    only to the turn's filtering proxy and turn-scoped Minarbot endpoint
///    (plus OpenCode's single `--port` when running OpenCode); UDP and DNS
///    are denied. Agents cannot bind arbitrary localhost ports, so local dev
///    servers inside the sandbox fail with `EPERM`. For OpenCode's one
///    `(local tcp "localhost:PORT")` bind rule, Seatbelt still permits
///    `bind("0.0.0.0", PORT)` on that single port. A connect to the turn's own
///    loopback endpoints can also, rarely, be refused once by Seatbelt and
///    succeed on retry.
/// 3. **No PID namespace:** Processes share host PID numbering, so
///    `RLIMIT_NPROC` is omitted (it applies UID-wide) and cleanup relies on
///    process-group signaling (`run_shell`) and parent-tree polling
///    (`process_guard`) instead of PID-1 reaping. A child that starts its own
///    session (`setsid`) in `run_shell` — or detaches and loses its parent
///    between scans during an agent turn — can survive after the call or turn
///    ends, though it stays confined by the same Seatbelt profile. Explicit
///    `(deny process-info*)` and `(deny sysctl-read (sysctl-name-prefix "kern.proc"))`
///    still block listing, inspecting, reading argv/env of, or signaling
///    processes outside the sandbox.
/// 4. **No mount namespace / private tmpfs:** Temporary files and `run_shell`
///    `secretRef` values live in a `0o700` directory on APFS (overwritten and
///    deleted by Minarbot on completion, timeout, or cancel) rather than a
///    RAM-only tmpfs; an unsandboxed process running as the same macOS UID
///    could read them while the command runs.
/// 5. **No `RLIMIT_AS`:** macOS rejects `RLIMIT_AS` (`address_space_bytes`)
///    with `EINVAL`.
/// 6. **`sandbox-exec` deprecation:** Apple marks `/usr/bin/sandbox-exec`
///    deprecated; [`missing`] probes it and refuses to launch unconfined if
///    macOS ever removes or restricts it.
/// 7. **Codex Keychain extraction:** When Codex stores its login in the macOS
///    Keychain rather than `~/.codex/auth.json`, reading it on the host via
///    `/usr/bin/security` may show a one-time macOS Keychain prompt (or fail
///    when the Keychain is locked) unless `cli_auth_credentials_store = "file"`
///    is configured.
/// 8. **Hardcoded `/tmp` writes:** Without a private `/tmp` mount, tools that
///    ignore `TMPDIR` and write directly to `/tmp/...` fail with `EPERM`.
/// 9. **No CodeGraph in macOS Sandboxed turns:** CodeGraph runs in its own
///    Seatbelt sandbox and macOS rejects nested `sandbox-exec`, so CodeGraph
///    is omitted from Sandboxed turns on macOS.
pub(crate) fn build_agent_policy(input: &AgentPolicyInput<'_>) -> (SandboxPolicy, String) {
    let mut outbound = vec![input.proxy_port, input.minarbot_port];
    let mut bind_inbound = Vec::new();
    if input.runtime == "opencode" {
        if let Some(port) = input.opencode_port {
            outbound.push(port);
            bind_inbound.push(port);
        }
    }

    let mut policy = SandboxPolicy::new(NetworkPolicy::LocalTcpPorts {
        outbound,
        bind_inbound,
    });
    policy.read_paths.extend(seatbelt::system_read_paths());
    policy
        .read_paths
        .extend(input.tool_surface.read_rules.iter().cloned());

    // TLS trust bundle, host resolution table, and `/dev/fd` for shell/runtime
    // descriptor plumbing. Never grant `/private/etc` or `/etc` broadly.
    policy = policy
        .read_subpath("/private/etc/ssl")
        .read_literal("/private/etc/hosts")
        .read_literal("/etc/hosts")
        .read_subpath("/dev/fd")
        .write_subpath("/dev/fd");

    let mut read_roots = input.tool_surface.read_roots.clone();

    let canonical_home = canonical_path(input.sandbox_home);
    policy = policy
        .read_subpath(&canonical_home)
        .write_subpath(&canonical_home);
    if input.sandbox_home != canonical_home {
        policy = policy
            .read_subpath(input.sandbox_home)
            .write_subpath(input.sandbox_home);
    }
    read_roots.push(canonical_home.clone());

    let canonical_workspace = canonical_path(input.workspace);
    policy = policy.read_subpath(&canonical_workspace);
    if input.workspace != canonical_workspace {
        policy = policy.read_subpath(input.workspace);
    }
    if input.writable {
        policy = policy.write_subpath(&canonical_workspace);
        if input.workspace != canonical_workspace {
            policy = policy.write_subpath(input.workspace);
        }
    }

    let clean_host_home = input
        .host_home
        .filter(|h| h.is_absolute() && *h != Path::new("/"))
        .map(canonical_path);
    let sandbox_parent = canonical_home.parent().map(Path::to_path_buf);

    let mut extra_bins = Vec::new();
    add_executable_and_runtime_reads(
        input.executable,
        input.hydrated_path,
        clean_host_home.as_deref(),
        sandbox_parent.as_deref(),
        &mut policy,
        &mut read_roots,
        &mut extra_bins,
    );

    // Allow executing `minarbot-server` itself for `--mcp-stdio` and other
    // server-provided stdio helpers without exposing its enclosing directory.
    let canonical_server = canonical_path(input.server_binary);
    policy = policy.read_literal(&canonical_server);
    if input.server_binary != canonical_server {
        policy = policy.read_literal(input.server_binary);
    }

    if input.runtime == "codex" {
        policy.macos_extras.codex_cfprefs = true;
    }

    let filtered_path = macos_tools::sandbox_path(input.hydrated_path, &read_roots, &extra_bins);
    (policy, filtered_path)
}

fn is_forbidden_subpath(
    candidate: &Path,
    host_home: Option<&Path>,
    sandbox_parent: Option<&Path>,
) -> bool {
    let canonical = canonical_path(candidate);
    if !canonical.is_absolute() || canonical == Path::new("/") {
        return true;
    }
    const FORBIDDEN_EXACT: &[&str] = &[
        "/Users",
        "/private",
        "/private/etc",
        "/etc",
        "/private/var",
        "/var",
        "/private/tmp",
        "/tmp",
        "/Library",
        "/Library/Keychains",
        "/Library/Preferences",
        "/Applications",
        "/opt",
        "/opt/homebrew",
        "/opt/homebrew/etc",
        "/opt/homebrew/var",
        "/usr",
        "/usr/local",
        "/usr/local/etc",
        "/usr/local/var",
        "/opt/local",
        "/opt/local/etc",
        "/opt/local/var",
    ];
    if FORBIDDEN_EXACT.iter().any(|p| canonical == Path::new(p)) {
        return true;
    }
    if canonical.starts_with("/Library/Keychains") || canonical.starts_with("/Library/Preferences")
    {
        return true;
    }
    if let Some(home) = host_home {
        // Never grant the person's home, any ancestor of it, `~/.cargo` root,
        // `~/.ssh`, `~/Library`, or `~/.local` (whose `share` holds Minarbot's
        // data directory).
        if canonical == home || home.starts_with(&canonical) {
            return true;
        }
        for sensitive in [
            ".cargo",
            ".ssh",
            "Library",
            ".local",
            ".local/share",
            ".local/share/minarbot",
        ] {
            let blocked = home.join(sensitive);
            if canonical == blocked
                || (sensitive != ".local"
                    && sensitive != ".local/share"
                    && sensitive != ".cargo"
                    && canonical.starts_with(&blocked))
            {
                return true;
            }
        }
    }
    if let Some(parent) = sandbox_parent {
        if canonical == parent || parent.starts_with(&canonical) {
            return true;
        }
    }
    false
}

fn push_safe_subpath(
    dir: &Path,
    host_home: Option<&Path>,
    sandbox_parent: Option<&Path>,
    policy: &mut SandboxPolicy,
    read_roots: &mut Vec<PathBuf>,
) -> bool {
    let canonical = canonical_path(dir);
    if is_forbidden_subpath(&canonical, host_home, sandbox_parent) {
        return false;
    }
    if !read_roots.contains(&canonical) {
        policy.read_paths.push(PathRule::Subpath(canonical.clone()));
        read_roots.push(canonical.clone());
    }
    if dir.is_absolute()
        && dir != canonical
        && !is_forbidden_subpath(dir, host_home, sandbox_parent)
    {
        let raw = dir.to_path_buf();
        if !read_roots.contains(&raw) {
            policy.read_paths.push(PathRule::Subpath(raw.clone()));
            read_roots.push(raw);
        }
    }
    true
}

fn add_single_executable_reads(
    exe: &Path,
    host_home: Option<&Path>,
    sandbox_parent: Option<&Path>,
    policy: &mut SandboxPolicy,
    read_roots: &mut Vec<PathBuf>,
    extra_bins: &mut Vec<PathBuf>,
) {
    let real = canonical_path(exe);
    policy.read_paths.push(PathRule::Literal(real.clone()));
    if exe.is_absolute() && exe != real {
        policy.read_paths.push(PathRule::Literal(exe.to_path_buf()));
    }

    // If the canonical target lives inside a `node_modules` tree (e.g. an npm
    // prefix for Codex, Pi, or Qwen Code), grant that `node_modules` subtree
    // read-only so JS modules and platform optional binaries resolve.
    for ancestor in real.ancestors() {
        if ancestor.file_name().and_then(|n| n.to_str()) == Some("node_modules") {
            push_safe_subpath(ancestor, host_home, sandbox_parent, policy, read_roots);
            if let Some(prefix) = ancestor
                .parent()
                .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("lib"))
                .and_then(Path::parent)
            {
                let bin = prefix.join("bin");
                if bin.is_dir()
                    && push_safe_subpath(&bin, host_home, sandbox_parent, policy, read_roots)
                {
                    extra_bins.push(bin);
                }
            }
            break;
        }
    }

    // If the executable (or symlink) lives in a `bin` directory of a dedicated
    // runtime prefix (e.g. a user-local Node or engine prefix), grant its
    // `bin` and sibling `lib`/`libexec` subdirectories when safe.
    for path in [exe, real.as_path()] {
        if let Some(bin_dir) = path
            .parent()
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("bin"))
        {
            if push_safe_subpath(bin_dir, host_home, sandbox_parent, policy, read_roots) {
                extra_bins.push(bin_dir.to_path_buf());
            }
            if let Some(prefix) = bin_dir.parent() {
                if !is_forbidden_subpath(prefix, host_home, sandbox_parent) {
                    for sub in ["lib", "libexec"] {
                        let candidate = prefix.join(sub);
                        if candidate.is_dir() {
                            push_safe_subpath(
                                &candidate,
                                host_home,
                                sandbox_parent,
                                policy,
                                read_roots,
                            );
                        }
                    }
                }
            }
        }
    }
}

fn shebang_interpreter(exe: &Path, hydrated_path: &str) -> Option<PathBuf> {
    let mut file = fs::File::open(exe).ok()?;
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf).ok()?;
    let head = std::str::from_utf8(&buf[..n]).ok()?;
    let first_line = head.lines().next()?.strip_prefix("#!")?.trim();
    let mut parts = first_line.split_whitespace();
    let first = parts.next()?;
    if first == "/usr/bin/env" || first == "/bin/env" {
        let mut next = parts.next()?;
        if next == "-S" {
            next = parts.next()?;
        }
        let target = Path::new(next);
        if target.is_absolute() {
            return target.is_file().then(|| target.to_path_buf());
        }
        for dir in hydrated_path.split(':').filter(|s| !s.is_empty()) {
            let candidate = Path::new(dir).join(next);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    } else {
        let target = Path::new(first);
        (target.is_absolute() && target.is_file()).then(|| target.to_path_buf())
    }
}

fn add_executable_and_runtime_reads(
    executable: &Path,
    hydrated_path: &str,
    host_home: Option<&Path>,
    sandbox_parent: Option<&Path>,
    policy: &mut SandboxPolicy,
    read_roots: &mut Vec<PathBuf>,
    extra_bins: &mut Vec<PathBuf>,
) {
    add_single_executable_reads(
        executable,
        host_home,
        sandbox_parent,
        policy,
        read_roots,
        extra_bins,
    );
    let real = canonical_path(executable);
    if let Some(interpreter) = shebang_interpreter(&real, hydrated_path) {
        add_single_executable_reads(
            &interpreter,
            host_home,
            sandbox_parent,
            policy,
            read_roots,
            extra_bins,
        );
    }
}

/// Builds the `/usr/bin/sandbox-exec` command and sanitized launch environment
/// for a Sandboxed agent turn on macOS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub(super) fn wrap_command(
    runtime: &str,
    executable: &Path,
    inner_args: &[String],
    workspace: &Path,
    writable: bool,
    sandbox_home: &Path,
    env: &HashMap<String, String>,
    network: &super::network::Network,
    opencode_port: Option<u16>,
) -> Option<(PathBuf, Vec<String>, HashMap<String, String>)> {
    let host_home = std::env::home_dir();
    let server_binary = std::env::current_exe().ok()?;
    let hydrated_path = env
        .get("PATH")
        .cloned()
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
    let tool_surface = macos_tools::host_dev_tool_surface(host_home.as_deref(), env);
    let input = AgentPolicyInput {
        runtime,
        executable,
        server_binary: &server_binary,
        workspace,
        writable,
        sandbox_home,
        host_home: host_home.as_deref(),
        hydrated_path: &hydrated_path,
        tool_surface: &tool_surface,
        proxy_port: network.proxy_port(),
        minarbot_port: network.minarbot_port(),
        opencode_port,
    };
    let (policy, filtered_path) = build_agent_policy(&input);
    let sbpl = seatbelt::profile(&policy).ok()?;

    let mut launch_env = env.clone();
    launch_env.insert("PATH".into(), filtered_path);
    let tmp_dir = sandbox_home.join("tmp");
    let _ = fs::create_dir_all(&tmp_dir);
    launch_env
        .entry("TMPDIR".into())
        .or_insert_with(|| tmp_dir.to_string_lossy().into_owned());
    launch_env
        .entry("CARGO_HOME".into())
        .or_insert_with(|| sandbox_home.join(".cargo").to_string_lossy().into_owned());
    if let Some(rustup_home) = &tool_surface.rustup_home {
        launch_env
            .entry("RUSTUP_HOME".into())
            .or_insert_with(|| rustup_home.to_string_lossy().into_owned());
    }
    if runtime == "claude" {
        launch_env
            .entry("CLAUDE_CODE_TMPDIR".into())
            .or_insert_with(|| tmp_dir.to_string_lossy().into_owned());
    }

    let mut args = vec!["-p".to_owned(), sbpl, executable.to_str()?.to_owned()];
    args.extend(inner_args.iter().cloned());
    Some((PathBuf::from(SANDBOX_EXEC), args, launch_env))
}

fn sha256_hex(input: &str) -> String {
    format!("{:x}", Sha256::digest(input.as_bytes()))
}

/// macOS Keychain service name Claude Code uses for its OAuth credentials.
///
/// When `CLAUDE_CONFIG_DIR` is explicitly set, Claude Code appends the first
/// 8 hex characters of its SHA-256 digest.
pub(crate) fn claude_keychain_service(explicit_config_dir: Option<&Path>) -> String {
    match explicit_config_dir
        .and_then(|p| p.to_str())
        .filter(|s| !s.is_empty())
    {
        Some(dir) => format!("Claude Code-credentials-{}", &sha256_hex(dir)[..8]),
        None => "Claude Code-credentials".to_owned(),
    }
}

/// macOS Keychain account name Codex uses under service `"Codex Auth"`.
pub(crate) fn codex_keychain_account(codex_home: &Path) -> String {
    let canonical = canonical_path(codex_home);
    let raw = canonical.to_string_lossy();
    format!("cli|{}", &sha256_hex(&raw)[..16])
}

/// User-facing failure message when host-side Keychain extraction fails for
/// `runtime` (`"claude"` or `"codex"`).
pub(crate) fn keychain_failure_message(runtime: &str, detail: &str) -> String {
    let lower = detail.to_ascii_lowercase();
    let cause = if lower.contains("timed out") {
        "macOS Keychain did not answer in time (it may be waiting for a prompt or locked)"
    } else if lower.contains("interaction is not allowed") || lower.contains("locked") {
        "the macOS login Keychain is locked or does not allow background access"
    } else if lower.contains("denied") || lower.contains("canceled") || lower.contains("cancelled")
    {
        "access to the macOS Keychain item was denied"
    } else if lower.contains("oversized") {
        "the macOS Keychain item exceeded the maximum credential size"
    } else if lower.contains("empty") {
        "the macOS Keychain item was empty"
    } else if lower.contains("could not be found") || lower.contains("not found") {
        "no macOS Keychain login item was found"
    } else {
        "the macOS Keychain could not be read"
    };
    match runtime {
        "codex" => format!(
            "Could not load Codex credentials for this Sandboxed agent because {cause}. Unlock the macOS Keychain and sign in with `codex login`, or set `cli_auth_credentials_store = \"file\"` in ~/.codex/config.toml."
        ),
        _ => format!(
            "Could not load Claude Code credentials for this Sandboxed agent because {cause}. Unlock the macOS Keychain and sign in again with `claude login`, or configure an API key on the provider instance."
        ),
    }
}

fn has_env_auth(runtime: &str, env: &HashMap<String, String>) -> bool {
    match runtime {
        "claude" => {
            env.get("CLAUDE_CODE_OAUTH_TOKEN")
                .is_some_and(|v| !v.is_empty())
                || env
                    .get("ANTHROPIC_AUTH_TOKEN")
                    .is_some_and(|v| !v.is_empty())
                || env
                    .get("ANTHROPIC_API_KEY")
                    .is_some_and(|v| !v.is_empty() && v != "minarbot-no-key")
        }
        "codex" => env.get("OPENAI_API_KEY").is_some_and(|v| !v.is_empty()),
        _ => true,
    }
}

/// Raw outcome of a host-side Keychain generic-password lookup via
/// `/usr/bin/security`.
#[derive(Debug)]
pub(crate) enum KeychainRead {
    Exited {
        code: Option<i32>,
        stdout: Vec<u8>,
        stderr: String,
    },
    TimedOut,
    Failed(&'static str),
}

fn is_keychain_item_not_found(code: Option<i32>, stderr: &str) -> bool {
    if code == Some(44) {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("could not be found") || lower.contains("errsecitemnotfound")
}

/// Runs `/usr/bin/security find-generic-password ... -w` with an explicit
/// timeout. The secret travels only over stdout (never argv, never logged).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn run_keychain_lookup(service: &str, account: Option<&str>, timeout: Duration) -> KeychainRead {
    let mut cmd = Command::new(SECURITY_BIN);
    cmd.args(["find-generic-password", "-s", service]);
    if let Some(account) = account {
        cmd.args(["-a", account]);
    }
    cmd.arg("-w")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let Ok(mut child) = cmd.spawn() else {
        return KeychainRead::Failed("spawn failed");
    };
    let Some(mut stdout) = child.stdout.take() else {
        return KeychainRead::Failed("no stdout");
    };
    let Some(mut stderr) = child.stderr.take() else {
        return KeychainRead::Failed("no stderr");
    };

    let Ok(out_handle) = crate::supervisor::thread("keychain stdout", move || {
        let mut bytes = Vec::new();
        let _ = stdout
            .by_ref()
            .take((MAX_CREDENTIAL_BYTES + 1) as u64)
            .read_to_end(&mut bytes);
        bytes
    }) else {
        let _ = child.kill();
        let _ = child.wait();
        return KeychainRead::Failed("thread failed");
    };
    let Ok(err_handle) = crate::supervisor::thread("keychain stderr", move || {
        let mut bytes = Vec::new();
        let _ = stderr
            .by_ref()
            .take(MAX_KEYCHAIN_STDERR_BYTES as u64)
            .read_to_end(&mut bytes);
        bytes
    }) else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = out_handle.join();
        return KeychainRead::Failed("thread failed");
    };

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return KeychainRead::TimedOut;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return KeychainRead::Failed("wait failed");
            }
        }
    };

    let out = out_handle.join().unwrap_or_default();
    let err = err_handle.join().unwrap_or_default();
    KeychainRead::Exited {
        code: status.code(),
        stdout: out,
        stderr: String::from_utf8_lossy(&err).into_owned(),
    }
}

/// Evaluates a Keychain lookup for `runtime` using `read` and, when a login
/// item exists, writes it into `target` with mode `0600`.
///
/// A missing Keychain item is treated the same as a missing login file on
/// Linux: nothing is staged and the turn proceeds so engines configured via
/// other environment variables, Bedrock/Vertex, or custom providers still run.
/// Errors where a login may exist but could not be read (locked Keychain,
/// access denied/cancelled, timeout, oversized or empty output) still fail.
pub(crate) fn stage_keychain_credential_with(
    runtime: &str,
    existing_env: &HashMap<String, String>,
    source_home: Option<&Path>,
    explicit_claude_config_dir: Option<&Path>,
    target: &Path,
    read: impl FnOnce(&str, Option<&str>) -> KeychainRead,
) -> Result<()> {
    if has_env_auth(runtime, existing_env) {
        return Ok(());
    }
    let (service, account) = match runtime {
        "claude" => (claude_keychain_service(explicit_claude_config_dir), None),
        "codex" => {
            let Some(codex_home) = source_home else {
                return Ok(());
            };
            (
                "Codex Auth".to_owned(),
                Some(codex_keychain_account(codex_home)),
            )
        }
        _ => return Ok(()),
    };
    let mut bytes = match read(&service, account.as_deref()) {
        KeychainRead::TimedOut => {
            return Err(error(503, keychain_failure_message(runtime, "timed out")));
        }
        KeychainRead::Failed(reason) => {
            return Err(error(503, keychain_failure_message(runtime, reason)));
        }
        KeychainRead::Exited {
            code,
            stdout,
            stderr,
        } => {
            if code != Some(0) {
                if is_keychain_item_not_found(code, &stderr) {
                    return Ok(());
                }
                return Err(error(503, keychain_failure_message(runtime, &stderr)));
            }
            if stdout.len() > MAX_CREDENTIAL_BYTES {
                return Err(error(503, keychain_failure_message(runtime, "oversized")));
            }
            stdout
        }
    };
    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
        bytes.pop();
    }
    if bytes.is_empty() {
        return Err(error(503, keychain_failure_message(runtime, "empty")));
    }
    write_private(target, &bytes)
}

/// On macOS, when `claude` or `codex` has no plaintext credential file and no
/// API-key/token environment variable, extracts the login from the host
/// Keychain (outside the sandbox) and writes it into `target` with mode `0600`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(in crate::harness) fn stage_keychain_credential_if_needed(
    runtime: &str,
    existing_env: &HashMap<String, String>,
    source_home: Option<&Path>,
    explicit_claude_config_dir: Option<&Path>,
    target: &Path,
) -> Result<()> {
    stage_keychain_credential_with(
        runtime,
        existing_env,
        source_home,
        explicit_claude_config_dir,
        target,
        |service, account| run_keychain_lookup(service, account, KEYCHAIN_TIMEOUT),
    )
}
