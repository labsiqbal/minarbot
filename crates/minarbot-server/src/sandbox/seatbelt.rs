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

/// Safe macOS system read paths required to execute `/bin/sh`, dynamic
/// libraries, Apple Command Line Tools, and headless Chrome without exposing
/// any user home directory, credentials, or Minarbot data directory.
pub(crate) fn system_read_paths() -> Vec<PathRule> {
    vec![
        PathRule::Literal(PathBuf::from("/")),
        PathRule::Subpath(PathBuf::from("/usr")),
        PathRule::Subpath(PathBuf::from("/bin")),
        PathRule::Subpath(PathBuf::from("/sbin")),
        PathRule::Subpath(PathBuf::from("/System")),
        PathRule::Subpath(PathBuf::from("/Library")),
        PathRule::Subpath(PathBuf::from("/private/var/db/dyld")),
        PathRule::Subpath(PathBuf::from("/private/var/db/timezone")),
        PathRule::Subpath(PathBuf::from("/private/etc")),
        PathRule::Subpath(PathBuf::from("/etc")),
        PathRule::Subpath(PathBuf::from("/dev")),
    ]
}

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

/// Escapes a literal prefix for use inside a Seatbelt `#"..."` regular expression.
pub(crate) fn escape_regex_literal(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("Seatbelt regex prefix cannot be empty.".into());
    }
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\\' | '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                return Err(format!(
                    "Seatbelt regex path contains unsupported control character U+{:04X}.",
                    c as u32
                ));
            }
            c => out.push(c),
        }
    }
    Ok(out)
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
        "(allow process-info* (target same-sandbox))".to_owned(),
        "(allow signal (target same-sandbox))".to_owned(),
        "(allow sysctl-read)".to_owned(),
        "(allow file-read-metadata)".to_owned(),
        "(allow file-map-executable)".to_owned(),
    ];

    if policy.macos_extras.chrome_ipc {
        lines.push("(allow ipc-posix-shm*)".to_owned());
        lines.push(
            "(allow mach-register\n  (global-name-prefix \"com.google.Chrome.\")\n  (global-name-prefix \"org.chromium.\")\n  (global-name-prefix \"com.brave.Browser.\"))"
                .to_owned(),
        );
        // Explicit Mach allowlist for headless Chrome: fonts, CoreServices,
        // WindowServer, CFPrefs and Chrome's own Mojo ports. Never allows DNS
        // (mDNSResponder/dnssd), networkd, SecurityServer/Keychain, or pasteboard.
        lines.push(
            "(allow mach-lookup\n  (global-name-prefix \"com.google.Chrome.\")\n  (global-name-prefix \"org.chromium.\")\n  (global-name-prefix \"com.brave.Browser.\")\n  (global-name-prefix \"com.apple.CoreServices.\")\n  (global-name-prefix \"com.apple.Font\")\n  (global-name \"com.apple.fonts\")\n  (global-name \"com.apple.system.logger\")\n  (global-name \"com.apple.system.notification_center\")\n  (global-name \"com.apple.system.opendirectoryd.libinfo\")\n  (global-name \"com.apple.windowserver.active\")\n  (global-name \"com.apple.cfprefsd.daemon\")\n  (global-name \"com.apple.cfprefsd.agent\")\n  (global-name \"com.apple.lsd.mapdb\")\n  (global-name \"com.apple.coreservices.launchservicesd\")\n  (global-name \"com.apple.distributed_notifications@Uv3\")\n  (global-name \"com.apple.tsm.uiserver\")\n  (global-name \"com.apple.CARenderServer\")\n  (global-name \"com.apple.CoreDisplay.master\")\n  (global-name \"com.apple.PowerManagement.control\")\n  (global-name \"com.apple.iohideventsystem\")\n  (global-name \"com.apple.audio.audiohald\"))"
                .to_owned(),
        );
    }

    match policy.network {
        NetworkPolicy::None => {}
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

    let mut chrome_dtmp_file_regex = None;
    if let Some(dtmp) = &policy.macos_extras.chrome_darwin_temp_dir {
        if !dtmp.is_absolute() {
            return Err(format!(
                "Seatbelt temp dir must be absolute: {}",
                dtmp.display()
            ));
        }
        let dtmp_raw = dtmp
            .to_str()
            .ok_or_else(|| "Seatbelt temp dir must be valid UTF-8.".to_owned())?;
        let dtmp_trimmed = dtmp_raw.trim_end_matches('/');
        let dtmp_re = escape_regex_literal(dtmp_trimmed)?;
        let dir_pat = format!(
            "^{dtmp_re}/(com\\.google\\.Chrome|org\\.chromium\\.Chromium|com\\.brave\\.Browser)\\.[^/]+(/.*)?$"
        );
        let sock_pat = format!(
            "^{dtmp_re}/(com\\.google\\.Chrome|org\\.chromium\\.Chromium|com\\.brave\\.Browser)\\.[^/]+/.*$"
        );
        lines.push(format!(
            "(allow network-bind (local unix-socket (regex #\"{sock_pat}\")))"
        ));
        lines.push(format!(
            "(allow network-inbound (local unix-socket (regex #\"{sock_pat}\")))"
        ));
        lines.push(format!(
            "(allow network-outbound (remote unix-socket (regex #\"{sock_pat}\")))"
        ));
        chrome_dtmp_file_regex = Some(format!("(regex #\"{dir_pat}\")"));
    }

    let mut read_entries = BTreeSet::new();
    for rule in &policy.read_paths {
        read_entries.insert(format_path_rule(rule)?);
    }
    if let Some(re) = &chrome_dtmp_file_regex {
        read_entries.insert(re.clone());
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
    if let Some(re) = &chrome_dtmp_file_regex {
        write_entries.insert(re.clone());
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

/// Resolves macOS's `DARWIN_USER_TEMP_DIR` once per process using `/usr/bin/getconf`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn darwin_user_temp_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let output = std::process::Command::new("/usr/bin/getconf")
            .arg("DARWIN_USER_TEMP_DIR")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let raw = String::from_utf8(output.stdout).ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(super::canonical_path(Path::new(trimmed)))
    })
    .clone()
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
