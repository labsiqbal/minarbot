//! macOS Seatbelt (`/usr/bin/sandbox-exec`) profile generator and command builder.
//!
//! Compiles on every platform so profile generation and hostile-path escaping
//! are unit-tested on Linux as well as macOS.

use super::{
    isolate_process_group, NetworkPolicy, PathRule, ResourceLimits, SandboxPolicy, SANDBOX_EXEC,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use tokio::process::Command;

/// Minimal macOS system read paths shared by every sandboxed policy.
///
/// Individual policies add only the extra read paths their workload actually
/// needs (for example `/Library/Developer/CommandLineTools` for `git`/`python3`,
/// or `/Library/Fonts` for headless Chrome). Broad grants such as `/Library`,
/// `/private/etc`, `/etc`, `/sbin`, `/private/var/db`, and `/dev` are never
/// included here.
pub(crate) fn system_read_paths() -> Vec<PathRule> {
    vec![
        // Root directory lookup required by dyld/libc path resolution.
        PathRule::Literal(PathBuf::from("/")),
        // SIP-protected macOS system dynamic libraries (excludes `/usr/local`).
        PathRule::Subpath(PathBuf::from("/usr/lib")),
        // SIP-protected Apple OS frameworks, dyld shared cache, and system fonts.
        PathRule::Subpath(PathBuf::from("/System")),
        // Explicit safe virtual devices instead of the entire `/dev` subtree.
        PathRule::Literal(PathBuf::from("/dev/null")),
        PathRule::Literal(PathBuf::from("/dev/zero")),
        PathRule::Literal(PathBuf::from("/dev/random")),
        PathRule::Literal(PathBuf::from("/dev/urandom")),
    ]
}

/// Exact Mach `global-name-prefix` entries headless Chrome/Chromium/Brave
/// registers for its internal MachPortRendezvousServer (browser-to-renderer IPC).
pub(crate) const CHROME_MACH_REGISTER_PREFIXES: &[&str] =
    &["com.google.Chrome.", "org.chromium.", "com.brave.Browser."];

/// Exact Mach `global-name-prefix` entries headless Chrome/Chromium/Brave
/// looks up for its internal MachPortRendezvousServer.
pub(crate) const CHROME_MACH_LOOKUP_PREFIXES: &[&str] =
    &["com.google.Chrome.", "org.chromium.", "com.brave.Browser."];

/// Exact Apple Mach `global-name` services headless Chrome looks up, verified
/// empirically on macOS by single-service removal against headless screenshots:
/// - `com.apple.coreservices.launchservicesd`: AppKit/LaunchServices process
///   check-in at Chrome startup (Chrome aborts with SIGABRT without it;
///   `lsd.mapdb`, `open`, and Apple Events remain denied).
/// - `com.apple.system.notification_center`: Darwin `notify_register_dispatch`
///   used during Chromium startup (Chrome aborts with SIGTRAP without it).
pub(crate) const CHROME_MACH_LOOKUP_SERVICES: &[&str] = &[
    "com.apple.coreservices.launchservicesd",
    "com.apple.system.notification_center",
];

/// Exact Apple Mach `global-name` services Codex requires on macOS to
/// synchronize managed preferences at startup (without `user-preference-read`).
pub(crate) const CODEX_MACH_LOOKUP_SERVICES: &[&str] =
    &["com.apple.cfprefsd.daemon", "com.apple.cfprefsd.agent"];

/// Read-only POSIX shared-memory prefix paired with [`CODEX_MACH_LOOKUP_SERVICES`].
pub(crate) const CODEX_SHM_READ_PREFIX: &str = "apple.cfprefs.";

/// Escapes an arbitrary string for a Seatbelt TinyScheme string literal `"..."`.
/// Rejects NUL and ASCII control characters other than `\n`, `\r`, `\t`.
pub(crate) fn escape_string(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("Seatbelt path cannot be empty.".into());
    }
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                return Err(format!(
                    "Seatbelt path contains unsupported control character U+{:04X}.",
                    c as u32
                ));
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Validates and escapes an absolute path for a Seatbelt string literal.
pub(crate) fn escape_path(path: &Path) -> Result<String, String> {
    if !path.is_absolute() {
        return Err(format!(
            "Seatbelt path must be absolute: {}",
            path.display()
        ));
    }
    let raw = path
        .to_str()
        .ok_or_else(|| "Seatbelt path must be valid UTF-8.".to_owned())?;
    escape_string(raw)
}

fn format_path_rule(rule: &PathRule) -> Result<String, String> {
    match rule {
        PathRule::Literal(path) => Ok(format!("(literal \"{}\")", escape_path(path)?)),
        PathRule::Subpath(path) => Ok(format!("(subpath \"{}\")", escape_path(path)?)),
    }
}

/// Generates the Seatbelt SBPL profile for `policy`.
///
/// The profile starts from `(deny default)` and grants only the explicit read
/// paths, write paths, process primitives, and (when requested for headless
/// Chrome) scoped Mach/Unix-socket rules. Every path is validated as absolute
/// and escaped so quotes, parentheses, backslashes, semicolons, or newlines
/// cannot alter the profile's S-expression structure.
pub(crate) fn profile(policy: &SandboxPolicy) -> Result<String, String> {
    let mut lines = vec![
        "(version 1)".to_owned(),
        "(deny default)".to_owned(),
        "(allow process-exec process-fork)".to_owned(),
        // Seatbelt's `(deny default)` does not block `process-info*`, and
        // `(allow sysctl-read)` permits `kern.procargs`/`kern.procargs2` on
        // same-UID processes outside the sandbox. Deny both explicitly so
        // sandboxed processes cannot list host PIDs or read outside argv/env.
        "(deny process-info*)".to_owned(),
        "(allow process-info* (target same-sandbox))".to_owned(),
        "(allow signal (target same-sandbox))".to_owned(),
        "(allow sysctl-read)".to_owned(),
        "(deny sysctl-read (sysctl-name-prefix \"kern.proc\"))".to_owned(),
        "(allow file-read-metadata)".to_owned(),
        "(allow file-map-executable)".to_owned(),
    ];

    if policy.macos_extras.chrome_ipc {
        let mut reg_block = String::from("(allow mach-register");
        for prefix in CHROME_MACH_REGISTER_PREFIXES {
            reg_block.push_str(&format!("\n  (global-name-prefix \"{prefix}\")"));
        }
        reg_block.push(')');
        lines.push(reg_block);

        // Minimal Mach allowlist for headless Chrome: browser rendezvous ports
        // plus launchservicesd check-in and notification_center. Never allows
        // DNS (mDNSResponder/dnssd), networkd, SecurityServer/Keychain,
        // WindowServer, pasteboard, or POSIX shared memory.
        let mut lookup_block = String::from("(allow mach-lookup");
        for prefix in CHROME_MACH_LOOKUP_PREFIXES {
            lookup_block.push_str(&format!("\n  (global-name-prefix \"{prefix}\")"));
        }
        for service in CHROME_MACH_LOOKUP_SERVICES {
            lookup_block.push_str(&format!("\n  (global-name \"{service}\")"));
        }
        lookup_block.push(')');
        lines.push(lookup_block);
    }

    if policy.macos_extras.codex_cfprefs {
        let mut lookup_block = String::from("(allow mach-lookup");
        for service in CODEX_MACH_LOOKUP_SERVICES {
            lookup_block.push_str(&format!("\n  (global-name \"{service}\")"));
        }
        lookup_block.push(')');
        lines.push(lookup_block);
        lines.push(format!(
            "(allow ipc-posix-shm-read-data\n  (ipc-posix-name-prefix \"{CODEX_SHM_READ_PREFIX}\"))"
        ));
    }

    match &policy.network {
        NetworkPolicy::None => {}
        NetworkPolicy::LocalTcpPorts {
            outbound,
            bind_inbound,
        } => {
            let outbound_ports: BTreeSet<u16> = outbound.iter().copied().collect();
            if !outbound_ports.is_empty() {
                let mut block = String::from("(allow network-outbound");
                for port in &outbound_ports {
                    block.push_str(&format!("\n  (remote tcp \"localhost:{port}\")"));
                }
                block.push(')');
                lines.push(block);
            }
            let bind_ports: BTreeSet<u16> = bind_inbound.iter().copied().collect();
            if !bind_ports.is_empty() {
                let mut bind_block = String::from("(allow network-bind");
                let mut inbound_block = String::from("(allow network-inbound");
                for port in &bind_ports {
                    bind_block.push_str(&format!("\n  (local tcp \"localhost:{port}\")"));
                    inbound_block.push_str(&format!("\n  (local tcp \"localhost:{port}\")"));
                }
                bind_block.push(')');
                inbound_block.push(')');
                lines.push(bind_block);
                lines.push(inbound_block);
            }
        }
    }

    for subpath in &policy.macos_extras.unix_socket_subpaths {
        let escaped = escape_path(subpath)?;
        lines.push(format!(
            "(allow network-bind (local unix-socket (subpath \"{escaped}\")))"
        ));
        lines.push(format!(
            "(allow network-inbound (local unix-socket (subpath \"{escaped}\")))"
        ));
        lines.push(format!(
            "(allow network-outbound (remote unix-socket (subpath \"{escaped}\")))"
        ));
    }

    let mut read_entries = BTreeSet::new();
    for rule in &policy.read_paths {
        read_entries.insert(format_path_rule(rule)?);
    }
    if !read_entries.is_empty() {
        let mut block = String::from("(allow file-read*");
        for entry in &read_entries {
            block.push_str("\n  ");
            block.push_str(entry);
        }
        block.push(')');
        lines.push(block);
    }

    let mut write_entries = BTreeSet::new();
    write_entries.insert("(literal \"/dev/null\")".to_owned());
    write_entries.insert("(literal \"/dev/zero\")".to_owned());
    for rule in &policy.write_paths {
        write_entries.insert(format_path_rule(rule)?);
    }
    let mut write_block = String::from("(allow file-write*");
    for entry in &write_entries {
        write_block.push_str("\n  ");
        write_block.push_str(entry);
    }
    write_block.push(')');
    lines.push(write_block);

    Ok(lines.join("\n"))
}

/// Builds a POSIX `/bin/sh` `ulimit` wrapper prefix for the limits macOS
/// supports (`RLIMIT_CPU`, `RLIMIT_FSIZE`, `RLIMIT_NOFILE`).
pub(crate) fn ulimit_wrapper(limits: &ResourceLimits) -> Option<String> {
    let mut flags = Vec::new();
    if let Some(secs) = limits.cpu_seconds {
        flags.push(format!("-t {secs}"));
    }
    if let Some(bytes) = limits.file_size_bytes {
        // POSIX `ulimit -f` counts 512-byte blocks.
        let blocks = bytes.div_ceil(512).max(1);
        flags.push(format!("-f {blocks}"));
    }
    if let Some(nofile) = limits.nofile {
        flags.push(format!("-n {nofile}"));
    }
    if flags.is_empty() {
        None
    } else {
        Some(format!("ulimit {}; exec \"$@\"", flags.join(" ")))
    }
}

/// Builds a `tokio::process::Command` running `program` + `args` inside
/// `/usr/bin/sandbox-exec` with `policy`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn build_command(
    policy: &SandboxPolicy,
    program: &str,
    args: &[String],
) -> Result<Command, String> {
    let sbpl = profile(policy)?;
    let mut command = Command::new(SANDBOX_EXEC);
    command.args(["-p", &sbpl]).env_clear().kill_on_drop(true);
    if let Some(wrapper) = ulimit_wrapper(&policy.limits) {
        command
            .args(["/bin/sh", "-c", &wrapper, "minarbot-sandbox", program])
            .args(args);
    } else {
        command.arg(program).args(args);
    }
    for (key, value) in &policy.env {
        command.env(key, value);
    }
    if let Some(cwd) = &policy.cwd {
        command.current_dir(cwd);
    }
    isolate_process_group(&mut command);
    Ok(command)
}
