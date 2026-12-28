//! Offline Rust tools for Linux project shells. Mount the toolchain and
//! rustup executable, never the owner's Cargo directory or registry.
use crate::sandbox::{LinuxMount, SandboxPolicy};
use std::path::Path;

pub(super) fn with_toolchain(mut policy: SandboxPolicy) -> SandboxPolicy {
    let Some(home) = std::env::home_dir().filter(|dir| dir.is_absolute()) else {
        return policy;
    };
    let directory = |path: &Path| path.symlink_metadata().is_ok_and(|info| info.is_dir());
    let file = |path: &Path| path.symlink_metadata().is_ok_and(|info| info.is_file());
    let rustup = home.join(".rustup");
    let cargo = home.join(".cargo");
    let binary = cargo.join("bin/rustup");
    if !directory(&rustup)
        || !directory(&rustup.join("toolchains"))
        || !directory(&cargo)
        || !directory(&cargo.join("bin"))
        || !file(&binary)
    {
        return policy;
    }
    policy.linux_mounts.extend([
        LinuxMount::RoBind {
            source: binary,
            dest: "/opt/bin/rustup".into(),
        },
        LinuxMount::RoBind {
            source: rustup.join("toolchains"),
            dest: "/opt/rustup/toolchains".into(),
        },
    ]);
    let settings = rustup.join("settings.toml");
    if file(&settings) {
        policy.linux_mounts.push(LinuxMount::RoBind {
            source: settings,
            dest: "/opt/rustup/settings.toml".into(),
        });
    }
    for name in [
        "cargo",
        "rustc",
        "rustdoc",
        "rustfmt",
        "cargo-fmt",
        "cargo-clippy",
        "clippy-driver",
    ] {
        policy.linux_mounts.push(LinuxMount::Symlink {
            target: "rustup".into(),
            link: Path::new("/opt/bin").join(name),
        });
    }
    policy.env.retain(|(name, _)| name != "PATH");
    policy
        .env("PATH", "/opt/bin:/usr/bin:/bin")
        .env("RUSTUP_HOME", "/opt/rustup")
        .env("CARGO_HOME", "/tmp/.cargo")
}
