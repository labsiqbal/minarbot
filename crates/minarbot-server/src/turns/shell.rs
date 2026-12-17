use super::*;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::{os::fd::AsRawFd, process::Stdio};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

static COMMAND_REQUIRING_APPROVAL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)(?:\b(?:rm|rmdir|shred|dd|mkfs|sudo|su|mount|umount|chmod|chown|kill|pkill|killall|curl|wget|ssh|scp|sftp|sendmail|mail)\b|\bgit\s+(?:push|reset|clean|restore|checkout)\b|\bnpm\s+(?:publish|unpublish|login|token)\b|\b(?:printenv|env)\b|\.(?:ssh|aws|codex)|credentials|secrets?\b)").unwrap_or_else(|_| unreachable!())
});

pub fn decide(db: &Connection, turn: &str, approval: &str, v: &Value) -> Result<Value> {
    if !closed(v, &["id", "revision", "decision"])
        || !integer(&v["revision"], 1, 9_007_199_254_740_991)
        || !["allow", "always", "deny"].contains(&string(v, "decision"))
    {
        return Err(error(400, "Invalid tool approval decision."));
    }
    let request =
        json!({"turn":turn,"approval":approval,"revision":v["revision"],"decision":v["decision"]});
    if let Some(prior) = data::receipt(
        db,
        "harness_decisions",
        string(v, "id"),
        &request,
        "Request ID already used for another approval.",
    )? {
        return Ok(prior);
    }
    let row = one(
        db,
        "SELECT * FROM harness_approvals WHERE id=? AND turn=? AND kind NOT IN('secret','form','surface')",
        [approval, turn],
    )?
    .filter(|r| r["state"] == "approval" && r["revision"] == v["revision"])
    .ok_or_else(|| {
        error(
            409,
            "Approval expired or task stopped. Ask again in a new turn.",
        )
    })?;
    if !exists(
        db,
        "SELECT 1 FROM turns WHERE id=? AND status='running'",
        [turn],
    )? {
        return Err(error(
            409,
            "Approval expired or task stopped. Ask again in a new turn.",
        ));
    }
    if v["decision"] == "always" && row["prefix"].is_null() {
        return Err(error(
            400,
            "Only literal command prefixes support Always allow.",
        ));
    }
    if row["kind"] == "email" {
        crate::connectors::mailbox::decide_draft(db, &row, v["decision"] == "allow")?;
    }
    db.execute(
        "UPDATE harness_approvals SET state='decided',decision=?,revision=revision+1 WHERE id=?",
        [string(v, "decision"), approval],
    )?;
    if v["decision"] == "always" {
        db.execute(
            "INSERT OR IGNORE INTO harness_policies VALUES (?,?,?,?)",
            params![
                row["agent"].as_str(),
                row["runtime"].as_str(),
                row["workspace"].as_str(),
                row["prefix"].as_str()
            ],
        )?;
    }
    let result = json!({"state":"decided","decision":v["decision"],"revision":row["revision"].as_i64().unwrap_or(1)+1});
    data::save_receipt(db, "harness_decisions", string(v, "id"), &request, &result)?;
    Ok(result)
}
pub(super) fn bypass_permission(state: &AppState, turn: &Value) -> Result<bool> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let turn_id = string(turn, "id");
    if crate::swarm::is_worker_read_only(db, turn_id)? {
        return Ok(false);
    }
    let profile = crate::data::agents::read(db, string(turn, "agent"))?;
    Ok(
        crate::harness::store::approval::effective_permission_mode(db, turn, &profile)?
            == crate::harness::store::approval::PermissionMode::Bypass,
    )
}

pub(super) async fn approve_dev_server(
    state: &AppState,
    turn: &Value,
    command: &str,
    args: &Value,
) -> Result<crate::harness::ApprovalOutcome> {
    if bypass_permission(state, turn)? {
        return Ok(crate::harness::ApprovalOutcome::Allowed);
    }
    crate::harness::approve_sandbox_command(
        state,
        string(turn, "id"),
        command,
        "Start workspace dev server?",
        args,
    )
    .await
}

