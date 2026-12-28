use super::*;
use crate::{files::workspace::open_directory, turns};
use std::{
    fs::{self, DirBuilder, File},
    io::{BufRead, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};
use tokio::{process::Command, sync::Mutex};

const SHELL: &str = "/bin/sh";
const CACHE: &str = "codegraph-v1";
#[cfg(any(target_os = "linux", test))]
const DATABASE: &str = "/index/codegraph.db";
#[cfg(target_os = "linux")]
const SYNC_DATABASE: &str = "/index/codegraph.sync.db";
#[cfg(target_os = "linux")]
const ENGINE_INDEX: &str = "/run/minarbot/codegraph.db";
const STATUS: &str = "status.json";
const PROJECT: &str = "/workspace";
const PREPARE_BUDGET: Duration = Duration::from_millis(1500);
// Bound concurrent indexing memory across projects while coordinating each project independently.
static INDEXING_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
static PROJECT_LOCKS: std::sync::OnceLock<
    crate::sync::Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<Mutex<()>>>>,
> = std::sync::OnceLock::new();

fn project_lock(cache: &Path) -> std::sync::Arc<Mutex<()>> {
    let map =
        PROJECT_LOCKS.get_or_init(|| crate::sync::Mutex::new(std::collections::HashMap::new()));
    map.lock()
        .entry(cache.to_path_buf())
        .or_insert_with(|| std::sync::Arc::new(Mutex::new(())))
        .clone()
}

fn unavailable() -> Failure {
    error(502, "CodeGraph is unavailable for this turn.")
}

pub fn available() -> bool {
    crate::sandbox::available()
}

fn executable() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.canonicalize().ok()?;
    path.metadata()
        .ok()
        .filter(|m| m.is_file() && m.mode() & 0o111 != 0)?;
    Some(path)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    directory: PathBuf,
    cache: PathBuf,
}

pub fn project(state: &AppState, db: &Connection, turn: &Value) -> Result<Option<Project>> {
    let Some(context) = turns::tools::project_context(db, turn)? else {
        return Ok(None);
    };
    if !data::exists(
        db,
        "SELECT 1 FROM local_projects WHERE id=? AND deleted=0 AND archived=0",
        [string(&context, "project")],
    )? {
        return Ok(None);
    }
    if !available() {
        return Ok(None);
    }
    Ok(turns::tools::workspace(state, db, turn)?
        .map(|binding| Project::new(state, binding.directory)))
}

pub struct Server {
    args: Vec<String>,
    // Keep the mount sources and private macOS scratch directory pinned until
    // the harness or bridge exits.
    _mounts: [File; 2],
    _scratch: Option<tempfile::TempDir>,
}

impl Project {
    fn new(state: &AppState, directory: PathBuf) -> Self {
        let cache = state
            .config
            .database
            .with_extension(CACHE)
            .join(crate::db::digest(&directory.to_string_lossy()));
        Self { directory, cache }
    }

