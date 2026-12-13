use super::{error, machines, Result};
use crate::{files::text, web::Failure, AppState};
use axum::{extract::Request, http::Method, response::Response, Router};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::Mutex as AsyncMutex,
};

const INSTALLER: &[u8] = include_bytes!("../../../../scripts/install.sh");
const PROBE: &str = "LC_ALL=C true";
const PREFLIGHT: &str = "[ \"$(uname -s)\" = Linux ] || exit 30; command -v curl >/dev/null || exit 31; command -v python3 >/dev/null || exit 32; command -v openssl >/dev/null || exit 33; command -v systemctl >/dev/null || exit 35";
const DISCOVER: &str = r#"sh -c 'printf "%s\n" "$(hostname -I 2>/dev/null || :)"; tailscale status --json 2>/dev/null || printf "{}"'"#;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Machines {
    install: AsyncMutex<()>,
    jobs: Mutex<HashMap<String, (Instant, Value)>>,
    tunnels: AsyncMutex<HashMap<String, Tunnel>>,
    active: Mutex<HashMap<String, (&'static str, String)>>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Route {
    pub id: String,
    target: String,
    #[serde(default)]
    ssh_port: Option<u16>,
    pub port: u16,
    pub reverse: u16,
    pub advertised: String,
    pub lan: Vec<std::net::IpAddr>,
    pub tailscale: Option<String>,
}

impl Route {
    pub fn storage_origin(&self) -> String {
        format!("https://{}.ssh.invalid", self.id)
    }
    pub fn return_origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.reverse)
    }
}

struct PrivateDir(PathBuf);
impl PrivateDir {
    fn new() -> Result<Self> {
        // OpenSSH control sockets have a short pathname limit.
        let path =
            Path::new("/tmp").join(format!("minarbot-ssh-{}", uuid::Uuid::new_v4().simple()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| Failure::storage())?;
        Ok(Self(path))
    }
}
impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn target(value: &str) -> Result<&str> {
    let valid = |part: &str| {
        !part.starts_with('-')
            && !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let (user, host) = value
        .rsplit_once('@')
        .map_or((None, value), |(user, host)| (Some(user), host));
    if value.len() > 253
        || user.is_some_and(|user| !valid(user))
        || !(valid(host) || host.parse::<std::net::Ipv6Addr>().is_ok())
    {
        return Err(error(400, "Enter an SSH alias or user@host."));
    }
    Ok(value)
}

fn pin_path(state: &AppState, target: &str, port: Option<u16>) -> Result<PathBuf> {
    let dir = state
        .config
        .database
        .parent()
        .ok_or_else(Failure::storage)?
        .join("ssh-known-hosts");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(Failure::storage()),
    }
    Ok(dir.join(format!(
        "{:x}",
        Sha256::digest(format!("{target}:{}", port.unwrap_or_default()))
    )))
}

fn ssh(pin: &Path, port: Option<u16>) -> Command {
    let mut command = Command::new("ssh");
    command.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "FingerprintHash=sha256",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "UpdateHostKeys=no",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ControlPersist=no",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "RemoteCommand=none",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "ConnectTimeout=8",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=2",
    ]);
    if pin.is_file() {
        command
            .args([
                "-o",
                "GlobalKnownHostsFile=/dev/null",
                "-o",
                "KnownHostsCommand=none",
                "-o",
                "CheckHostIP=no",
                "-o",
                "VerifyHostKeyDNS=no",
                "-o",
            ])
            .arg(format!("UserKnownHostsFile={}", pin.display()));
    }
    if let Some(port) = port {
        command.arg("-p").arg(port.to_string());
    }
    command.env("LC_ALL", "C");
    command
}

fn ssh_error(output: &Output) -> Failure {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || stderr.contains("REVOKED HOST KEY")
    {
        error(
            409,
            "SSH host key changed. Verify the host in your SSH configuration.",
        )
    } else if stderr.contains("Permission denied (") {
        Failure::new(
            403,
            "ssh_authentication",
            "SSH key login failed. Check your keys and SSH agent.",
        )
    } else {
        error(
            502,
            "SSH could not connect. Check the address and SSH configuration.",
        )
    }
}

