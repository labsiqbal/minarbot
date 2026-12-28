use super::*;
use crate::sync::Mutex;
use std::{
    collections::VecDeque,
    sync::{Arc, MutexGuard},
    time::Duration,
};
use tokio::{net::TcpStream, process::Child};

/// Dev servers outlive their turn, so forgotten ones pile up. The caps leave
/// room for an agent serving a preview in each of many conversations.
const MAX_PER_AGENT: usize = 16;
const MAX_GLOBAL: usize = 64;
const LOG_CAP_BYTES: usize = 65_536;

struct ManagedServer {
    agent: String,
    name: String,
    command: String,
    cwd: String,
    pid: u32,
    port: Option<u16>,
    child: Child,
    logs: Arc<Mutex<VecDeque<u8>>>,
    readers: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for ManagedServer {
    fn drop(&mut self) {
        self.readers.iter().for_each(tokio::task::JoinHandle::abort);
        kill(&mut self.child, self.pid);
        let _ = self.child.try_wait();
    }
}

#[derive(Default)]
struct Inner(Vec<ManagedServer>);

impl Drop for Inner {
    fn drop(&mut self) {
        stop_entries_sync(&mut self.0);
    }
}

/// Process-group-tracked registry of persistent per-agent workspace dev servers.
#[derive(Clone, Default)]
pub struct DevServers(Arc<Mutex<Inner>>);

impl DevServers {
    pub fn stop_all(&self) {
        {
            let mut g = self.0.lock();
            let mut list = std::mem::take(&mut g.0);
            drop(g);
            stop_entries_sync(&mut list);
        }
    }

    /// Stops every server from a task, for callers on the async workers:
    /// waiting for them to exit must not hold up the worker.
    pub fn stop_all_later(&self) {
        let list = std::mem::take(&mut self.0.lock().0);
        if list.is_empty() {
            return;
        }
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(crate::supervisor::spawn_on(
                &runtime,
                "dev server stop",
                terminate_entries(list),
            )),
            Err(_) => stop_entries_sync(&mut { list }),
        }
    }

    /// The loopback ports of the agent's running dev servers, which its
    /// Browser panel tabs may open.
    pub fn ports(&self, agent: &str) -> Vec<u16> {
        self.0
            .lock()
            .0
            .iter_mut()
            .filter(|e| e.agent == agent)
            .filter_map(|e| matches!(e.child.try_wait(), Ok(None)).then_some(e.port)?)
            .collect()
    }

    #[allow(dead_code)]
    pub fn stop_for_agent(&self, agent: &str) {
        {
            let mut g = self.0.lock();
            let mut list = take_matching(&mut g.0, |e| e.agent == agent);
            drop(g);
            stop_entries_sync(&mut list);
        }
    }
}

fn lock_reg(state: &AppState) -> MutexGuard<'_, Inner> {
    state.turns.dev_servers.0.lock()
}

#[cfg(unix)]
fn signal_group(pid: u32, sig: rustix::process::Signal) {
    let raw = i32::try_from(pid).ok().filter(|&p| p > 1);
    if let Some(pgid) = raw.and_then(rustix::process::Pid::from_raw) {
        let _ = rustix::process::kill_process_group(pgid, sig);
        let _ = rustix::process::kill_process(pgid, sig);
    }
}

/// Kills a dev server and its process group. A guard is asked to end its
/// tree instead, since killing the guard would leave the tree running.
fn kill(child: &mut Child, pid: u32) {
    if crate::process_guard::guarded() {
        crate::process_guard::stop(child);
        return;
    }
    #[cfg(unix)]
    signal_group(pid, rustix::process::Signal::KILL);
    let _ = child.start_kill();
}

fn stop_entries_sync(entries: &mut Vec<ManagedServer>) {
    let mut alive = false;
    for e in entries.iter_mut() {
        if matches!(e.child.try_wait(), Ok(None)) {
            alive = true;
            #[cfg(unix)]
            signal_group(e.pid, rustix::process::Signal::TERM);
        }
    }
    if alive {
        std::thread::sleep(Duration::from_millis(50));
    }
    entries.clear();
}