pub(super) fn read_workspace(
    state: &AppState,
    db: &Connection,
    turn: &Value,
    name: &str,
    args: &Value,
) -> Result<Value> {
    let binding = tools::workspace(state, db, turn)?.ok_or_else(|| {
        error(
            403,
            "Workspace access is not granted for this conversation.",
        )
    })?;
    let params = args
        .as_object()
        .ok_or_else(Failure::storage)?
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string()),
            )
        })
        .collect::<Vec<_>>();
    if name == "inspect_workspace_file" {
        if !closed(args, &["path"]) {
            return Err(error(400, "Invalid workspace arguments."));
        }
        let path = field(args, "path", 2048)?;
        let (_, bytes) = crate::files::workspace::download(&binding.directory, &path)?;
        Ok(json!({
            "path": path,
            "size": bytes.len(),
            "digest": format!("{:x}", Sha256::digest(bytes))
        }))
    } else {
        crate::files::workspace::read(&binding.directory, name == "list_workspace", &params)
    }
}

pub(super) fn validate_workspace_cwd(
    binding: &crate::config::WorkspaceConfig,
    cwd: &str,
    bad_msg: &'static str,
    deny_msg: &'static str,
) -> Result<(std::path::PathBuf, std::os::fd::OwnedFd)> {
    if cwd.encode_utf16().count() > 2048
        || cwd.starts_with('/')
        || cwd.chars().any(|c| c.is_control() || c == '\\')
        || cwd.split('/').any(|p| p == "..")
    {
        return Err(error(400, bad_msg));
    }
    let actual = binding
        .directory
        .join(cwd)
        .canonicalize()
        .map_err(|_| error(403, deny_msg))?;
    let root = binding
        .directory
        .canonicalize()
        .map_err(|_| error(403, deny_msg))?;
    if !actual.starts_with(&root) {
        return Err(error(403, deny_msg));
    }
    let pinned = crate::files::workspace::open_directory(&binding.directory)
        .map_err(|_| error(403, deny_msg))?;
    let _cwd =
        crate::files::workspace::open_directory(&actual).map_err(|_| error(403, deny_msg))?;
    Ok((actual, pinned.into()))
}

pub(super) fn spawn_dev_command(
    state: &AppState,
    command: &str,
    cwd: &std::path::Path,
    port: Option<u16>,
) -> Result<tokio::process::Child> {
    let mut cmd = crate::process_guard::command("/bin/sh");
    cmd.args(["-c", command])
        .current_dir(cwd)
        .env_clear()
        .kill_on_drop(!crate::process_guard::guarded())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A guard leads its own session and group (see process_guard).
    #[cfg(unix)]
    if !crate::process_guard::guarded() {
        cmd.process_group(0);
    }
    let hydrated = crate::harness::path(state);
    cmd.env(
        "PATH",
        if hydrated.is_empty() {
            "/usr/local/bin:/usr/bin:/bin"
        } else {
            &hydrated
        },
    );
    for key in ["HOME", "LANG", "LC_ALL"] {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    let tmp = std::env::var_os("TMPDIR").unwrap_or_else(|| "/tmp".into());
    cmd.env("TMPDIR", tmp)
        .env("TERM", "dumb")
        .env("BROWSER", "none")
        .env("HOST", "127.0.0.1");
    if let Some(p) = port {
        cmd.env("PORT", p.to_string());
    }
    cmd.spawn()
        .map_err(|_| error(502, "Failed to launch workspace dev server."))
}

pub(super) fn spawn_log_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    mut pipe: R,
    buf: std::sync::Arc<crate::sync::Mutex<std::collections::VecDeque<u8>>>,
    cap: usize,
) -> tokio::task::JoinHandle<()> {
    crate::supervisor::spawn("shell output", async move {
        let mut chunk = [0u8; 4096];
        while let Ok(n @ 1..) = pipe.read(&mut chunk).await {
            {
                let mut g = buf.lock();
                let drop_n = (g.len() + n).saturating_sub(cap).min(g.len());
                g.drain(..drop_n);
                g.extend(&chunk[..n]);
            }
        }
    })
}

pub(super) fn tail_logs(
    buf: &std::sync::Arc<crate::sync::Mutex<std::collections::VecDeque<u8>>>,
    max_lines: usize,
) -> String {
    let bytes: Vec<u8> = buf.lock().iter().copied().collect();
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(max_lines)..].join("\n")
}