pub(super) async fn output(
    mut command: Command,
    input: &[u8],
    deadline: Duration,
) -> Result<Output> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            error(409, "The required command is missing on this machine.")
        } else {
            error(502, "Could not start the command.")
        }
    })?;
    let mut stdin = child.stdin.take().ok_or_else(Failure::storage)?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(Failure::storage)?
        .take(512 * 1024 + 1);
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(Failure::storage)?
        .take(512 * 1024 + 1);
    let operation = async {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let send = async {
            let _ = stdin.write_all(input).await;
            drop(stdin);
            Ok(())
        };
        let (status, _, _, _) = tokio::try_join!(
            child.wait(),
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
            send
        )?;
        Ok::<_, std::io::Error>(Output {
            status,
            stdout: out,
            stderr: err,
        })
    };
    let result = tokio::time::timeout(deadline, operation)
        .await
        .map_err(|_| error(504, "The command timed out."))?
        .map_err(|_| error(502, "Could not read the command result."))?;
    if result.stdout.len() > 512 * 1024 || result.stderr.len() > 512 * 1024 {
        return Err(error(502, "Command output exceeded its limit."));
    }
    Ok(result)
}

async fn run(
    pin: &Path,
    address: (&str, Option<u16>),
    remote: &str,
    input: &[u8],
    deadline: Duration,
) -> Result<Output> {
    let (target, port) = address;
    let mut command = ssh(pin, port);
    command.args(["--", target, remote]);
    output(command, input, deadline).await
}

pub(crate) fn fingerprint(blob: &str) -> Option<String> {
    Some(format!(
        "SHA256:{}",
        STANDARD_NO_PAD.encode(Sha256::digest(STANDARD.decode(blob).ok()?))
    ))
}

async fn trust(
    state: &AppState,
    address: (&str, Option<u16>),
    confirmed: Option<&str>,
) -> Result<(PathBuf, Option<String>)> {
    let (target, port) = address;
    let pin = pin_path(state, target, port)?;
    let mut probe = ssh(&pin, port);
    probe.args(["-v", "--", target, PROBE]);
    let result = output(probe, &[], TIMEOUT).await?;
    let stderr = String::from_utf8_lossy(&result.stderr);
    let offered = stderr
        .lines()
        .find_map(|line| line.strip_prefix("debug1: Server host key: "))
        .and_then(|line| line.split_whitespace().last())
        .filter(|v| v.starts_with("SHA256:") && v.len() == 50);
    if result.status.success() {
        if confirmed.is_some() && confirmed != offered {
            return Err(error(
                409,
                "SSH host key changed since confirmation. Check the fingerprint again.",
            ));
        }
        return Ok((pin, None));
    }
    let unknown = !pin.exists()
        && stderr
            .lines()
            .any(|line| line.starts_with("No ") && line.contains(" host key is known for "));
    if !unknown
        || stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || stderr.contains("REVOKED HOST KEY")
    {
        return Err(ssh_error(&result));
    }
    let key = offered.ok_or_else(|| ssh_error(&result))?;
    if confirmed.is_none() {
        return Ok((pin, Some(key.to_owned())));
    }
    if confirmed != Some(key) {
        return Err(error(
            409,
            "SSH host key changed since confirmation. Check the fingerprint again.",
        ));
    }
    // Capture the approved key through the alias's own connection path. Disable all credential methods until the exact key is pinned.
    let directory = PrivateDir::new()?;
    let candidate = directory.0.join("hosts");
    let mut command = Command::new("ssh");
    command
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "ControlPath=none",
            "-o",
            "PermitLocalCommand=no",
            "-o",
            "RemoteCommand=none",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "PreferredAuthentications=none",
            "-o",
            "PubkeyAuthentication=no",
            "-o",
            "PasswordAuthentication=no",
            "-o",
            "KbdInteractiveAuthentication=no",
            "-o",
            "ConnectTimeout=8",
            "-o",
            "KnownHostsCommand=none",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
        ])
        .arg(format!("UserKnownHostsFile={}", candidate.display()));
    if let Some(port) = port {
        command.arg("-p").arg(port.to_string());
    }
    command.args(["--", target, PROBE]);
    let _ = output(command, &[], TIMEOUT).await?;
    let record = fs::read_to_string(candidate)
        .map_err(|_| error(409, "Could not verify the SSH host key."))?;
    let captured = record.lines().collect::<Vec<_>>();
    if captured.len() != 1
        || captured[0]
            .split_whitespace()
            .nth(2)
            .and_then(fingerprint)
            .as_deref()
            != Some(key)
    {
        return Err(error(409, "SSH host key changed during confirmation."));
    }
    use std::io::Write;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&pin)
        .and_then(|mut file| file.write_all(record.as_bytes()))
        .map_err(|_| Failure::storage())?;
    let result = run(&pin, address, PROBE, &[], TIMEOUT).await?;
    if !result.status.success() {
        return Err(ssh_error(&result));
    }
    Ok((pin, None))
}

