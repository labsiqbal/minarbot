use super::*;
use sha2::{Digest, Sha256};
use std::process::Stdio;
use std::sync::LazyLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

/// Builds the sandbox policy for workspace `run_shell`.
///
/// Security guarantees enforced on Linux (`bwrap`) and macOS (Seatbelt
/// `sandbox-exec`):
/// - No network access (no TCP, UDP, ICMP, or DNS).
/// - No read of the owner's home directory, host credentials (`~/.ssh`,
///   `~/.aws`, `~/.codex`, `~/.claude`, Keychain), other agents' files, or
///   Minarbot's data directory; only system tools/libraries, the bound
///   workspace directory, and the private scratch directory are readable.
/// - No write outside the private scratch directory (`HOME`/`TMPDIR`) and,
///   when `writable` is true, the bound workspace directory. When `writable`
///   is false, the workspace is strictly read-only (`--ro-bind` on Linux;
///   read-only in Seatbelt on macOS).
/// - Host environment is cleared (`PATH=/usr/bin:/bin`, `HOME`/`TMPDIR` set to
///   private scratch). Time (`timeoutMs`, 100 ms – 60 s) and output (256 KiB)
///   limits are enforced by the caller with process-group termination on
///   timeout, truncation, or drop.
pub(crate) fn shell_sandbox_policy(
    workspace_root: &std::path::Path,
    cwd: &std::path::Path,
    writable: bool,
    scratch: &std::path::Path,
) -> crate::sandbox::SandboxPolicy {
    use crate::sandbox::{LinuxMount, NetworkPolicy, SandboxPolicy};

    let mut policy = SandboxPolicy::new(NetworkPolicy::None)
        .read_system_macos()
        // POSIX shells and coreutils (`/bin/sh`, `/bin/bash`, `/bin/cat`, etc.).
        .read_subpath("/bin")
        // SIP-protected OS CLI tools (`git`, `python3`, `stat`, `grep`, `awk`, etc.).
        .read_subpath("/usr/bin")
        // OS helper binaries invoked by `/usr/bin` tools.
        .read_subpath("/usr/libexec")
        // Shared OS data (terminfo, locale tables).
        .read_subpath("/usr/share")
        // Apple CLT shims (`libxcrun.dylib`, `git`, `python3`, `make`, compilers).
        .read_subpath("/Library/Developer/CommandLineTools")
        // Timezone database for `date` and Python `datetime`/`zoneinfo`.
        .read_subpath("/private/var/db/timezone")
        // Existing-fd paths for shell process substitution `<(...)` and `/dev/std*`.
        .write_subpath("/dev/fd")
        .write_subpath(scratch)
        .env("PATH", "/usr/bin:/bin");
    if writable {
        policy = policy.write_subpath(workspace_root);
    } else {
        policy = policy.read_subpath(workspace_root);
    }

    policy.linux_mounts = vec![
        LinuxMount::RoBind {
            source: "/usr".into(),
            dest: "/usr".into(),
        },
        LinuxMount::Symlink {
            target: "usr/bin".into(),
            link: "/bin".into(),
        },
        LinuxMount::Symlink {
            target: "usr/lib".into(),
            link: "/lib".into(),
        },
        LinuxMount::Symlink {
            target: "usr/lib64".into(),
            link: "/lib64".into(),
        },
        LinuxMount::Proc("/proc".into()),
        LinuxMount::Dev("/dev".into()),
        LinuxMount::Tmpfs("/tmp".into()),
        LinuxMount::Dir("/home".into()),
        if writable {
            LinuxMount::Bind {
                source: "/proc/self/cwd".into(),
                dest: "/workspace".into(),
            }
        } else {
            LinuxMount::RoBind {
                source: "/proc/self/cwd".into(),
                dest: "/workspace".into(),
            }
        },
    ];

    if cfg!(target_os = "macos") {
        let scratch_str = scratch.to_string_lossy().into_owned();
        policy = policy
            .cwd(cwd)
            .env("HOME", scratch_str.clone())
            .env("TMPDIR", scratch_str);
    } else {
        policy = policy.cwd(cwd).env("HOME", "/tmp").env("TMPDIR", "/tmp");
    }
    policy
}

