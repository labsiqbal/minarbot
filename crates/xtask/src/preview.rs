//! `cargo xtask preview`: run this checkout as a second Minarbot on this
//! machine, beside the installed one, to try a branch without a release.
//!
//! The preview has its own port, data directory and systemd user unit. A
//! preview on another port (`--port`) is a separate one with its own data and
//! unit, so it runs beside the first. Its runtime is staged outside the
//! checkout, so later builds or a removed worktree leave the running preview
//! alone. No lint, test or signing gate
//! runs: releases keep those.

use super::*;
use crate::leptos;
use std::time::{Duration, Instant};

const DEFAULT_PORT: u16 = 4327;
const USAGE: &str =
    "cargo xtask preview [--port <port>] [--local] [--web-only | --server-only | --stop]";
const NAME: &str = "minarbot-preview";

struct Paths {
    base: PathBuf,
    runtime: PathBuf,
    data: PathBuf,
    unit: PathBuf,
    /// The systemd user unit's name.
    name: String,
}

impl Paths {
    /// The preview on `port`: `minarbot-preview` on the default port,
    /// `minarbot-preview-<port>` on any other.
    fn new(home: &Path, port: u16) -> Self {
        let stem = if port == DEFAULT_PORT {
            NAME.to_owned()
        } else {
            format!("{NAME}-{port}")
        };
        let base = home.join(".local/share").join(&stem);
        let name = format!("{stem}.service");
        Self {
            runtime: base.join("runtime"),
            data: base.join("data"),
            unit: home.join(".config/systemd/user").join(&name),
            base,
            name,
        }
    }
}

pub fn command(root: &Path, args: &[String]) -> Result<()> {
    let options = options(
        args,
        &["--stop", "--web-only", "--server-only", "--local"],
        &["--port"],
    )
    .map_err(|error| format!("{error}. Usage: {USAGE}"))?;
    let web_only = options.contains_key("--web-only");
    let server_only = options.contains_key("--server-only");
    if web_only && server_only || (web_only || server_only) && options.contains_key("--stop") {
        return Err(USAGE.into());
    }
    let port = match options.get("--port") {
        Some(value) => value
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or("--port must be 1..65535")?,
        None => DEFAULT_PORT,
    };
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?);
    let paths = Paths::new(&home, port);
    if options.contains_key("--stop") {
        systemctl(&["disable", "--now", &paths.name])?;
        println!(
            "Stopped the preview on port {port}. Data stays in {}.",
            paths.data.display()
        );
        return Ok(());
    }
    build(root, web_only, server_only)?;
    let tailnet = if options.contains_key("--local") {
        None
    } else {
        tailnet_origin(port)
    };
    install(root, &paths, port, tailnet.as_deref())?;
    wait_ready(port, &paths.name)?;
    println!(
        "Preview of {} is running.",
        git(root, &["rev-parse", "--short", "HEAD"])?
    );
    println!("  Local:   http://127.0.0.1:{port}");
    if let Some(origin) = &tailnet {
        println!("  Tailnet: {origin}");
    }
    println!("  Data:    {}", paths.data.display());
    println!("  Logs:    journalctl --user -u {} -f", paths.name);
    Ok(())
}

fn build(root: &Path, web_only: bool, server_only: bool) -> Result<()> {
    // Previews favour build speed: the dev web client and an incremental,
    // lightly optimized server. Releases build both fully optimized.
    if web_only && !root.join("target/preview/minarbot-server").is_file() {
        return Err("Run a full preview in this checkout first to build its server.".into());
    }
    if server_only {
        leptos::require_build(&root.join("app"))?;
        println!("Reusing the web client in app/dist.");
    } else {
        leptos::build_dev(root)?;
    }
    if web_only {
        println!("Reusing the server in target/preview.");
        return Ok(());
    }
    // Pin the target directory: staging reads root/target/preview.
    run(Command::new("cargo")
        .current_dir(root)
        .env("CARGO_TARGET_DIR", root.join("target"))
        .args([
            "build",
            "--locked",
            "--profile",
            "preview",
            "-p",
            "minarbot-server",
        ]))
}

fn install(root: &Path, paths: &Paths, port: u16, tailnet: Option<&str>) -> Result<()> {
    files::mkdir(&paths.base)?;
    files::mkdir(&paths.data)?;
    let stage = private_stage(".runtime-", &paths.base)?;
    release::stage_runtime(&root.join("app"), stage.path())?;
    let bin = stage.path().join("bin");
    files::mkdir(&bin)?;
    copy(
        &root.join("target/preview/minarbot-server"),
        &bin.join("minarbot-server"),
    )?;
    // The server reads dist next to its bin directory; swap only while stopped.
    // Fails harmlessly on the first run, before the unit exists.
    output(Command::new("systemctl").args(["--user", "stop", &paths.name])).ok();
    if paths.runtime.symlink_metadata().is_ok() {
        fs::remove_dir_all(&paths.runtime)?;
    }
    fs::rename(stage.keep(), &paths.runtime)?;
    fs::set_permissions(&paths.runtime, fs::Permissions::from_mode(0o755))?;
    if let Some(parent) = paths.unit.parent() {
        fs::create_dir_all(parent)?;
    }
    durable(&paths.unit, unit(paths, port, tailnet).as_bytes(), 0o644)?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", &paths.name])?;
    systemctl(&["restart", &paths.name])
}