async fn terminate_entries(mut list: Vec<ManagedServer>) {
    for e in &mut list {
        if matches!(e.child.try_wait(), Ok(None)) {
            #[cfg(unix)]
            signal_group(e.pid, rustix::process::Signal::TERM);
        }
    }
    let end = tokio::time::Instant::now() + Duration::from_millis(800);
    while !list.is_empty() && tokio::time::Instant::now() < end {
        if !list
            .iter_mut()
            .any(|e| matches!(e.child.try_wait(), Ok(None)))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    for mut e in list {
        kill(&mut e.child, e.pid);
        let _ = tokio::time::timeout(Duration::from_millis(200), e.child.wait()).await;
    }
}

fn take_matching(
    list: &mut Vec<ManagedServer>,
    mut pred: impl FnMut(&ManagedServer) -> bool,
) -> Vec<ManagedServer> {
    let mut out = Vec::new();
    while let Some(i) = list.iter().position(&mut pred) {
        out.push(list.remove(i));
    }
    out
}

fn prune_exited(list: &mut Vec<ManagedServer>) {
    list.retain_mut(|e| matches!(e.child.try_wait(), Ok(None)));
}

fn valid_handle(raw: &str) -> bool {
    let mut b = raw.bytes();
    b.next().is_some_and(|c| {
        raw.len() <= 48
            && (c.is_ascii_lowercase() || c.is_ascii_digit())
            && b.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == b'-' || x == b'_')
    })
}

async fn probe_port(port: u16, ms: u64) -> bool {
    let ok = |f| matches!(f, Ok(Ok(_)));
    if ok(tokio::time::timeout(
        Duration::from_millis(ms.max(10)),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await)
    {
        return true;
    }
    ok(tokio::time::timeout(Duration::from_millis(25), TcpStream::connect(("::1", port))).await)
}

async fn port_ready(port: Option<u16>) -> bool {
    match port {
        Some(p) => probe_port(p, 50).await,
        None => true,
    }
}

fn server_url(port: Option<u16>) -> Value {
    port.map_or(Value::Null, |p| json!(format!("http://localhost:{p}")))
}

fn opt_u64(args: &Value, key: &str, min: i64, max: i64) -> Result<Option<u64>> {
    match args.get(key) {
        None => Ok(None),
        Some(v) if integer(v, min, max) => Ok(v.as_u64()),
        Some(_) => Err(error(400, "Invalid dev_server numeric parameter.")),
    }
}

struct ParsedArgs {
    name: Option<String>,
    port: Option<u16>,
    wait_ms: u64,
    tail: usize,
}

const K: &[&str] = &[
    "action",
    "name",
    "command",
    "cwd",
    "port",
    "waitMs",
    "tailLines",
];

pub async fn run(state: &AppState, turn: &Value, call: &Value, args: Value) -> Result<Value> {
    if !cfg!(unix) {
        return Err(error(503, "Workspace dev servers unavailable."));
    }
    if !closed(&args, K) {
        return Err(error(400, "Invalid dev_server arguments."));
    }
    let action = args["action"]
        .as_str()
        .filter(|a| matches!(*a, "start" | "status" | "logs" | "stop"))
        .ok_or_else(|| error(400, "Invalid dev_server action."))?;
    let name = match args.get("name") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .filter(|s| valid_handle(s))
                .ok_or_else(|| error(400, "Invalid dev_server name."))?
                .to_owned(),
        ),
    };
    let port = opt_u64(&args, "port", 1024, 65535)?.map(|p| p as u16);
    if port.is_some() && port == url::Url::parse(&state.origin).ok().and_then(|u| u.port()) {
        return Err(error(403, "Port is reserved by Minarbot."));
    }
    let wait_ms = opt_u64(&args, "waitMs", 0, 30_000)?.unwrap_or(8_000);
    let tail = opt_u64(&args, "tailLines", 1, 400)?.unwrap_or(80) as usize;
    let parsed = ParsedArgs {
        name,
        port,
        wait_ms,
        tail,
    };

    let (binding, ro_worker) = {
        let g = state.database.lock().map_err(|_| Failure::storage())?;
        if crate::data::agents::isolation::get(&g.connection, string(turn, "agent"))?
            == crate::data::agents::isolation::SANDBOXED
        {
            return Err(error(
                403,
                if cfg!(target_os = "macos") {
                    "Sandboxed agents on macOS cannot run dev_server (which runs outside the sandbox) or bind local network ports. Switch the agent to Personal to run local dev servers."
                } else {
                    "Sandboxed agents run servers inside their sandbox, where only they reach them; dev_server is for Personal agents."
                },
            ));
        }
        let b = tools::workspace(state, &g.connection, turn)?
            .ok_or_else(|| error(403, "Workspace access is not granted."))?;
        let ro = crate::swarm::is_worker_read_only(&g.connection, string(turn, "id"))?;
        (b, ro)
    };
    if ro_worker || !binding.write {
        return Err(error(403, "Workspace write permission required."));
    }

    let agent = string(turn, "agent").to_owned();
    if action == "start" {
        return run_start(state, turn, call, &args, &binding, &agent, parsed).await;
    }
    let result = match action {
        "status" => run_status(state, &agent).await?,
        "logs" => run_logs(state, &agent, &parsed).await?,
        _ => run_stop(state, &agent, &parsed).await?,
    };
    let g = state.database.lock().map_err(|_| Failure::storage())?;
    tools::journal(&g.connection, turn, call, &result)?;
    Ok(result)
}

