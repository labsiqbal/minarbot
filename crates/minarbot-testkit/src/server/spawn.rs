//! Starting a test server process and waiting until it serves.

use super::{engines, ServerConfig, TestRoot, HARNESS_CANARY, STARTUP_WAIT, WAIT};
use crate::{Error, Result};
use reqwest::{redirect::Policy, Client};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::time::{sleep, Instant};
use uuid::Uuid;

pub(super) struct Process {
    pub(super) child: Child,
    pub(super) origin: String,
    pub(super) client: Client,
    pub(super) stdout: PathBuf,
    pub(super) stderr: PathBuf,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) async fn spawn(root: &TestRoot, config: &ServerConfig) -> Result<Process> {
    let database = root.database();
    let input = config.to_json(&database)?;
    if let Some(parent) = database.parent() {
        fs::create_dir_all(parent)?;
    }
    let tls = input.get("tls").is_some_and(|value| !value.is_null());
    let scheme = if tls { "https://" } else { "http://" };
    let mut client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(WAIT);
    if tls {
        let cert = input["tls"]["cert"]
            .as_str()
            .ok_or("missing TLS certificate")?;
        client = client.add_root_certificate(reqwest::Certificate::from_pem(cert.as_bytes())?);
    }
    let client = client.build()?;
    let run = Uuid::new_v4();
    let logs = root.dir("logs")?;
    let config_path = logs.join(format!("{run}.json"));
    fs::write(&config_path, serde_json::to_vec(&input)?)?;
    let stdin = File::open(&config_path)?;
    fs::remove_file(&config_path)?;
    let stdout = logs.join(format!("{run}.stdout"));
    let stderr = logs.join(format!("{run}.stderr"));
    let home = root.dir("home")?;
    let mut command = Command::new(super::server_binary(config.binary.as_deref())?);
    command
        .arg("--test-config")
        .env_clear()
        .env("MINARBOT_TEST_SERVER", "rust")
        .env("MINARBOT_TEST_PARENT", std::process::id().to_string())
        .env("MINARBOT_HARNESS_CANARY", HARNESS_CANARY)
        .env("PATH", config.path(root.path())?)
        .env("HOME", &home)
        .env("TMPDIR", root.dir("tmp")?)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("LANG", "C.UTF-8");
    for (name, value) in &config.environment {
        command.env(name, value);
    }
    command
        .current_dir(root.path())
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::from(File::create(&stdout)?))
        .stderr(Stdio::from(File::create(&stderr)?));
    #[cfg(target_os = "linux")]
    let gate = match &config.read_gate {
        Some(gate) => Some((gate, gate.prepare(&mut command)?)),
        None => None,
    };
    let child = command.spawn()?;
    #[cfg(target_os = "linux")]
    if let Some((gate, sockets)) = gate {
        gate.attach(sockets)?;
    }
    let mut process = Process {
        child,
        origin: String::new(),
        client,
        stdout,
        stderr,
    };
    let deadline = Instant::now() + STARTUP_WAIT;
    loop {
        if let Some(status) = process.child.try_wait()? {
            return Err(startup_error(
                format!("Minarbot exited during startup ({status})"),
                &process,
            ));
        }
        let output = tail(&process.stdout, 64 * 1024)?;
        if let Some(origin) = output.lines().find_map(|line| {
            line.strip_prefix("Minarbot: ")
                .map(str::trim)
                .filter(|value| value.starts_with(scheme))
        }) {
            let address: SocketAddrV4 = origin
                .strip_prefix(scheme)
                .ok_or("unexpected origin scheme")?
                .parse()?;
            if *address.ip() != Ipv4Addr::LOCALHOST || address.port() == 0 {
                return Err(startup_error(
                    "server did not bind an IPv4 loopback port".into(),
                    &process,
                ));
            }
            process.origin = origin.to_owned();
            engines::open_providers(&process, root.path(), config).await?;
            return Ok(process);
        }
        if Instant::now() > deadline {
            return Err(startup_error(
                format!("readiness timed out after {}s", STARTUP_WAIT.as_secs()),
                &process,
            ));
        }
        sleep(Duration::from_millis(20)).await;
    }
}

pub(super) fn tail(path: &Path, limit: u64) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(limit)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn startup_error(reason: String, process: &Process) -> Error {
    let out = tail(&process.stdout, 8192).unwrap_or_default();
    let err = tail(&process.stderr, 8192).unwrap_or_default();
    format!(
        "Minarbot startup failed: {reason}\nstdout tail:\n{}\nstderr tail:\n{}",
        out.trim_end(),
        err.trim_end()
    )
    .into()
}