fn unit(paths: &Paths, port: u16, tailnet: Option<&str>) -> String {
    let mut unit = format!(
        "[Unit]\n\
         Description=Minarbot preview (cargo xtask preview)\n\
         \n\
         [Service]\n\
         ExecStart={}\n\
         Environment=PORT={port}\n\
         Environment=\"MINARBOT_DATA_DIR={}\"\n",
        paths.runtime.join("bin/minarbot-server").display(),
        paths.data.display(),
    );
    if let Some(origin) = tailnet {
        unit.push_str(&format!("Environment=MINARBOT_ALLOWED_ORIGINS={origin}\n"));
    }
    unit.push_str("Restart=on-failure\n\n[Install]\nWantedBy=default.target\n");
    unit
}

fn systemctl(args: &[&str]) -> Result<()> {
    run(Command::new("systemctl").arg("--user").args(args))
}

/// Serves the port over HTTPS on the tailnet and returns its origin, or
/// `None` when Tailscale is missing or refuses. Serving needs root or a
/// Tailscale operator, so a refused call is retried with `sudo -n`.
fn tailnet_origin(port: u16) -> Option<String> {
    let status = output(Command::new("tailscale").args(["status", "--json"])).ok()?;
    let status: serde_json::Value = serde_json::from_str(&status).ok()?;
    let name = status["Self"]["DNSName"].as_str()?.trim_end_matches('.');
    if name.is_empty() {
        return None;
    }
    let origin = format!("https://{name}:{port}");
    let target = format!("http://127.0.0.1:{port}");
    let served = output(Command::new("tailscale").args(["serve", "status", "--json"]))
        .ok()
        .and_then(|config| serde_json::from_str::<serde_json::Value>(&config).ok())
        .is_some_and(|config| {
            config["Web"][format!("{name}:{port}")]["Handlers"]["/"]["Proxy"] == target.as_str()
        });
    if served {
        return Some(origin);
    }
    let serve = ["serve", "--bg", &format!("--https={port}"), &target];
    let result = output(Command::new("tailscale").args(serve))
        .or_else(|_| output(Command::new("sudo").args(["-n", "tailscale"]).args(serve)));
    match result {
        Ok(_) => Some(origin),
        Err(error) => {
            eprintln!(
                "Tailscale did not serve the preview ({error}). Run once: sudo tailscale serve --bg --https={port} {target}"
            );
            None
        }
    }
}

fn wait_ready(port: u16, name: &str) -> Result<()> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60) {
        if client
            .get(format!("http://127.0.0.1:{port}/"))
            .send()
            .is_ok_and(|response| response.status().is_success())
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(
        format!("The preview did not answer on port {port}. See journalctl --user -u {name}.")
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> Paths {
        Paths::new(Path::new("/home/me"), DEFAULT_PORT)
    }

    #[test]
    fn partial_previews_require_a_matching_existing_build() -> Result<()> {
        let root = tempfile::tempdir()?;
        assert!(build(root.path(), true, false).is_err());
        assert!(build(root.path(), false, true).is_err());
        for flags in [
            ["--web-only", "--server-only"],
            ["--web-only", "--stop"],
            ["--server-only", "--stop"],
        ] {
            assert!(command(root.path(), &flags.map(str::to_owned)).is_err());
        }
        Ok(())
    }

    #[test]
    fn a_preview_on_another_port_has_its_own_data_and_unit() -> Result<()> {
        let first = paths();
        let second = Paths::new(Path::new("/home/me"), 4400);
        assert_eq!(
            first.data,
            Path::new("/home/me/.local/share/minarbot-preview/data")
        );
        assert_eq!(first.name, "minarbot-preview.service");
        assert_eq!(
            second.base,
            Path::new("/home/me/.local/share/minarbot-preview-4400")
        );
        assert_eq!(
            second.data,
            Path::new("/home/me/.local/share/minarbot-preview-4400/data")
        );
        assert_eq!(
            second.unit,
            Path::new("/home/me/.config/systemd/user/minarbot-preview-4400.service")
        );
        assert_eq!(second.name, "minarbot-preview-4400.service");
        Ok(())
    }

    #[test]
    fn unit_runs_the_staged_server_on_its_own_port_and_data() -> Result<()> {
        let text = unit(&paths(), 4400, Some("https://box.example.ts.net:4400"));
        for line in [
            "ExecStart=/home/me/.local/share/minarbot-preview/runtime/bin/minarbot-server",
            "Environment=PORT=4400",
            "Environment=\"MINARBOT_DATA_DIR=/home/me/.local/share/minarbot-preview/data\"",
            "Environment=MINARBOT_ALLOWED_ORIGINS=https://box.example.ts.net:4400",
            "WantedBy=default.target",
        ] {
            if !text.lines().any(|candidate| candidate == line) {
                return Err(format!("missing {line:?} in:\n{text}").into());
            }
        }
        Ok(())
    }

    #[test]
    fn unit_without_tailnet_allows_no_extra_origin() -> Result<()> {
        let text = unit(&paths(), DEFAULT_PORT, None);
        if text.contains("MINARBOT_ALLOWED_ORIGINS") {
            return Err(format!("unexpected origin in:\n{text}").into());
        }
        Ok(())
    }
}