pub async fn run(state: &AppState, turn: &Value, call: &Value, args: Value) -> Result<Value> {
    if !crate::sandbox::SUPPORTED {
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
    if private && !crate::platform::LINUX_SANDBOX {
        return Err(error(
            503,
            "Private secret staging in shell requires a private /tmp mount.",
        ));
    }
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
    let (actual_cwd, pinned) = validate_workspace_cwd(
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
            let _scratch_guard;
            let (mut sandbox, input) = {
                #[cfg(target_os = "linux")]
                {
                    use std::os::fd::AsRawFd;
                    let _ = &actual_cwd;
                    _scratch_guard = None::<tempfile::TempDir>;
                    let sandbox_cwd = std::path::PathBuf::from(format!(
                        "/workspace{}",
                        if cwd.is_empty() {
                            String::new()
                        } else {
                            format!("/{cwd}")
                        }
                    ));
                    let policy = shell_sandbox_policy(
                        &binding.directory,
                        &sandbox_cwd,
                        binding.write,
                        std::path::Path::new("/tmp"),
                    );
                    let (sh_args, input) = if private {
                        let (wrapper, input) = state
                            .turns
                            .private_inputs(string(turn, "id"))?
                            .shell(string(turn, "agent"), string(&args, "secretRef"), command)?;
                        (
                            vec![
                                "-c".to_owned(),
                                wrapper,
                                "minarbot".to_owned(),
                                command.to_owned(),
                            ],
                            input,
                        )
                    } else {
                        (vec!["-s".to_owned()], format!("{command}\n").into_bytes())
                    };
                    let mut sandbox = policy
                        .command("/bin/sh", &sh_args)
                        .map_err(|_| error(503, "Shell sandbox is unavailable."))?;
                    sandbox.current_dir(format!("/proc/self/fd/{}", pinned.as_raw_fd()));
                    (sandbox, input)
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = &pinned;
                    if !crate::sandbox::available() {
                        return Err(error(503, "Shell sandbox is unavailable."));
                    }
                    let scratch = tempfile::tempdir().map_err(|_| Failure::storage())?;
                    let scratch_path = crate::sandbox::canonical_path(scratch.path());
                    let workspace_root = binding
                        .directory
                        .canonicalize()
                        .map_err(|_| error(403, "Shell cwd must stay inside the workspace."))?;
                    let pinned_cwd = crate::files::workspace::open_directory(&actual_cwd)
                        .map_err(|_| error(403, "Shell cwd must stay inside the workspace."))?;
                    let meta = pinned_cwd
                        .metadata()
                        .map_err(|_| error(403, "Shell cwd must stay inside the workspace."))?;
                    use std::os::unix::fs::MetadataExt;
                    let expected_inode = format!("{}:{}", meta.dev(), meta.ino());
                    let policy = shell_sandbox_policy(
                        &workspace_root,
                        &actual_cwd,
                        binding.write,
                        &scratch_path,
                    );
                    let sh_args = vec![
                        "-c".to_owned(),
                        r#"test "$(/usr/bin/stat -f %d:%i .)" = "$1" || exit 1; exec /bin/sh -s"#
                            .to_owned(),
                        "minarbot-shell".to_owned(),
                        expected_inode,
                    ];
                    let sandbox = policy
                        .command("/bin/sh", &sh_args)
                        .map_err(|_| error(503, "Shell sandbox is unavailable."))?;
                    _scratch_guard = Some(scratch);
                    (sandbox, format!("{command}\n").into_bytes())
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    let _ = (&actual_cwd, &pinned);
                    _scratch_guard = None::<tempfile::TempDir>;
                    return Err(error(503, "Shell sandbox is unavailable on this platform."));
                }
            };
            let mut child = crate::sandbox::SandboxChild(
                sandbox
                    .stdin(Stdio::piped())
                    .stdout(Stdio::from(stdout))
                    .stderr(Stdio::from(stderr))
                    .spawn()
                    .map_err(|_| error(503, "Shell sandbox is unavailable."))?,
            );
            // The command holds the output pipe's write ends; the read below
            // ends only when every one of them is closed.
            drop(sandbox);
            if let Some(mut stdin) = child.0.stdin.take() {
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
                        child.kill_group();
                        let _ = child.0.kill().await;
                    }
                    (truncated, false)
                }
                Err(_) => {
                    child.kill_group();
                    let _ = child.0.kill().await;
                    (false, true)
                }
            };
            let exit = child.0.wait().await.map_err(|_| Failure::storage())?;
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
