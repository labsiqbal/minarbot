//! Unified process sandbox policy and host command builders.
//!
//! Each sandboxed feature describes its boundary once as a [`SandboxPolicy`]:
//! readable paths, writable paths, network access, environment, working
//! directory and resource limits. On Linux this renders `bwrap` arguments
//! (preserving mount/PID/network namespaces); on macOS it renders a Seatbelt
//! profile for `/usr/bin/sandbox-exec` using deny-by-default rules and a
//! private scratch directory for `HOME`/`TMPDIR`.
//!
//! Designed so step 2 (Sandboxed agents) can build on the same policy type.

pub(crate) mod bwrap;
pub(crate) mod macos_tools;
pub(crate) mod seatbelt;
#[cfg(test)]
mod tests;

use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
pub(crate) const BWRAP: &str = "/usr/bin/bwrap";
pub(crate) const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Whether this host OS has a policy-enforcing process sandbox backend
/// (`bwrap` on Linux, Seatbelt `sandbox-exec` on macOS).
pub(crate) const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// Whether the host sandbox launcher binary is installed and executable.
pub(crate) fn available() -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new(BWRAP).is_file()
    }
    #[cfg(target_os = "macos")]
    {
        Path::new(SANDBOX_EXEC).is_file()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

/// Network access granted inside a sandbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NetworkPolicy {
    /// No TCP, UDP, ICMP, or DNS network access.
    None,
    /// Loopback TCP allowlist for macOS Seatbelt Sandboxed agents.
    ///
    /// - `outbound`: exact `(remote tcp "localhost:PORT")` allowlist (never
    ///   `remote ip`, never `localhost:*`, no UDP, no DNS).
    /// - `bind_inbound`: exact `(local tcp "localhost:PORT")` bind and inbound
    ///   allowlist (empty except when an engine requires a single reserved
    ///   loopback port such as OpenCode's `--port`).
    #[allow(dead_code)]
    LocalTcpPorts {
        outbound: Vec<u16>,
        bind_inbound: Vec<u16>,
    },
}

/// Filesystem path rule for Seatbelt profiles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PathRule {
    /// Exact path match (`(literal "...")`).
    Literal(PathBuf),
    /// Path and all descendants (`(subpath "...")`).
    Subpath(PathBuf),
}

/// Mount operation for Linux `bwrap`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinuxMount {
    RoBind { source: PathBuf, dest: PathBuf },
    RoBindTry { source: PathBuf, dest: PathBuf },
    Bind { source: PathBuf, dest: PathBuf },
    RoBindFd { fd: u32, dest: PathBuf },
    BindFd { fd: u32, dest: PathBuf },
    Symlink { target: PathBuf, link: PathBuf },
    Dir(PathBuf),
    Tmpfs(PathBuf),
    Dev(PathBuf),
    Proc(PathBuf),
}

/// Process resource limits enforced inside the sandbox.
///
/// On Linux all set fields are enforced with `/usr/bin/prlimit`.
/// On macOS `cpu_seconds`, `file_size_bytes` and `nofile` are enforced with
/// POSIX `ulimit`; `address_space_bytes` (`RLIMIT_AS`) is rejected with
/// `EINVAL` by the macOS kernel, and `nproc` (`RLIMIT_NPROC`) is omitted on
/// macOS because without a PID namespace it applies across the whole user UID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResourceLimits {
    pub(crate) address_space_bytes: Option<u64>,
    pub(crate) cpu_seconds: Option<u64>,
    pub(crate) file_size_bytes: Option<u64>,
    pub(crate) nofile: Option<u64>,
    pub(crate) nproc: Option<u64>,
}

impl ResourceLimits {
    pub(crate) fn is_empty(&self) -> bool {
        self.address_space_bytes.is_none()
            && self.cpu_seconds.is_none()
            && self.file_size_bytes.is_none()
            && self.nofile.is_none()
            && self.nproc.is_none()
    }
}