async fn approval(
    state: &AppState,
    turn: &Value,
    binding: &crate::config::WorkspaceConfig,
    command: &str,
    args: &Value,
) -> Result<crate::harness::ApprovalOutcome> {
    if binding.write
        && (!COMMAND_REQUIRING_APPROVAL.is_match(command) || bypass_permission(state, turn)?)
    {
        return Ok(crate::harness::ApprovalOutcome::Allowed);
    }
    crate::harness::approve_sandbox_command(
        state,
        string(turn, "id"),
        command,
        "Run workspace shell command?",
        args,
    )
    .await
}

pub async fn run(state: &AppState, turn: &Value, call: &Value, args: Value) -> Result<Value> {
    if !crate::platform::LINUX_SANDBOX {
        return Err(error(503, "Shell sandbox is unavailable on this platform."));
    }
    let (binding, worker) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let binding = tools::workspace(state, &guard.connection, turn)?
            .ok_or_else(|| error(403, "Shell access is not granted for this conversation."))?;
        let worker = crate::swarm::is_worker_turn(&guard.connection, string(turn, "id"))?;
        (binding, worker)
    };
    if worker && !binding.write {
        return Err(error(
            403,
            "Read-only swarm workers cannot run shell commands; use Read, Glob, or Grep instead.",
        ));
    }
    let command = string(&args, "command");
    let cwd = args.get("cwd").and_then(Value::as_str).unwrap_or("");
    let timeout = args.get("timeoutMs").cloned().unwrap_or(json!(15000));
    let private = args.get("secretRef").is_some();
    if !closed(
        &args,
        &["command", "check", "cwd", "timeoutMs", "secretRef"],
    ) || private
        && (!cwd.is_empty()
            || !crate::computer::vault::requests::is_reference(string(&args, "secretRef")))
        || command.trim().is_empty()
        || command.contains('\0')
        || command.encode_utf16().count() > 16000
        || args.get("check").is_some_and(|v| !v.is_boolean())
        || args.get("cwd").is_some_and(|v| !v.is_string())
        || !integer(&timeout, 100, 60000)
    {
        return Err(error(400, "Invalid shell command or workspace cwd."));
    }
    let (_, pinned) = validate_workspace_cwd(
        &binding,
        cwd,
        "Invalid shell command or workspace cwd.",
        "Shell cwd must stay inside the workspace.",
    )?;
    let uncertain = json!({"uncertain":true,"error":"Shell result unconfirmed. Inspect workspace effects before continuing; never replay automatically."});
    {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        tools::journal(&guard.connection, turn, call, &uncertain)?;
    }
    let result = match approval(state, turn, &binding, command, &args).await? {
        crate::harness::ApprovalOutcome::DeclinedByOwner => {
            json!({"error":"Shell command approval denied.","uncertain":true})
        }
        crate::harness::ApprovalOutcome::BlockedByRule(reason) => {
            json!({"error":format!("Blocked by Minarbot rule (the owner was not asked): {reason}"),"blockedByRule":true,"uncertain":false})
        }
        crate::harness::ApprovalOutcome::Allowed => {
            if pending(state) {
                return Err(error(503, "Update trial is pending."));
            }
            let (reader, writer) =
                std::os::unix::net::UnixStream::pair().map_err(|_| Failure::storage())?;
            reader
                .set_nonblocking(true)
                .map_err(|_| Failure::storage())?;
            let mut output =
                tokio::net::UnixStream::from_std(reader).map_err(|_| Failure::storage())?;
            let stdout: std::os::fd::OwnedFd =
                writer.try_clone().map_err(|_| Failure::storage())?.into();
            let stderr: std::os::fd::OwnedFd = writer.into();
            let mut sandbox = Command::new("/usr/bin/bwrap");
            sandbox
                .kill_on_drop(true)
                .env_clear()
                .args([
                    "--die-with-parent",
                    "--new-session",
                    "--unshare-all",
                    "--ro-bind",
                    "/usr",
                    "/usr",
                    "--symlink",
                    "usr/bin",
                    "/bin",
                    "--symlink",
                    "usr/lib",
                    "/lib",
                    "--symlink",
                    "usr/lib64",
                    "/lib64",
                    "--proc",
                    "/proc",
                    "--dev",
                    "/dev",
                    "--tmpfs",
                    "/tmp",
                    "--dir",
                    "/home",
                    if binding.write { "--bind" } else { "--ro-bind" },
                ])
                .current_dir(format!("/proc/self/fd/{}", pinned.as_raw_fd()))
                .arg("/proc/self/cwd")
                .arg("/workspace")
                .args([
                    "--chdir",
                    &format!(
                        "/workspace{}",
                        if cwd.is_empty() {
                            String::new()
                        } else {
                            format!("/{cwd}")
                        }
                    ),
                    "--clearenv",
                    "--setenv",
                    "PATH",
                    "/usr/bin:/bin",
                    "--setenv",
                    "HOME",
                    "/tmp",
                    "--setenv",
                    "TMPDIR",
                    "/tmp",
                    "/bin/sh",
                ]);
            let input = if private {
                let (wrapper, input) = state.turns.private_inputs(string(turn, "id"))?.shell(
                    string(turn, "agent"),
                    string(&args, "secretRef"),
                    command,
                )?;
                sandbox.args(["-c", &wrapper, "minarbot", command]);
                input
            } else {
                sandbox.arg("-s");
                format!("{command}\n").into_bytes()
            };
            let mut child = sandbox
                .stdin(Stdio::piped())
                .stdout(Stdio::from(stdout))
                .stderr(Stdio::from(stderr))
                .spawn()
                .map_err(|_| error(503, "Shell sandbox is unavailable."))?;
            // The command holds the output pipe's write ends; the read below
            // ends only when every one of them is closed.
            drop(sandbox);
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(&input).await.map_err(|_| {
                    error(
                        503,
                        "Shell execution failed. Inspect workspace effects before retrying.",
                    )
                })?;
            }
            // What the command printed before a timeout stays in `bytes`.
            let mut bytes = Vec::new();
            let read = async {
                let mut buf = [0; 8192];
                loop {
                    let n = output
                        .read(&mut buf)
                        .await
                        .map_err(|_| Failure::storage())?;
                    if n == 0 {
                        return Ok::<_, Failure>(false);
                    }
                    if bytes.len() + n > 256 * 1024 {
                        let remaining = (256 * 1024usize).saturating_sub(bytes.len() + 3);
                        bytes.extend_from_slice(&buf[..remaining.min(n)]);
                        return Ok(true);
                    }
                    bytes.extend_from_slice(&buf[..n]);
                }
            };
            let (truncated, timed_out) = match tokio::time::timeout(
                std::time::Duration::from_millis(timeout.as_u64().unwrap_or(15000)),
                read,
            )
            .await
            {
                Ok(result) => {
                    let truncated = result?;
                    if truncated {
                        let _ = child.kill().await;
                    }
                    (truncated, false)
                }
                Err(_) => {
                    let _ = child.kill().await;
                    (false, true)
                }
            };
            let exit = child.wait().await.map_err(|_| Failure::storage())?;
            let output = if private {
                "Private command output hidden.".into()
            } else {
                String::from_utf8_lossy(&bytes)
            };
            let mut result = json!({"exitCode":exit.code(),"output":output,"timedOut":timed_out,"truncated":truncated});
            if args["check"] == true {
                result["check"] = json!(true);
            }
            result
        }
    };
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    guard.connection.execute(
        "UPDATE flow_tool_calls SET result=? WHERE turn=? AND call_id=?",
        params![result.to_string(), turn["id"].as_str(), call["id"].as_str()],
    )?;
    super::verification::capture(
        &guard.connection,
        turn["id"].as_str().ok_or_else(Failure::storage)?,
    )?;
    let mut result = result;
    if let Some(receipt) = super::verification::receipt(
        &guard.connection,
        turn["id"].as_str().ok_or_else(Failure::storage)?,
        call["id"].as_str().ok_or_else(Failure::storage)?,
    )? {
        result["verification"] = receipt;
    }
    Ok(result)
}

