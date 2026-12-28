//! Linux `bwrap` (Bubblewrap) argument and command builder.

use super::{isolate_process_group, LinuxMount, NetworkPolicy, ResourceLimits, SandboxPolicy};
use std::path::Path;
use tokio::process::Command;

/// Debian's /usr/bin/cc and c++ can point through /etc/alternatives.
/// Recreate only those links whose destinations are already inside /usr.
pub(crate) fn compiler_links() -> impl Iterator<Item = (&'static str, std::path::PathBuf)> {
    ["/etc/alternatives/cc", "/etc/alternatives/c++"]
        .into_iter()
        .filter_map(|link| {
            let target = Path::new(link).canonicalize().ok()?;
            (target.starts_with("/usr") && target.is_file()).then_some((link, target))
        })
}

/// Renders the exact `bwrap` argument list for `policy` followed by `program`
/// and `program_args`.
pub(crate) fn args(policy: &SandboxPolicy, program: &str, program_args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    match policy.network {
        NetworkPolicy::None | NetworkPolicy::LocalTcpPorts { .. } => {
            out.push("--unshare-all".into())
        }
    }
    out.extend([
        "--die-with-parent".into(),
        "--new-session".into(),
        "--clearenv".into(),
    ]);
    for mount in &policy.linux_mounts {
        match mount {
            LinuxMount::RoBind { source, dest } => {
                out.push("--ro-bind".into());
                out.push(source.to_string_lossy().into_owned());
                out.push(dest.to_string_lossy().into_owned());
            }
            LinuxMount::RoBindTry { source, dest } => {
                out.push("--ro-bind-try".into());
                out.push(source.to_string_lossy().into_owned());
                out.push(dest.to_string_lossy().into_owned());
            }
            LinuxMount::Bind { source, dest } => {
                out.push("--bind".into());
                out.push(source.to_string_lossy().into_owned());
                out.push(dest.to_string_lossy().into_owned());
            }
            LinuxMount::RoBindFd { fd, dest } => {
                out.push("--ro-bind-fd".into());
                out.push(fd.to_string());
                out.push(dest.to_string_lossy().into_owned());
            }
            LinuxMount::BindFd { fd, dest } => {
                out.push("--bind-fd".into());
                out.push(fd.to_string());
                out.push(dest.to_string_lossy().into_owned());
            }
            LinuxMount::Symlink { target, link } => {
                out.push("--symlink".into());
                out.push(target.to_string_lossy().into_owned());
                out.push(link.to_string_lossy().into_owned());
            }
            LinuxMount::Dir(path) => {
                out.push("--dir".into());
                out.push(path.to_string_lossy().into_owned());
            }
            LinuxMount::Tmpfs(path) => {
                out.push("--tmpfs".into());
                out.push(path.to_string_lossy().into_owned());
            }
            LinuxMount::Dev(path) => {
                out.push("--dev".into());
                out.push(path.to_string_lossy().into_owned());
            }
            LinuxMount::Proc(path) => {
                out.push("--proc".into());
                out.push(path.to_string_lossy().into_owned());
            }
        }
    }
    if let Some(cwd) = &policy.cwd {
        out.push("--chdir".into());
        out.push(cwd.to_string_lossy().into_owned());
    }
    for (key, value) in &policy.env {
        out.push("--setenv".into());
        out.push(key.clone());
        out.push(value.clone());
    }
    out.push("--".into());
    append_prlimit(&mut out, &policy.limits);
    out.push(program.to_owned());
    out.extend(program_args.iter().cloned());
    out
}

fn append_prlimit(out: &mut Vec<String>, limits: &ResourceLimits) {
    if limits.is_empty() {
        return;
    }
    out.push("/usr/bin/prlimit".into());
    if let Some(bytes) = limits.address_space_bytes {
        out.push(format!("--as={bytes}"));
    }
    if let Some(secs) = limits.cpu_seconds {
        out.push(format!("--cpu={secs}"));
    }
    if let Some(bytes) = limits.file_size_bytes {
        out.push(format!("--fsize={bytes}"));
    }
    if let Some(nofile) = limits.nofile {
        out.push(format!("--nofile={nofile}"));
    }
    if let Some(nproc) = limits.nproc {
        out.push(format!("--nproc={nproc}"));
    }
}

/// Builds a `tokio::process::Command` invoking `launcher` (normally `/usr/bin/bwrap`).
pub(crate) fn build_command(
    launcher: &Path,
    policy: &SandboxPolicy,
    program: &str,
    program_args: &[String],
) -> Command {
    let mut command = Command::new(launcher);
    command
        .args(args(policy, program, program_args))
        .env_clear()
        .kill_on_drop(true);
    isolate_process_group(&mut command);
    command
}