/// Additional macOS Seatbelt allowances for specific workloads (such as
/// headless Chrome's local Mach IPC and private scratch Unix sockets).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MacosExtras {
    /// Allow Chromium's minimal Mach IPC: registering/looking up the browser's
    /// own MachPortRendezvousServer prefixes plus the two Apple Mach services
    /// empirically required for headless startup (`launchservicesd` check-in
    /// and `notification_center`). Never allows DNS, networkd, Keychain,
    /// pasteboard, WindowServer, or POSIX shared memory.
    pub(crate) chrome_ipc: bool,
    /// Allow Codex's minimal CoreFoundation preference-daemon check-in on
    /// macOS: Mach lookup for `com.apple.cfprefsd.daemon` and
    /// `com.apple.cfprefsd.agent`, plus read-only POSIX shared memory for
    /// `apple.cfprefs.` — without `user-preference-read`.
    pub(crate) codex_cfprefs: bool,
    /// Allow local Unix domain sockets only under these canonical subpaths.
    pub(crate) unix_socket_subpaths: Vec<PathBuf>,
}

/// Complete specification of a sandbox boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SandboxPolicy {
    pub(crate) read_paths: Vec<PathRule>,
    pub(crate) write_paths: Vec<PathRule>,
    pub(crate) linux_mounts: Vec<LinuxMount>,
    pub(crate) network: NetworkPolicy,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) limits: ResourceLimits,
    pub(crate) macos_extras: MacosExtras,
}

impl SandboxPolicy {
    pub(crate) fn new(network: NetworkPolicy) -> Self {
        Self {
            read_paths: Vec::new(),
            write_paths: Vec::new(),
            linux_mounts: Vec::new(),
            network,
            env: Vec::new(),
            cwd: None,
            limits: ResourceLimits::default(),
            macos_extras: MacosExtras::default(),
        }
    }

    pub(crate) fn read_literal(mut self, path: impl Into<PathBuf>) -> Self {
        self.read_paths.push(PathRule::Literal(path.into()));
        self
    }

    pub(crate) fn read_subpath(mut self, path: impl Into<PathBuf>) -> Self {
        self.read_paths.push(PathRule::Subpath(path.into()));
        self
    }

    pub(crate) fn write_subpath(mut self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        self.read_paths.push(PathRule::Subpath(path.clone()));
        self.write_paths.push(PathRule::Subpath(path));
        self
    }

    pub(crate) fn read_system_macos(mut self) -> Self {
        self.read_paths.extend(seatbelt::system_read_paths());
        self
    }

    pub(crate) fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub(crate) fn cwd(mut self, path: impl Into<PathBuf>) -> Self {
        self.cwd = Some(path.into());
        self
    }

    pub(crate) fn limits(mut self, limits: ResourceLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Builds a `tokio::process::Command` for the current host OS.
    ///
    /// On Linux this invokes `/usr/bin/bwrap`; on macOS it invokes
    /// `/usr/bin/sandbox-exec` with the generated Seatbelt profile.
    pub(crate) fn command(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<tokio::process::Command, String> {
        #[cfg(target_os = "linux")]
        {
            Ok(bwrap::build_command(Path::new(BWRAP), self, program, args))
        }
        #[cfg(target_os = "macos")]
        {
            seatbelt::build_command(self, program, args)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (program, args);
            Err("Process sandbox is unavailable on this platform.".into())
        }
    }
}

/// Resolves symlinks on the longest existing prefix of `path` so Seatbelt
/// rules match the canonical path checked by the macOS kernel (for example
/// `/var/folders/...` -> `/private/var/folders/...` and `/tmp/...` ->
/// `/private/tmp/...`).
pub(crate) fn canonical_path(path: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return resolved;
    }
    let mut suffix = Vec::new();
    let mut current = path.to_path_buf();
    while let Some(name) = current.file_name().map(std::ffi::OsStr::to_os_string) {
        suffix.push(name);
        if !current.pop() {
            return path.to_path_buf();
        }
        if let Ok(mut resolved) = std::fs::canonicalize(&current) {
            for part in suffix.into_iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
    }
    path.to_path_buf()
}

/// Puts a command in its own process group so dropping or cancelling the child
/// kills all descendants even on platforms without PID namespaces (macOS).
pub(crate) fn isolate_process_group(command: &mut tokio::process::Command) {
    command.as_std_mut().process_group(0);
}

/// Guard for a spawned sandbox child that kills the entire process group on
/// explicit termination or drop.
pub(crate) struct SandboxChild(pub(crate) tokio::process::Child);

impl SandboxChild {
    pub(crate) fn kill_group(&self) {
        if let Some(pid) = self
            .0
            .id()
            .and_then(|pid| rustix::process::Pid::from_raw(pid as i32))
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}

impl Drop for SandboxChild {
    fn drop(&mut self) {
        self.kill_group();
    }
}