async fn run_start(
    state: &AppState,
    turn: &Value,
    call: &Value,
    args: &Value,
    binding: &crate::config::WorkspaceConfig,
    agent: &str,
    p: ParsedArgs,
) -> Result<Value> {
    if p.name.as_deref() == Some("all") {
        return Err(error(400, "Dev server name 'all' is reserved for stop."));
    }
    let cmd_str = args["command"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0') && s.encode_utf16().count() <= 8000)
        .ok_or_else(|| error(400, "Invalid dev_server command."))?;
    let cwd = match args.get("cwd") {
        None => "",
        Some(v) => v
            .as_str()
            .ok_or_else(|| error(400, "Invalid dev_server cwd."))?,
    };
    let (actual_cwd, _pin) = super::shell::validate_workspace_cwd(
        binding,
        cwd,
        "Invalid dev_server workspace cwd.",
        "Dev server cwd must stay inside the workspace.",
    )?;
    let handle = p
        .name
        .unwrap_or_else(|| p.port.map_or("dev".into(), |n| format!("port-{n}")));

    {
        let g = state.database.lock().map_err(|_| Failure::storage())?;
        let unc = json!({"uncertain": true, "error": "Dev server result unconfirmed."});
        tools::journal(&g.connection, turn, call, &unc)?;
    }

    let result = match crate::harness::approve_machine(
        state,
        string(turn, "id"),
        cmd_str,
        "Start workspace dev server?",
        args,
    )
    .await?
    {
        crate::harness::ApprovalOutcome::DeclinedByOwner => {
            json!({"error": "Dev server command approval denied.", "uncertain": true})
        }
        crate::harness::ApprovalOutcome::BlockedByRule(reason) => {
            json!({"error": format!("Blocked by Minarbot rule (the owner was not asked): {reason}"), "blockedByRule": true, "uncertain": false})
        }
        crate::harness::ApprovalOutcome::Allowed => {
            if pending(state) {
                return Err(error(503, "Update trial is pending."));
            }
            terminate_entries(reserve_slot(state, agent, &handle, p.port)?).await;
            let mut child = super::shell::spawn_dev_command(state, cmd_str, &actual_cwd, p.port)?;
            let pid = child.id().ok_or_else(Failure::storage)?;
            let logs = Arc::new(Mutex::new(VecDeque::with_capacity(4096)));
            let mut readers = Vec::with_capacity(2);
            if let Some(out) = child.stdout.take() {
                readers.push(super::shell::spawn_log_reader(
                    out,
                    Arc::clone(&logs),
                    LOG_CAP_BYTES,
                ));
            }
            if let Some(err) = child.stderr.take() {
                readers.push(super::shell::spawn_log_reader(
                    err,
                    Arc::clone(&logs),
                    LOG_CAP_BYTES,
                ));
            }
            let (exited, ready) = wait_startup(&mut child, p.port, p.wait_ms).await;
            let log_tail = super::shell::tail_logs(&logs, p.tail);
            let entry = ManagedServer {
                agent: agent.to_owned(),
                name: handle.clone(),
                command: cmd_str.to_owned(),
                cwd: cwd.to_owned(),
                pid,
                port: p.port,
                child,
                logs,
                readers,
            };
            let (status, code) = if let Some(c) = exited {
                drop(entry);
                ("exited", json!(c))
            } else {
                if pending(state) {
                    terminate_entries(vec![entry]).await;
                    return Err(error(503, "Update trial is pending."));
                }
                let old = {
                    let mut reg = lock_reg(state);
                    prune_exited(&mut reg.0);
                    let old = take_matching(&mut reg.0, |e| same_slot(e, agent, &handle, p.port));
                    reg.0.push(entry);
                    old
                };
                terminate_entries(old).await;
                ("running", Value::Null)
            };
            let mut res = json!({"name": handle, "status": status, "exitCode": code, "pid": pid});
            res["port"] = json!(p.port);
            res["ready"] = json!(ready);
            res["url"] = server_url(p.port);
            res["logs"] = json!(log_tail);
            res
        }
    };

    let g = state.database.lock().map_err(|_| Failure::storage())?;
    let sql = "UPDATE flow_tool_calls SET result=? WHERE turn=? AND call_id=?";
    g.connection.execute(
        sql,
        params![result.to_string(), turn["id"].as_str(), call["id"].as_str()],
    )?;
    Ok(result)
}

fn same_slot(e: &ManagedServer, agent: &str, handle: &str, port: Option<u16>) -> bool {
    e.agent == agent && (e.name == handle || (port.is_some() && e.port == port))
}

fn reserve_slot(
    state: &AppState,
    agent: &str,
    handle: &str,
    port: Option<u16>,
) -> Result<Vec<ManagedServer>> {
    let mut reg = lock_reg(state);
    prune_exited(&mut reg.0);
    if port.is_some() && reg.0.iter().any(|e| e.agent != agent && e.port == port) {
        return Err(error(409, "Port is in use by another dev server."));
    }
    let replaced = take_matching(&mut reg.0, |e| same_slot(e, agent, handle, port));
    let n_agent = reg.0.iter().filter(|e| e.agent == agent).count();
    if n_agent >= MAX_PER_AGENT || reg.0.len() >= MAX_GLOBAL {
        reg.0.extend(replaced);
        return Err(error(429, "Active dev server limit reached."));
    }
    Ok(replaced)
}

async fn wait_startup(child: &mut Child, port: Option<u16>, wait_ms: u64) -> (Option<i32>, bool) {
    let (budget, step) = if port.is_some() {
        (wait_ms, 100)
    } else {
        (wait_ms.min(600), 50)
    };
    let deadline = tokio::time::Instant::now() + Duration::from_millis(budget);
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            tokio::time::sleep(Duration::from_millis(30)).await;
            return (Some(st.code().unwrap_or(-1)), false);
        }
        if let Some(p) = port {
            if probe_port(p, 80).await {
                return (None, true);
            }
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return (None, port.is_none());
        }
        tokio::time::sleep((deadline - now).min(Duration::from_millis(step))).await;
    }
}

