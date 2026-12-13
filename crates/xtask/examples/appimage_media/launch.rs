use super::{spawn, Audio, Process, Result};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) enum Installation {
    AppImage(PathBuf),
    Deb,
}

pub(super) fn pipewire(audio: &Audio, log: &Path) -> Result<Vec<Process>> {
    let mut children = Vec::new();
    for daemon in ["pipewire", "pipewire-pulse"] {
        let file = fs::File::create(log.join(format!("{daemon}.log")))?;
        children.push(spawn(audio.command(daemon).stderr(file))?);
    }
    children.push(spawn(
        audio
            .command("bwrap")
            .args([
                "--die-with-parent",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--bind",
            ])
            .arg(&audio.home)
            .arg(&audio.home)
            .args(["--", "wireplumber"])
            .stderr(fs::File::create(log.join("wireplumber.log"))?),
    )?);
    Ok(children)
}

pub(super) fn appimage(
    audio: &Audio,
    executable: &Path,
    temporary: &Path,
    media_tmp: &Path,
    logs: &Path,
) -> Result<(Installation, Command)> {
    let extract_log = fs::File::create(logs.join("extract.log"))?;
    let status = audio
        .command(executable)
        .current_dir(temporary)
        .arg("--appimage-extract")
        .stdout(extract_log)
        .status()?;
    if !status.success() {
        return Err(format!("AppImage extraction failed: {status}").into());
    }
    let appdir = temporary.join("squashfs-root");
    let mut command = audio.command("bwrap");
    command
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--tmpfs",
            "/dev/shm",
        ])
        .arg("--bind")
        .arg(temporary)
        .arg(temporary)
        .arg("--bind")
        .arg(media_tmp)
        .arg("/var/tmp");
    for dir in host_plugin_dirs()? {
        command.arg("--tmpfs").arg(dir);
    }
    command.arg("--").arg(appdir.join("AppRun"));
    Ok((Installation::AppImage(appdir), command))
}

fn host_plugin_dirs() -> Result<BTreeSet<PathBuf>> {
    let mut dirs = BTreeSet::new();
    for parent in [
        "/lib",
        "/lib64",
        "/usr/lib",
        "/usr/lib64",
        "/usr/local/lib",
        "/usr/local/lib64",
    ] {
        let Ok(entries) = fs::read_dir(parent) else {
            continue;
        };
        let candidates = entries
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path());
        for candidate in std::iter::once(PathBuf::from(parent)).chain(candidates) {
            let plugins = candidate.join("gstreamer-1.0");
            if plugins.is_dir() {
                dirs.insert(plugins.canonicalize()?);
            }
        }
    }
    if dirs.is_empty() {
        return Err("Could not identify a host GStreamer directory to mask.".into());
    }
    Ok(dirs)
}

impl Installation {
    pub(super) fn webview_maps(&self, home: &Path) -> Result<BTreeSet<String>> {
        let mut maps = BTreeSet::new();
        let profile = format!("HOME={}", home.display());
        for entry in fs::read_dir("/proc")?.filter_map(std::result::Result::ok) {
            let dir = entry.path();
            let Ok(mappings) = fs::read_to_string(dir.join("maps")) else {
                continue;
            };
            if !mappings.lines().any(|line| line.contains("libwebkit2gtk")) {
                continue;
            }
            let Ok(executable) = fs::read_link(dir.join("exe")) else {
                continue;
            };
            if !executable.ends_with("WebKitWebProcess") {
                continue;
            }
            let Ok(process_env) = fs::read(dir.join("environ")) else {
                continue;
            };
            if !process_env
                .split(|byte| *byte == 0)
                .any(|entry| entry == profile.as_bytes())
            {
                continue;
            }
            let mut evidence = format!(
                "PID {} ({})\n",
                entry.file_name().to_string_lossy(),
                executable.display()
            );
            for entry in process_env.split(|byte| *byte == 0).filter(|entry| {
                entry.starts_with(b"GST_PLUGIN_") || entry.starts_with(b"GST_REGISTRY")
            }) {
                evidence.push_str(&String::from_utf8_lossy(entry));
                evidence.push('\n');
            }
            if matches!(self, Self::AppImage(_)) {
                record_masked_mounts(&dir, &mut evidence)?;
            }
            for path in mappings
                .lines()
                .filter_map(|line| line.splitn(6, ' ').nth(5))
                .map(str::trim)
            {
                if path.contains("/gstreamer-1.0/")
                    || path.contains("libwebkit2gtk")
                    || path.contains("libgstreamer-1.0.so")
                {
                    let expected = match self {
                        Self::AppImage(appdir) => Path::new(path).starts_with(appdir),
                        Self::Deb => Path::new(path).starts_with("/usr/lib"),
                    };
                    if !expected {
                        return Err(format!("Webview mapped an unexpected library: {path}").into());
                    }
                    maps.insert(path.to_owned());
                }
            }
            maps.insert(evidence);
        }
        Ok(maps)
    }
}
fn record_masked_mounts(dir: &Path, evidence: &mut String) -> Result<()> {
    let mut masked_mounts = BTreeSet::new();
    for line in fs::read_to_string(dir.join("mountinfo"))?.lines() {
        if line.contains(" - tmpfs ") {
            if let Some(mount) = line.split_whitespace().nth(4) {
                masked_mounts.insert(PathBuf::from(mount));
            }
        }
    }
    for host in host_plugin_dirs()? {
        if !masked_mounts.contains(&host) {
            return Err(format!("Host plugins visible to webview: {}", host.display()).into());
        }
        evidence.push_str(&format!("Masked {} with tmpfs\n", host.display()));
    }
    Ok(())
}