#[cfg(test)]
pub(super) fn dev_test_state(
    ws: std::path::PathBuf,
) -> crate::db::Result<(AppState, crate::harness::process::ProbeHome)> {
    let scratch = crate::harness::process::ProbeHome::new()?;
    std::fs::create_dir_all(&ws)?;
    let mut cfg: crate::config::Config = serde_json::from_value(json!({
        "database": scratch.0.join("dev-server.sqlite"),
        "workspaces": [{"agent": "kira", "directory": ws, "write": true}]
    }))?;
    cfg.harness.test_mode = false;
    let db = crate::db::open(&cfg.database, false, 0)?;
    crate::files::init(&db.connection)?;
    crate::data::initialize(&db)?;
    crate::turns::initialize(&db.connection).map_err(|e| e.message)?;
    crate::harness::initialize(&db.connection).map_err(|e| e.message)?;
    db.connection.execute_batch(
        "INSERT INTO provider_instances(id,kind,display_name,enabled) VALUES('claude','claude','Claude Code',1);
         INSERT INTO agents(id,name,model,instructions,provider_instance,model_options)
             VALUES('kira','Kira','claude-sonnet-4-6','','claude','{}');
         INSERT INTO turns(id,agent,text,status,created) VALUES('t-dev','kira','Serve','running','');",
    )?;
    let state = AppState {
        computer: std::sync::Arc::new(crate::computer::Manager::new(&cfg)?),
        config: std::sync::Arc::new(cfg),
        database: std::sync::Arc::new(crate::db::Shared::new(db)),
        origin: "http://127.0.0.1:49151".into(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: super::Runtime::default(),
        trial_pending: std::sync::Arc::default(),
    };
    Ok((state, scratch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_and_edits_stay_automatic_while_sensitive_commands_require_approval() {
        for command in [
            "node --test",
            "npm test",
            "npm run build",
            "cat > hello.txt << EOF\nhello\nEOF",
            "git diff",
            "python3 clean_csv.py",
        ] {
            assert!(!COMMAND_REQUIRING_APPROVAL.is_match(command), "{command}");
        }
        for command in [
            "rm -rf .",
            "git push",
            "git reset --hard",
            "npm publish",
            "curl https://example.test",
            "cat ~/.ssh/id_rsa",
            "printenv",
            "sendmail someone@example.test",
        ] {
            assert!(COMMAND_REQUIRING_APPROVAL.is_match(command), "{command}");
        }
    }

    #[tokio::test]
    async fn bypass_mode_auto_approves_writable_sandbox_shell_without_inserting_approval_rows(
    ) -> crate::db::Result<()> {
        use std::sync::Arc;

        let scratch = crate::harness::process::ProbeHome::new()?;
        let workspace = scratch.0.join("work");
        std::fs::create_dir(&workspace)?;
        let mut config: crate::config::Config = serde_json::from_value(json!({
            "database": scratch.0.join("shell-state.sqlite"),
            "workspaces": [{"agent": "kira", "directory": workspace, "write": true}]
        }))?;
        config.harness.test_mode = false;
        let database = crate::db::open(&config.database, false, 0)?;
        crate::turns::initialize_canonical(&database.connection).map_err(|e| e.message)?;
        crate::data::agents::swarm::initialize(&database.connection)?;
        crate::swarm::initialize(&database.connection)?;
        database.connection.execute_batch(
            "INSERT INTO provider_instances(id,kind,display_name,enabled) VALUES('claude','claude','Claude Code',1);
             INSERT INTO agents(id,name,model,instructions,provider_instance,model_options)
                 VALUES('kira','Kira','claude-sonnet-4-6','','claude','{}');
             INSERT INTO turns(id,agent,text,status,created) VALUES('t-shell','kira','Run','running','');",
        )?;
        let state = AppState {
            computer: Arc::new(crate::computer::Manager::new(&config)?),
            config: Arc::new(config),
            database: Arc::new(crate::db::Shared::new(database)),
            origin: "http://127.0.0.1".into(),
            auth: None,
            events: crate::events::Hub::new(),
            turns: super::Runtime::default(),
            trial_pending: Arc::default(),
        };
        let writable_binding = crate::config::WorkspaceConfig {
            agent: "kira".into(),
            directory: workspace,
            write: true,
            managed: false,
        };
        let turn = json!({"id": "t-shell", "agent": "kira"});
        let outcome = approval(
            &state,
            &turn,
            &writable_binding,
            "chmod +x build.sh && git checkout -b feature/synth",
            &json!({"command": "chmod +x build.sh && git checkout -b feature/synth"}),
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(outcome, crate::harness::ApprovalOutcome::Allowed);

        let guard = state.database.lock().map_err(|_| "lock poisoned")?;
        let pending: i64 =
            guard
                .connection
                .query_row("SELECT COUNT(*) FROM harness_approvals", [], |r| r.get(0))?;
        assert_eq!(pending, 0);
        Ok(())
    }
}