struct Tunnel {
    master: Child,
    relay: tokio::task::JoinHandle<()>,
    directory: PrivateDir,
}
impl Drop for Tunnel {
    fn drop(&mut self) {
        self.relay.abort();
    }
}
impl Tunnel {
    fn socket(&self) -> PathBuf {
        self.directory.0.join("peer")
    }

    async fn start(state: &AppState, route: &mut Route) -> Result<Self> {
        let pin = pin_path(state, &route.target, route.ssh_port)?;
        let directory = PrivateDir::new()?;
        let control = directory.0.join("control");
        let socket = directory.0.join("peer");
        let relay_path = directory.0.join("return");
        let relay = tokio::net::UnixListener::bind(&relay_path).map_err(|_| Failure::storage())?;
        let mut master = ssh(&pin, route.ssh_port)
            .args(["-M", "-N", "-S"])
            .arg(&control)
            .args(["--", &route.target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| error(502, "Could not start the SSH tunnel."))?;
        tokio::time::timeout(TIMEOUT, async {
            loop {
                if fs::symlink_metadata(&control).is_ok_and(|meta| meta.file_type().is_socket()) {
                    return Ok(());
                }
                if master.try_wait().map_err(|_| Failure::storage())?.is_some() {
                    return Err(error(502, "SSH tunnel closed before forwarding started."));
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(|_| error(504, "SSH tunnel did not start."))??;
        let mut command = Command::new("ssh");
        command
            .args(["-F", "/dev/null", "-S"])
            .arg(&control)
            .args(["-O", "forward", "-L"])
            .arg(format!("{}:127.0.0.1:{}", socket.display(), route.port))
            .arg("-R")
            .arg(format!(
                "127.0.0.1:{}:{}",
                route.reverse,
                relay_path.display()
            ))
            .args(["--", &route.target]);
        let result = output(command, &[], TIMEOUT).await?;
        if !result.status.success() {
            return Err(error(
                502,
                "SSH port forwarding failed. Check that the SSH server permits forwarding.",
            ));
        }
        if route.reverse == 0 {
            route.reverse = String::from_utf8_lossy(&result.stdout)
                .trim()
                .parse()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| error(502, "SSH did not allocate a return port."))?;
        }
        let state = state.clone();
        let route = Arc::new(route.clone());
        let app = Router::new().fallback(move |request: Request| {
            let state = state.clone();
            let route = route.clone();
            async move {
                relay_request(&state, &route, request)
                    .await
                    .unwrap_or_else(|e| crate::local_error(e.status, &e.message))
            }
        });
        let relay = tokio::spawn(async move {
            let _ = axum::serve(relay, app).await;
        });
        Ok(Self {
            master,
            relay,
            directory,
        })
    }
}

async fn relay_request(state: &AppState, route: &Route, request: Request) -> Result<Response> {
    if request.headers().contains_key("origin")
        || request.headers().contains_key("sec-fetch-site")
        || crate::updates::pending(state)
    {
        return Err(error(403, "SSH route is for paired machines."));
    }
    match request.uri().path() {
        "/api/environment" | "/api/pairing/redeem" | "/api/machines/reciprocal" => {
            machines::handle_route(state, request, Some(route)).await
        }
        "/api/peer/agents"
        | machines::PEER_AGENT_CREATE
        | machines::PEER_AGENT_MODELS
        | "/api/peer/unpair" => {
            machines::authorize_route(
                state,
                route,
                crate::text_header(request.headers(), "authorization"),
            )
            .await?;
            machines::handle_route(state, request, Some(route)).await
        }
        "/mcp" => {
            machines::authorize_route(
                state,
                route,
                crate::text_header(request.headers(), "authorization"),
            )
            .await?;
            crate::mcp::peer_rpc(state, request).await
        }
        path if crate::updates::transport(path) => {
            machines::authorize_route(
                state,
                route,
                crate::text_header(request.headers(), "authorization"),
            )
            .await?;
            crate::updates::local(state, request).await
        }
        _ => Err(error(404, "SSH route is for paired machines.")),
    }
}

pub(super) fn socket<'a>(
    state: &'a AppState,
    route: &'a Route,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<PathBuf>> + Send + 'a>> {
    Box::pin(async move {
        let mut tunnels = state.computer.ssh.tunnels.lock().await;
        if let Some(tunnel) = tunnels.get_mut(&route.id) {
            if tunnel
                .master
                .try_wait()
                .map_err(|_| Failure::storage())?
                .is_none()
            {
                return Ok(tunnel.socket());
            }
        }
        tunnels.remove(&route.id);
        let tunnel = Tunnel::start(state, &mut route.clone()).await?;
        let socket = tunnel.socket();
        tunnels.insert(route.id.clone(), tunnel);
        Ok(socket)
    })
}

pub(crate) async fn close(state: &AppState) {
    state.computer.ssh.tunnels.lock().await.clear();
}

pub(super) async fn forget(state: &AppState, id: &str) {
    state.computer.ssh.tunnels.lock().await.remove(id);
    if let Ok(mut active) = state.computer.ssh.active.lock() {
        active.remove(id);
    }
}

pub(super) fn selected(state: &AppState, route: &Route) -> (&'static str, String) {
    state
        .computer
        .ssh
        .active
        .lock()
        .ok()
        .and_then(|routes| routes.get(&route.id).cloned())
        .unwrap_or_else(|| ("SSH", route.target.clone()))
}

pub(super) fn select(state: &AppState, route: &Route, kind: &'static str, address: Option<&str>) {
    if let Ok(mut routes) = state.computer.ssh.active.lock() {
        routes.insert(
            route.id.clone(),
            (kind, address.unwrap_or(&route.target).to_owned()),
        );
    }
}

pub(crate) struct Install<'a> {
    pub target: &'a str,
    pub ssh_port: Option<u16>,
    pub port: u16,
    pub confirmed: Option<&'a str>,
}

pub(crate) async fn install(
    state: &AppState,
    input: Install<'_>,
    progress: impl Fn(&str),
) -> Result<Value> {
    let _guard = state.computer.ssh.install.lock().await;
    let target = target(input.target)?;
    let address = (target, input.ssh_port);
    progress("Checking SSH connection");
    let (pin, fingerprint) = trust(state, address, input.confirmed).await?;
    if let Some(fingerprint) = fingerprint {
        return Ok(json!({"status":"confirm","fingerprint":fingerprint}));
    }
    let preflight = run(&pin, address, PREFLIGHT, &[], TIMEOUT).await?;
    if !preflight.status.success() {
        return Err(install_error(&preflight));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let port = input.port;
    let local = format!("http://127.0.0.1:{port}");
    let installer = format!("sh -s -- --channel {}", state.config.channel.as_str());
    let install_command = format!("{installer} --no-open --ssh-install {id} --port {port}");
    let rollback_command = format!("{installer} --ssh-rollback {id}");
    progress("Installing signed release");
    let result = run(
        &pin,
        address,
        &install_command,
        INSTALLER,
        Duration::from_secs(750),
    )
    .await;
    // Preflight failures own no files. A transport error can arrive after the service started.
    let installed = match result {
        Ok(result) if result.status.success() => Ok(()),
        Ok(result) => Err(install_error(&result)),
        Err(error) => Err(error),
    };
    let result = async {
        installed?;
        progress("Opening SSH route");
        let mut route = Route { id: id.clone(), target: target.into(), ssh_port: input.ssh_port, port, reverse: 0, advertised: local.clone(), lan: Vec::new(), tailscale: None };
        let tunnel = Tunnel::start(state, &mut route).await?;
        let peer = machines::ssh_environment(tunnel.socket(), &local).await?;
        route.advertised = text(&peer, "origin").to_owned();
        if let Ok(discovery) = run(&pin, address, DISCOVER, &[], TIMEOUT).await {
            let raw = String::from_utf8_lossy(&discovery.stdout);
            if let Some((addresses, tailscale)) = raw.split_once('\n') {
                route.lan = addresses.split_whitespace().filter_map(|v| v.parse().ok()).filter(|ip| match ip { std::net::IpAddr::V4(ip) => ip.is_private(), std::net::IpAddr::V6(ip) => ip.is_unique_local() }).take(8).collect();
                route.tailscale = serde_json::from_str::<Value>(tailscale).ok().and_then(|v| super::tailscale::dns_name(&v)).map(|name| format!("https://{name}"));
            }
        }
        state.computer.ssh.tunnels.lock().await.insert(id.clone(), tunnel);
        progress("Pairing machine");
        let code = machines::ssh_pairing_code(state, &route, &peer).await?;
        let body = json!({"id":id,"origin":route.return_origin(),"code":code}).to_string();
        let command = format!("curl -qfsS --max-time 45 --noproxy '*' -H 'Origin: {local}' -H 'Content-Type: application/json' --data-binary @- '{local}/api/machines' >/dev/null");
        let paired = run(&pin, address, &command, body.as_bytes(), Duration::from_secs(55)).await?;
        if !paired.status.success() { return Err(error(502, "SSH pairing failed.")); }
        let machine = machines::ssh_paired(state, text(&peer, "id"))?;
        let finish = run(&pin, address, &format!("{installer} --ssh-finish {id}"), INSTALLER, TIMEOUT).await;
        let warning = (!finish.is_ok_and(|finish| finish.status.success())).then_some("Machine paired. SSH could not confirm install cleanup.");
        Ok(json!({"status":"done","machine":machine,"warning":warning}))
    }.await;
    if result.is_err() {
        progress("Rolling back install");
        let cleanup = machines::ssh_cancel(state, &id).await;
        forget(state, &id).await;
        let rollback = run(
            &pin,
            address,
            &rollback_command,
            INSTALLER,
            Duration::from_secs(30),
        )
        .await;
        if cleanup.is_err()
            || !rollback
                .is_ok_and(|output| output.status.success() || output.status.code() == Some(32))
        {
            return Err(error(
                502,
                "SSH install failed and rollback could not be confirmed.",
            ));
        }
    }
    result
}

fn install_error(result: &Output) -> Failure {
    match result.status.code() {
        Some(30) => error(409, "SSH installation requires Linux."),
        Some(31) => error(409, "The SSH host needs curl."),
        Some(32) => error(409, "The SSH host needs python3."),
        Some(33) => error(409, "The SSH host needs OpenSSL 3."),
        Some(34) => error(409, "The Minarbot port is already in use."),
        Some(35) => error(409, "The SSH host needs a systemd user service manager."),
        Some(36) => error(
            409,
            "A Minarbot installation already exists on the SSH host.",
        ),
        Some(255) => ssh_error(result),
        _ => error(
            502,
            "Could not verify and install the signed release or start the user service.",
        ),
    }
}

pub(super) async fn handle(state: &AppState, request: Request) -> Result<Response> {
    super::tailscale::owner(state, &request)?;
    if request.method() == Method::GET {
        let id = request.uri().path().rsplit('/').next().unwrap_or_default();
        let jobs = state
            .computer
            .ssh
            .jobs
            .lock()
            .map_err(|_| Failure::storage())?;
        let (_, value) = jobs
            .get(id)
            .ok_or_else(|| error(404, "SSH install was not found."))?;
        return Ok(crate::json_response(200, value.clone()));
    }
    if request.method() != Method::POST || request.uri().path() != "/api/machines/ssh" {
        return Err(error(405, "Method not allowed."));
    }
    crate::files::mutation(state, &request)?;
    let value = super::body(request, 4096).await?;
    if !crate::files::keys(&value, &["target", "fingerprint"]) {
        return Err(error(400, "Invalid SSH request."));
    }
    let target = target(text(&value, "target"))?.to_owned();
    let confirmed = value["fingerprint"].as_str().map(str::to_owned);
    let id = uuid::Uuid::new_v4().to_string();
    {
        let mut jobs = state
            .computer
            .ssh
            .jobs
            .lock()
            .map_err(|_| Failure::storage())?;
        jobs.retain(|_, (time, _)| time.elapsed() < Duration::from_secs(1800));
        if jobs.len() >= 32 || jobs.values().any(|(_, value)| value["status"] == "working") {
            return Err(error(
                409,
                "An SSH install is already running or too many were requested.",
            ));
        }
        jobs.insert(
            id.clone(),
            (
                Instant::now(),
                json!({"status":"working","step":"Checking SSH connection"}),
            ),
        );
    }
    let job = id.clone();
    let state = state.clone();
    tokio::spawn(async move {
        let save = |value| {
            if let Ok(mut jobs) = state.computer.ssh.jobs.lock() {
                jobs.insert(job.clone(), (Instant::now(), value));
            }
        };
        let port = state
            .config
            .computer
            .machines
            .as_ref()
            .and_then(|m| m.test_ssh_port)
            .unwrap_or_else(|| state.config.channel.default_port());
        let result = install(
            &state,
            Install {
                target: &target,
                ssh_port: None,
                port,
                confirmed: confirmed.as_deref(),
            },
            |step| save(json!({"status":"working","step":step})),
        )
        .await;
        save(result.unwrap_or_else(|e| json!({"status":"failed","error":e.message})));
    });
    Ok(crate::json_response(202, json!({"id":id})))
}