async fn run_status(state: &AppState, agent: &str) -> Result<Value> {
    let items: Vec<(Value, Option<u16>)> = {
        let mut reg = lock_reg(state);
        prune_exited(&mut reg.0);
        reg.0
            .iter()
            .filter(|e| e.agent == agent)
            .map(|e| {
                let mut v = json!({"name": e.name, "status": "running", "pid": e.pid});
                v["port"] = json!(e.port);
                v["url"] = server_url(e.port);
                v["cwd"] = json!(e.cwd);
                v["command"] = json!(e.command);
                (v, e.port)
            })
            .collect()
    };
    let mut servers = Vec::with_capacity(items.len());
    for (mut item, port) in items {
        item["ready"] = json!(port_ready(port).await);
        servers.push(item);
    }
    Ok(json!({"servers": servers}))
}

fn match_entry(e: &ManagedServer, name: Option<&str>, port: Option<u16>, single: bool) -> bool {
    match (name, port) {
        (Some("all"), _) => true,
        (Some(n), _) => e.name == n,
        (None, Some(p)) => e.port == Some(p) || e.name == format!("port-{p}"),
        (None, None) => single || e.name == "dev",
    }
}

async fn run_logs(state: &AppState, agent: &str, p: &ParsedArgs) -> Result<Value> {
    let name = p.name.as_deref();
    let found = {
        let mut reg = lock_reg(state);
        prune_exited(&mut reg.0);
        let single = reg.0.iter().filter(|e| e.agent == agent).count() == 1;
        let hit = reg.0.iter().find(|e| {
            e.agent == agent && name != Some("all") && match_entry(e, name, p.port, single)
        });
        hit.map(|e| {
            (
                e.name.clone(),
                e.pid,
                e.port,
                super::shell::tail_logs(&e.logs, p.tail),
            )
        })
    };
    let Some((found_name, pid, found_port, logs)) = found else {
        return Err(error(404, "Dev server not found."));
    };
    let mut res = json!({"name": found_name, "status": "running", "pid": pid, "port": found_port});
    res["ready"] = json!(port_ready(found_port).await);
    res["url"] = server_url(found_port);
    res["logs"] = json!(logs);
    Ok(res)
}