    pub async fn prepare(&self, sandboxed: bool) -> Result<Server> {
        let ready = self.cache.join("codegraph.db").is_file();
        let project = self.clone();
        let refresh =
            crate::supervisor::spawn("project indexing", async move { project.sync(false).await });
        if ready {
            if let Ok(outcome) = tokio::time::timeout(PREPARE_BUDGET, refresh).await {
                let _ = outcome;
            }
        } else {
            refresh.await.map_err(|_| unavailable())??;
        }
        #[cfg(target_os = "linux")]
        if sandboxed {
            return self.in_engine();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = sandboxed;
        self.launch("stdio")
    }

    /// The engine's private PID namespace cannot open the server's /proc
    /// descriptors. Mount only this project's published index in the outer
    /// sandbox. A refresh replaces it by rename, so pin the file until exit.
    #[cfg(target_os = "linux")]
    fn in_engine(&self) -> Result<Server> {
        use rustix::fs::{openat, Mode, OFlags};
        let root = open_directory(&self.directory).map_err(|_| unavailable())?;
        let cache = open_directory(&self.cache).map_err(|_| unavailable())?;
        let index = openat(
            cache,
            "codegraph.db",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(|_| unavailable())?;
        if !index.metadata().is_ok_and(|m| m.is_file()) {
            return Err(unavailable());
        }
        let binary = executable().ok_or_else(unavailable)?;
        let args = vec![
            "-c".into(),
            r#"exec /usr/bin/env -i "$@""#.into(),
            "minarbot-codegraph".into(),
            binary.to_str().ok_or_else(unavailable)?.to_owned(),
            "codegraph".into(),
            "stdio".into(),
            self.directory.to_str().ok_or_else(unavailable)?.to_owned(),
            ENGINE_INDEX.into(),
        ];
        Ok(Server {
            args,
            _mounts: [root, index],
            _scratch: None,
        })
    }

    async fn sync(&self, first_index: bool) -> Result<()> {
        let lock = project_lock(&self.cache);
        let _project_guard = lock.lock().await;
        if first_index && !self.needs_first_index() {
            return Ok(());
        }
        let _slot = INDEXING_SLOTS.acquire().await.map_err(|_| unavailable())?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.cache)
            .map_err(|_| unavailable())?;
        let live = self.cache.join("codegraph.db");
        let staging = self.cache.join("codegraph.sync.db");
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(self.cache.join(format!("codegraph.sync.db{suffix}")));
        }
        if live.is_file() {
            let live_clone = live.clone();
            let staging_clone = staging.clone();
            crate::supervisor::spawn_blocking("project indexing", move || {
                fs::copy(live_clone, staging_clone)
            })
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        }
        let mut result = self.run_sync().await;
        for suffix in ["-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(self.cache.join(format!("codegraph.sync.db{suffix}")));
        }
        if result.is_ok() && fs::rename(&staging, &live).is_err() {
            result = Err(unavailable());
        }
        if result.is_err() {
            let _ = fs::remove_file(&staging);
        }
        let status = match &result {
            Ok(stats) => json!({"state":"ready","files":stats["files"],"errors":stats["errors"]}),
            Err(_) => json!({"state":"error"}),
        };
        let temporary = self.cache.join("status.tmp");
        let saved = fs::write(&temporary, status.to_string())
            .and_then(|()| fs::rename(temporary, self.cache.join(STATUS)));
        saved.map_err(|_| unavailable())?;
        result.map(|_| ())
    }

    async fn run_sync(&self) -> Result<Value> {
        let server = self.launch("sync")?;
        let mut command = Command::new(SHELL);
        command
            .args(&server.args)
            .current_dir("/")
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        crate::sandbox::isolate_process_group(&mut command);
        let mut child = crate::sandbox::SandboxChild(command.spawn().map_err(|_| unavailable())?);
        let stdout = child.0.stdout.take().ok_or_else(unavailable)?;
        let work = async {
            use tokio::io::AsyncReadExt;
            let mut out = Vec::new();
            stdout
                .take(2049)
                .read_to_end(&mut out)
                .await
                .map_err(|_| unavailable())?;
            let status = child.0.wait().await.map_err(|_| unavailable())?;
            if !status.success() || out.len() > 2048 {
                return Err(unavailable());
            }
            serde_json::from_slice(&out).map_err(|_| unavailable())
        };
        let result = tokio::time::timeout(Duration::from_secs(90), work)
            .await
            .map_err(|_| unavailable())?;
        if result.is_err() {
            child.kill_group();
            let _ = child.0.kill().await;
        }
        result
    }

