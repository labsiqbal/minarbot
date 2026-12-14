//! The launcher test harness: scratch installs, fixture releases and the control socket.
#![allow(dead_code)]
use minarbot_launcher::{config::PROBATION_ENV, files, Result, DATABASE_NAME};
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;
use reqwest::{redirect::Policy, Client};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{ExitStatus, Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    process::{Child, Command},
    time::{sleep, timeout},
};
use uuid::Uuid;

pub const BIN: &str = env!("CARGO_BIN_EXE_minarbot-launcher");
pub const WAIT: Duration = Duration::from_secs(90);

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new() -> Result<Self> {
        let path = std::env::temp_dir()
            .canonicalize()?
            .join(format!("minarbot-launcher-test-{}", Uuid::new_v4()));
        files::mkdir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Fixture {
    pub root: Scratch,
    pub home: PathBuf,
    pub data: PathBuf,
    pub releases: PathBuf,
    pub config: PathBuf,
    pub env: PathBuf,
    pub settings: Value,
    pub port: u16,
    pub reserved_port: RefCell<Option<TcpListener>>,
    pub client: Client,
    /// Probation in ms, passed to every launcher this fixture starts.
    pub probation_ms: Option<u64>,
}

pub struct Release {
    pub id: String,
    pub version: String,
    pub path: PathBuf,
}

impl Release {
    pub fn seal(&self) -> Result<()> {
        let manifest =
            json!({"id":self.id,"version":self.version,"files":files::manifest(&self.path)?});
        fs::write(
            self.path.join("release.json"),
            serde_json::to_vec(&manifest)?,
        )?;
        Ok(())
    }
}

impl Fixture {
    pub fn new(long_home: bool) -> Result<Self> {
        let root = Scratch::new()?;
        let home = if long_home {
            root.0.join("long-home-".repeat(18))
        } else {
            root.0.clone()
        };
        let data = home.join("data");
        let releases = home.join("releases");
        fs::create_dir_all(&data)?;
        fs::create_dir(&releases)?;
        let reserved_port = TcpListener::bind(("127.0.0.1", 0))?;
        let port = reserved_port.local_addr()?.port();
        let config = root.0.join("launcher.json");
        let env = root.0.join("env");
        let settings = json!({"dataDir":data,"releasesDir":releases,"port":port,"trialTimeoutMs":30000,"envFile":env});
        files::durable(&env, b"")?;
        Connection::open(data.join(DATABASE_NAME))?.execute_batch(
            "CREATE TABLE data(value TEXT); INSERT INTO data VALUES('preserved');",
        )?;
        let client = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_secs(2))
            .build()?;
        let f = Self {
            root,
            home,
            data,
            releases,
            config,
            env,
            settings,
            port,
            reserved_port: RefCell::new(Some(reserved_port)),
            client,
            probation_ms: None,
        };
        f.save()?;
        Ok(f)
    }

    pub fn save(&self) -> Result<()> {
        files::durable(&self.config, &serde_json::to_vec(&self.settings)?)
    }

    pub fn release(&self, version: &str) -> Result<Release> {
        let id = format!("{version}-12345678");
        let path = self.releases.join(&id);
        fs::create_dir_all(path.join("bin"))?;
        ship_launcher(&path, None)?;
        let pkg = serde_json::to_vec(&json!({"version":version,"type":"module"}))?;
        fs::write(path.join("package.json"), pkg)?;
        Ok(Release {
            id,
            version: version.into(),
            path,
        })
    }

    pub fn publish(&self, version: &str, mode: &str) -> Result<Release> {
        let release = self.release(version)?;
        compile(
            "contract.rs",
            &release.path.join("bin/minarbot-server"),
            version,
            mode,
        )?;
        release.seal()?;
        Ok(release)
    }

    pub fn first(&self) -> Result<Release> {
        let first = self.publish("1.0.0", "healthy")?;
        files::select(&self.releases, "current", &first.id)?;
        Ok(first)
    }

    /// The environment every launcher of this fixture runs with.
    pub fn launcher_env(&self) -> Vec<(&'static str, String)> {
        let mut env = vec![
            ("HOME", self.home.to_string_lossy().into_owned()),
            ("TMPDIR", self.root.0.to_string_lossy().into_owned()),
        ];
        if let Some(ms) = self.probation_ms {
            env.push((PROBATION_ENV, ms.to_string()));
        }
        env
    }

    /// `launcher --config <config>` with the fixture's environment.
    pub fn launcher(&self, binary: impl AsRef<Path>) -> Command {
        drop(self.reserved_port.borrow_mut().take());
        let mut command = Command::new(binary.as_ref());
        command
            .arg("--config")
            .arg(&self.config)
            .env_clear()
            .envs(self.launcher_env());
        command
    }

    pub fn start(&self, binary: impl AsRef<Path>) -> Result<Child> {
        Ok(self
            .launcher(binary)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?)
    }

    pub fn socket(&self) -> PathBuf {
        self.data.join("launcher.sock")
    }

    pub async fn read(&self) -> Result<Value> {
        Ok(self
            .client
            .get(format!("http://127.0.0.1:{}/api/environment", self.port))
            .header("connection", "close")
            .timeout(Duration::from_secs(2))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    pub async fn ready(&self, version: &str) -> Result<Value> {
        until_step(&format!("ready({version})"), async |last| {
            match self.read().await {
                Ok(value) if value["version"] == version => Ok(Some(value)),
                Ok(value) => {
                    *last = format!("version={}", value["version"]);
                    Ok(None)
                }
                Err(error) => {
                    *last = error.to_string();
                    Ok(None)
                }
            }
        })
        .await
    }

    pub async fn outcome(&self, status: &str) -> Result<Value> {
        until_step(&format!("outcome({status})"), async |last| {
            let value = match self.status().await {
                Ok(value) => value,
                Err(error) => {
                    *last = error.to_string();
                    return Ok(None);
                }
            };
            match value["lastAttempt"]["status"].as_str() {
                Some(actual) if actual == status => Ok(Some(value)),
                Some("done" | "rolled-back" | "failed") => {
                    Err(format!("expected launcher {status}: {value}").into())
                }
                other => {
                    *last = format!("status={other:?}");
                    Ok(None)
                }
            }
        })
        .await
    }

    pub async fn status(&self) -> Result<Value> {
        control(&self.socket(), &json!({"type":"status"})).await
    }

    pub fn selection(&self, kind: &str) -> Result<Option<String>> {
        files::selection(&self.releases, kind)
    }

    pub async fn rejects_start(&self, expected: &str) -> Result<()> {
        let mut child = self.start(BIN)?;
        let mut log = String::new();
        let mut stderr = child.stderr.take().ok_or("missing launcher stderr")?;
        let status = timeout(WAIT, async {
            stderr.read_to_string(&mut log).await?;
            child.wait().await
        })
        .await??;
        assert!(!status.success());
        assert!(log.contains(expected), "{log}");
        Ok(())
    }
}

/// Gives a release `bin/minarbot-launcher`: the launcher under test, or `script`.
pub fn ship_launcher(release: &Path, script: Option<&str>) -> Result<()> {
    let path = release.join("bin/minarbot-launcher");
    let body = script.map_or_else(
        || format!("#!/bin/sh\nexec '{BIN}' \"$@\"\n"),
        str::to_owned,
    );
    fs::write(&path, body)?;
    chmod(&path, 0o700)
}

pub fn compile(source: &str, binary: &Path, version: &str, mode: &str) -> Result<()> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(source);
    let output = std::process::Command::new("rustc")
        .args(["-O", "-o"])
        .arg(binary)
        .arg(source)
        .env("MINARBOT_FIXTURE_VERSION", version)
        .env("MINARBOT_FIXTURE_MODE", mode)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "fixture compile: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(())
}

pub fn chunked_candidate(release: &Release) -> Result<()> {
    compile(
        "server.rs",
        &release.path.join("bin/minarbot-server"),
        &release.version,
        "healthy",
    )?;
    fs::write(release.path.join("version.txt"), &release.version)?;
    release.seal()
}

pub async fn until_step<T>(
    step: &str,
    mut check: impl AsyncFnMut(&mut String) -> Result<Option<T>>,
) -> Result<T> {
    let mut last = String::from("no attempts completed");
    timeout(WAIT, async {
        loop {
            if let Some(value) = check(&mut last).await? {
                return Ok(value);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| format!("{step} timed out after {}s (last: {last})", WAIT.as_secs()))?
}

pub async fn until<T>(mut check: impl AsyncFnMut() -> Result<Option<T>>) -> Result<T> {
    until_step("wait", async |_| check().await).await
}

pub async fn control(socket: &Path, request: &Value) -> Result<Value> {
    timeout(Duration::from_secs(5), async {
        let mut client = UnixStream::connect(socket).await?;
        client.write_all(format!("{request}\n").as_bytes()).await?;
        client.shutdown().await?;
        let mut bytes = Vec::new();
        client.read_to_end(&mut bytes).await?;
        let response: Value = serde_json::from_slice(&bytes)?;
        if let Some(error) = response["error"].as_str() {
            return Err(error.to_owned().into());
        }
        Ok(response)
    })
    .await?
}

pub async fn reject_control(socket: &Path, request: &Value, msg: &str) -> Result<String> {
    Ok(control(socket, request).await.err().ok_or(msg)?.to_string())
}

pub fn apply(release: &Release) -> Value {
    json!({"type":"apply","id":Uuid::new_v4().to_string(),"target":release.id,"version":release.version})
}

pub async fn terminate(mut child: Child, signal: Signal) -> Result<ExitStatus> {
    let id = child.id().ok_or("launcher already exited")?;
    assert!(child.try_wait()?.is_none());
    kill(Pid::from_raw(i32::try_from(id)?), signal)?;
    Ok(timeout(WAIT, child.wait()).await??)
}

pub fn chmod(path: impl AsRef<Path>, bits: u32) -> Result<()> {
    Ok(fs::set_permissions(path, fs::Permissions::from_mode(bits))?)
}

pub fn mode(path: impl AsRef<Path>) -> Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & 0o777)
}

pub fn data_value(f: &Fixture) -> Result<String> {
    Ok(Connection::open(f.data.join(DATABASE_NAME))?.query_row(
        "SELECT value FROM data",
        [],
        |row| row.get(0),
    )?)
}

/// The launcher state file, read without a running launcher.
pub fn state(f: &Fixture) -> Result<Value> {
    files::json(&f.data.join("update-state.json"))
}

pub fn marks(database: &Path, version: &str) -> Result<i64> {
    Ok(Connection::open(database)?.query_row(
        "SELECT count(*) FROM data WHERE value=?",
        [format!("written by {version}")],
        |row| row.get(0),
    )?)
}

pub fn user_version(database: &Path) -> Result<i64> {
    Ok(Connection::open(database)?.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

/// A scratch install with probation `probation_ms`, running `first` (mode) as 1.0.0.
pub async fn install(
    probation_ms: u64,
    first: &str,
) -> Result<(Fixture, Release, tokio::process::Child)> {
    let mut f = Fixture::new(false)?;
    f.probation_ms = Some(probation_ms);
    f.settings["trialTimeoutMs"] = json!(10_000);
    f.save()?;
    let release = f.publish("1.0.0", first)?;
    files::select(&f.releases, "current", &release.id)?;
    let running = f.start(BIN)?;
    f.ready(&release.version).await?;
    Ok((f, release, running))
}

pub async fn update(f: &Fixture, version: &str, mode: &str) -> Result<Release> {
    let next = f.publish(version, mode)?;
    control(&f.socket(), &apply(&next)).await?;
    f.outcome("done").await?;
    Ok(next)
}

/// Waits for the last return to reach `status` through the control socket.
pub async fn returned(f: &Fixture, status: &str) -> Result<Value> {
    until_step(&format!("return {status}"), async |last| {
        let value = match f.status().await {
            Ok(value) => value,
            Err(error) => {
                *last = error.to_string();
                return Ok(None);
            }
        };
        *last = value["lastReturn"].to_string();
        Ok((value["lastReturn"]["status"] == status).then_some(value))
    })
    .await
}

/// Runs `launcher --config <config> <args>` to completion.
pub fn cli(f: &Fixture, launcher: &Path, args: &[&str]) -> Result<Output> {
    Ok(std::process::Command::new(launcher)
        .arg("--config")
        .arg(&f.config)
        .args(args)
        .env_clear()
        .envs(f.launcher_env())
        .output()?)
}