async fn run_stop(state: &AppState, agent: &str, p: &ParsedArgs) -> Result<Value> {
    let name = p.name.as_deref();
    let removed = {
        let mut reg = lock_reg(state);
        prune_exited(&mut reg.0);
        let count = reg.0.iter().filter(|e| e.agent == agent).count();
        let has_dev = reg.0.iter().any(|e| e.agent == agent && e.name == "dev");
        if name.is_none() && p.port.is_none() && count > 1 && !has_dev {
            return Err(error(400, "Specify dev server name or 'all' to stop."));
        }
        take_matching(&mut reg.0, |e| {
            e.agent == agent && match_entry(e, name, p.port, count <= 1)
        })
    };
    let stopped: Vec<String> = removed.iter().map(|e| e.name.clone()).collect();
    terminate_entries(removed).await;
    Ok(json!({"stopped": stopped, "status": "stopped"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn call(s: &AppState, id: &str, args: Value) -> Result<Value> {
        let t = json!({"id": "t-dev", "agent": "kira"});
        run(s, &t, &json!({"id": id}), args).await
    }

    async fn ok(s: &AppState, id: &str, args: Value) -> std::result::Result<Value, String> {
        call(s, id, args).await.map_err(|e| e.message)
    }

    /// The scheduler stops servers while an update waits; that must not
    /// block the async worker it runs on.
    #[tokio::test]
    async fn stopping_from_the_scheduler_leaves_the_worker_free() -> crate::db::Result<()> {
        let tmp = crate::sandbox::canonical_path(
            &std::env::temp_dir().join(format!("minarbot-devstop-{}", uuid::Uuid::new_v4())),
        );
        let (state, _scratch) = super::super::shell::dev_test_state(tmp.clone())?;
        let command = "trap 'echo stopped > stopped.txt; exit 0' TERM; echo READY; while true; do sleep 0.02; done";
        ok(
            &state,
            "s1",
            json!({"action": "start", "name": "loop", "command": command}),
        )
        .await?;
        state.turns.dev_servers.stop_all_later();
        // Nothing else ran on this single-threaded runtime yet: the server
        // was handed to a task, not signalled and waited for here.
        assert!(state.turns.dev_servers.0.lock().0.is_empty());
        assert!(
            !tmp.join("stopped.txt").exists(),
            "stopped before the task ran"
        );
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        while !tmp.join("stopped.txt").exists() {
            if tokio::time::Instant::now() > end {
                return Err("the server was never stopped".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(())
    }

    /// A dev server listens on this machine's network: a Sandboxed agent's
    /// call starts nothing.
    #[tokio::test]
    async fn a_sandboxed_agent_starts_no_dev_server() -> crate::db::Result<()> {
        let tmp = std::env::temp_dir().join(format!("minarbot-devsbx-{}", uuid::Uuid::new_v4()));
        let (state, _scratch) = super::super::shell::dev_test_state(tmp.clone())?;
        {
            let db = state.database.lock().map_err(|_| "database")?;
            crate::data::agents::isolation::save(&db.connection, "kira", "sandboxed")
                .map_err(|e| e.message)?;
        }
        let start = json!({"action": "start", "command": "touch started.txt"});
        assert_eq!(
            call(&state, "c0", start).await.err().map(|e| e.status),
            Some(403)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!tmp.join("started.txt").exists());
        assert!(state.turns.dev_servers.ports("kira").is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[tokio::test]
    async fn dev_server_lifecycle_and_drop_cleanup() -> crate::db::Result<()> {
        let free = || {
            Ok::<_, std::io::Error>(
                std::net::TcpListener::bind(("127.0.0.1", 0))?
                    .local_addr()?
                    .port(),
            )
        };
        let (port, dp) = (free()?, free()?);
        let tmp = crate::sandbox::canonical_path(
            &std::env::temp_dir().join(format!("minarbot-devsrv-{}", uuid::Uuid::new_v4())),
        );
        let (state, _scratch) = super::super::shell::dev_test_state(tmp.clone())?;
        std::fs::write(tmp.join("hello.txt"), "MINARBOT_DEV_SERVER_OK")?;

        let bad = json!({"action": "start", "command": "sleep 5", "port": 49151});
        assert_eq!(
            call(&state, "c0", bad).await.err().map(|e| e.status),
            Some(403)
        );

        let cmd =
            format!("echo READY_MARKER && exec python3 -m http.server {port} --bind 127.0.0.1");
        let a1 = json!({"action": "start", "name": "web", "command": cmd, "port": port});
        let started = ok(&state, "c1", a1).await?;
        assert_eq!(
            (&started["status"], &started["ready"]),
            (&json!("running"), &json!(true))
        );
        assert_eq!(started["url"], format!("http://localhost:{port}"));

        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        let req = b"GET /hello.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
        stream.write_all(req).await?;
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await?;
        assert!(String::from_utf8_lossy(&resp).contains("MINARBOT_DEV_SERVER_OK"));

        let logs = ok(&state, "c2", json!({"action": "logs", "name": "web"})).await?;
        assert!(logs["logs"].as_str().unwrap_or("").contains("READY_MARKER"));
        let st = ok(&state, "c3", json!({"action": "status"})).await?;
        assert_eq!(st["servers"].as_array().map(Vec::len), Some(1));
        let stp = ok(&state, "c4", json!({"action": "stop", "name": "web"})).await?;
        assert_eq!(stp["stopped"], json!(["web"]));
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());

        let cmd2 = format!("python3 -m http.server {dp} --bind 127.0.0.1");
        let a5 = json!({"action": "start", "command": cmd2, "port": dp});
        let sub = ok(&state, "c5", a5).await?;
        let pid = sub["pid"].as_u64().unwrap_or(0) as i32;
        drop(state);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!crate::platform::process_alive(pid));
        assert!(TcpStream::connect(("127.0.0.1", dp)).await.is_err());
        let _ = std::fs::remove_dir_all(&tmp);
        Ok(())
    }
}