    fn launch(&self, mode: &str) -> Result<Server> {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let root = open_directory(&self.directory).map_err(|_| unavailable())?;
            let index = open_directory(&self.cache).map_err(|_| unavailable())?;
            let binary = executable().ok_or_else(unavailable)?;
            let policy = codegraph_sandbox_policy(
                &binary,
                &self.directory,
                &self.cache,
                Path::new("/tmp"),
                mode == "sync",
            );
            // Pass only pinned directories and fixed argv through the shell.
            let mut args = vec![
                "-c".into(),
                r#"exec 3<"$1" 4<"$2" || exit; shift 2; exec "$@""#.into(),
                "minarbot-codegraph".into(),
                format!("/proc/{}/fd/{}", std::process::id(), root.as_raw_fd()),
                format!("/proc/{}/fd/{}", std::process::id(), index.as_raw_fd()),
                crate::sandbox::BWRAP.into(),
            ];
            let target = if mode == "sync" {
                SYNC_DATABASE
            } else {
                DATABASE
            };
            args.extend(crate::sandbox::bwrap::args(
                &policy,
                "/opt/minarbot-server",
                &["codegraph", mode, PROJECT, target].map(str::to_owned),
            ));
            Ok(Server {
                args,
                _mounts: [root, index],
                _scratch: None,
            })
        }
        #[cfg(target_os = "macos")]
        {
            let canonical_root = fs::canonicalize(&self.directory).map_err(|_| unavailable())?;
            let canonical_cache = fs::canonicalize(&self.cache).map_err(|_| unavailable())?;
            let root = open_directory(&canonical_root).map_err(|_| unavailable())?;
            let index = open_directory(&canonical_cache).map_err(|_| unavailable())?;
            let binary = executable().ok_or_else(unavailable)?;
            let scratch = tempfile::tempdir().map_err(|_| unavailable())?;
            let scratch_path = crate::sandbox::canonical_path(scratch.path());
            let policy = codegraph_sandbox_policy(
                &binary,
                &canonical_root,
                &canonical_cache,
                &scratch_path,
                mode == "sync",
            );
            let sbpl = crate::sandbox::seatbelt::profile(&policy).map_err(|_| unavailable())?;
            let db_name = if mode == "sync" {
                "codegraph.sync.db"
            } else {
                "codegraph.db"
            };
            let target = canonical_cache.join(db_name);
            let root_meta = root.metadata().map_err(|_| unavailable())?;
            let expected_inode = format!("{}:{}", root_meta.dev(), root_meta.ino());
            let root_str = canonical_root.to_str().ok_or_else(unavailable)?;
            let scratch_str = scratch_path.to_str().ok_or_else(unavailable)?;
            let binary_str = binary.to_str().ok_or_else(unavailable)?;
            let target_str = target.to_str().ok_or_else(unavailable)?;
            // Pin the working directory inode after chdir, clear inherited env,
            // and exec inside Seatbelt.
            let args = vec![
                "-c".into(),
                r#"cd "$1" && test "$(/usr/bin/stat -f %d:%i .)" = "$2" || exit 1; shift 2; exec /usr/bin/env -i HOME="$1" TMPDIR="$1" PATH=/usr/bin:/bin LANG=C.UTF-8 RAYON_NUM_THREADS=2 /usr/bin/sandbox-exec -p "$2" "$3" codegraph "$4" "$5" "$6""#.into(),
                "minarbot-codegraph".into(),
                root_str.to_owned(),
                expected_inode,
                scratch_str.to_owned(),
                sbpl,
                binary_str.to_owned(),
                mode.to_owned(),
                root_str.to_owned(),
                target_str.to_owned(),
            ];
            Ok(Server {
                args,
                _mounts: [root, index],
                _scratch: Some(scratch),
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = mode;
            Err(unavailable())
        }
    }

    fn status(&self) -> Option<Value> {
        let cache_path = if cfg!(target_os = "macos") {
            fs::canonicalize(&self.cache).ok()?
        } else {
            self.cache.clone()
        };
        let cache = open_directory(&cache_path).ok()?;
        let file = crate::operator_file::file_at(&cache, STATUS.as_ref()).ok()?;
        let bytes = crate::operator_file::bounded_read(file, 1024).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn needs_first_index(&self) -> bool {
        match self
            .status()
            .as_ref()
            .and_then(|status| status["state"].as_str())
        {
            Some("ready") => !self.cache.join("codegraph.db").is_file(),
            Some("error") => self
                .cache
                .join(STATUS)
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|time| {
                    SystemTime::now()
                        .duration_since(time)
                        .is_ok_and(|elapsed| elapsed >= Duration::from_secs(120))
                }),
            _ => true,
        }
    }
}

pub fn project_status(state: &AppState, project: &Value) -> Value {
    let folders: Vec<_> = project["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if folders.is_empty() {
        return json!({"state":"noFolders"});
    }
    if !available() {
        return json!({"state":"unavailable"});
    }
    let mut statuses = Vec::new();
    for folder in folders {
        let project = Project::new(state, folder.into());
        statuses.push(
            project
                .status()
                .unwrap_or_else(|| json!({"state":"queued"})),
        );
    }
    let files: u64 = statuses
        .iter()
        .filter_map(|status| status["files"].as_u64())
        .sum();
    let errors: u64 = statuses
        .iter()
        .filter_map(|status| status["errors"].as_u64())
        .sum();
    let status = if statuses.iter().any(|status| status["state"] == "error") {
        "error"
    } else if statuses.iter().any(|status| status["state"] == "queued") {
        "queued"
    } else {
        "ready"
    };
    json!({"state":status,"files":files,"errors":errors})
}

pub async fn run(state: AppState) {
    if !available() || state.auth.is_some() {
        return;
    }
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        timer.tick().await;
        if turns::pending(&state) {
            continue;
        }
        let paths = {
            let Ok(db) = state.database.lock() else {
                return;
            };
            data::all(&db.connection,
                    "SELECT DISTINCT f.directory FROM local_project_folders f JOIN local_projects p ON p.id=f.project
                     WHERE p.deleted=0 AND p.archived=0", [])
                    .unwrap_or_default()
        };
        for path in paths {
            let folder = string(&path, "directory");
            let project = Project::new(&state, folder.into());
            if project.needs_first_index() && !turns::pending(&state) {
                let _ = project.sync(true).await;
            }
        }
    }
}

/// Builds the sandbox policy for CodeGraph indexing (`write = true`) and
/// read-only stdio MCP queries (`write = false`).
///
/// Security guarantees enforced on Linux (`bwrap`) and macOS (Seatbelt
/// `sandbox-exec`):
/// - No network access (no TCP, UDP, ICMP, or DNS).
/// - No read of the owner's home directory, credentials, other agents' files,
///   or Minarbot's database/data directory beyond this project's own CodeGraph
///   cache directory. The `minarbot-server` executable is granted as a literal
///   file read so hosting the binary under `$HOME` never exposes `$HOME`.
/// - The bound project directory is strictly read-only in both `sync` and
///   `stdio` modes.
/// - No write outside the private scratch directory (`HOME`/`TMPDIR`) and,
///   during `sync` only, this project's CodeGraph cache directory; in `stdio`
///   mode the cache directory is strictly read-only.
/// - Environment is cleared (`HOME`/`TMPDIR` private, `PATH=/usr/bin:/bin`,
///   `LANG=C.UTF-8`, `RAYON_NUM_THREADS=2`); `sync` is bounded to 90 s and
///   kills its process group on timeout or error.
pub(crate) fn codegraph_sandbox_policy(
    binary: &Path,
    project_root: &Path,
    cache_dir: &Path,
    scratch: &Path,
    write_index: bool,
) -> crate::sandbox::SandboxPolicy {
    use crate::sandbox::{LinuxMount, NetworkPolicy, SandboxPolicy};

    let mut policy = SandboxPolicy::new(NetworkPolicy::None)
        .read_system_macos()
        // POSIX shell invoked by `git` subprocess helpers if needed.
        .read_literal("/bin/sh")
        // `/usr/bin/git` shim used by `minarbot-codegraph` scanning.
        .read_subpath("/usr/bin")
        // Apple CLT `libxcrun.dylib` and `git-core` required by `/usr/bin/git`.
        .read_subpath("/Library/Developer/CommandLineTools")
        .read_literal(binary)
        .read_subpath(project_root)
        .write_subpath(scratch)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("RAYON_NUM_THREADS", "2");
    if write_index {
        policy = policy.write_subpath(cache_dir);
    } else {
        policy = policy.read_subpath(cache_dir);
    }

    policy.linux_mounts = vec![
        LinuxMount::RoBind {
            source: "/usr/lib".into(),
            dest: "/usr/lib".into(),
        },
        LinuxMount::RoBindTry {
            source: "/usr/lib64".into(),
            dest: "/usr/lib64".into(),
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
        LinuxMount::Dev("/dev".into()),
        LinuxMount::Tmpfs("/tmp".into()),
        LinuxMount::RoBindFd {
            fd: 3,
            dest: PROJECT.into(),
        },
        if write_index {
            LinuxMount::BindFd {
                fd: 4,
                dest: "/index".into(),
            }
        } else {
            LinuxMount::RoBindFd {
                fd: 4,
                dest: "/index".into(),
            }
        },
        LinuxMount::Proc("/proc".into()),
        LinuxMount::RoBindTry {
            source: "/usr/bin/git".into(),
            dest: "/usr/bin/git".into(),
        },
        LinuxMount::RoBind {
            source: binary.to_path_buf(),
            dest: "/opt/minarbot-server".into(),
        },
    ];

    if cfg!(target_os = "macos") {
        let scratch_str = scratch.to_string_lossy().into_owned();
        policy = policy
            .cwd(project_root)
            .env("HOME", scratch_str.clone())
            .env("TMPDIR", scratch_str);
    } else {
        policy = policy.cwd(PROJECT).env("HOME", "/tmp");
    }
    policy
}

impl Server {
    #[cfg(target_os = "linux")]
    pub(crate) fn engine_mount(&self) -> (PathBuf, &'static str) {
        use std::os::fd::AsRawFd;
        let fd = self._mounts[1].as_raw_fd();
        (
            PathBuf::from(format!("/proc/{}/fd/{fd}", std::process::id())),
            ENGINE_INDEX,
        )
    }

    pub fn configure(server: Option<&Self>, runtime: &str, config: &mut Value) {
        let Some(server) = server else {
            return;
        };
        let stdio = json!({"command":SHELL,"args":server.args});
        match runtime {
            "claude" => {
                config["mcpServers"]["codegraph"] = stdio;
                config["mcpServers"]["codegraph"]["type"] = json!("stdio");
            }
            "codex" => config["config"]["mcp_servers"]["codegraph"] = stdio,
            _ => {
                if let Some(servers) = config["mcpServers"].as_array_mut() {
                    servers.push(
                        json!({"name":"codegraph","command":SHELL,"args":server.args,"env":[]}),
                    );
                }
            }
        }
    }
}

/// One client connection per Minarbot turn, including a fresh dedup ledger.
pub fn codegraph_command(args: &[String]) -> crate::db::Result<()> {
    let [mode, root, database] = args else {
        return Err("Usage: minarbot-server codegraph <sync|stdio> <root> <database>".into());
    };
    if mode == "sync" {
        let mut index = minarbot_codegraph::Index::open(root, database)?;
        index.sync()?;
        println!("{}", index.query().stats()?);
        return Ok(());
    }
    if mode != "stdio" {
        return Err("Unknown CodeGraph command.".into());
    }
    let index = minarbot_codegraph::Index::open_read_only(root, database)?;
    exchange(std::io::stdin().lock(), std::io::stdout().lock(), &index)
}

fn exchange(
    mut input: impl BufRead,
    mut output: impl Write,
    index: &minarbot_codegraph::Index,
) -> crate::db::Result<()> {
    let mut session = minarbot_codegraph::ExploreSession::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        const LIMIT: usize = 32 * 1024;
        if (&mut input)
            .take(LIMIT as u64 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() > LIMIT {
            return Err("CodeGraph MCP message exceeds 32 KiB.".into());
        }
        let message: Value = match serde_json::from_slice(&line) {
            Ok(message) => message,
            Err(_) => {
                reply(
                    &mut output,
                    &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Invalid JSON."}}),
                )?;
                continue;
            }
        };
        let Some(id) = message.get("id") else {
            continue;
        };
        let result = match message["method"].as_str() {
            Some("initialize") => {
                let protocol = message["params"]["protocolVersion"]
                    .as_str()
                    .filter(|version| {
                        matches!(
                            *version,
                            "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                        )
                    })
                    .unwrap_or("2024-11-05");
                Ok(
                    json!({"protocolVersion":protocol,"capabilities":{"tools":{}},
                    "serverInfo":{"name":"Minarbot CodeGraph","version":"0.1.0"}}),
                )
            }
            Some("ping") => Ok(json!({})),
            Some("tools/list") => Ok(json!({"tools":minarbot_codegraph::mcp_tools()})),
            Some("tools/call") => {
                let name = string(&message["params"], "name");
                let args = message["params"]
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let spec = catalogue().find(|tool| tool["name"] == name);
                let result = if spec
                    .is_some_and(|spec| super::validate::valid(&spec["inputSchema"], &args))
                {
                    match index.query().call(&mut session, name, &args) {
                        Ok(result) => result,
                        Err(error) => {
                            let message = match error {
                                minarbot_codegraph::QueryError::Invalid(reason) => reason,
                                _ => "CodeGraph query failed.",
                            };
                            json!({"isError":true,"content":[{"type":"text","text":message}]})
                        }
                    }
                } else {
                    json!({"isError":true,"content":[{"type":"text","text":"Unknown tool or invalid arguments."}]})
                };
                Ok(result)
            }
            _ => Err(json!({"code":-32601,"message":"Method not found."})),
        };
        let response = match result {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err(error) => json!({"jsonrpc":"2.0","id":id,"error":error}),
        };
        reply(&mut output, &response)?;
    }
    Ok(())
}

fn catalogue() -> impl Iterator<Item = &'static Value> {
    minarbot_codegraph::mcp_tools()
        .as_array()
        .into_iter()
        .flatten()
}

fn reply(output: &mut impl Write, value: &Value) -> crate::db::Result<()> {
    serde_json::to_writer(&mut *output, value)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests;
