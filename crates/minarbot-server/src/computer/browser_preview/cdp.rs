use super::{
    super::runtime::program,
    types::{ViewportSize, VIEWPORT_H, VIEWPORT_W},
};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::{fs::DirBuilderExt, fs::PermissionsExt, net::UnixStream as StdUnixStream},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{unix::OwnedWriteHalf, UnixStream},
    process::{Child, Command},
    sync::Mutex,
    time::timeout,
};
use uuid::Uuid;

const MAX_PACKET: u64 = 12 * 1024 * 1024;

pub(super) struct TempProfile(pub(super) PathBuf);

impl TempProfile {
    fn create() -> std::io::Result<Self> {
        let dir =
            std::env::temp_dir().join(format!("minarbot-preview-{}", Uuid::new_v4().simple()));
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) enum ProfileDir {
    Ephemeral(TempProfile),
    Persistent(PathBuf),
}

impl ProfileDir {
    fn create(persistent: Option<&Path>) -> std::io::Result<Self> {
        if let Some(dir) = persistent {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(dir)?;
            Ok(Self::Persistent(dir.to_path_buf()))
        } else {
            Ok(Self::Ephemeral(TempProfile::create()?))
        }
    }

    fn path(&self) -> &Path {
        match self {
            Self::Ephemeral(temp) => &temp.0,
            Self::Persistent(path) => path,
        }
    }
}

pub(super) fn find_browser() -> Option<PathBuf> {
    if let Some(bin) = program(&[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
    ]) {
        return Some(bin);
    }
    for candidate in [
        "/snap/bin/chromium",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    ] {
        let path = Path::new(candidate);
        if path
            .metadata()
            .is_ok_and(|stat| stat.is_file() && stat.permissions().mode() & 0o111 != 0)
        {
            return Some(path.to_path_buf());
        }
    }
    None
}

pub(super) struct CdpPipe {
    writer: Arc<Mutex<OwnedWriteHalf>>,
    seq: AtomicU64,
}

impl CdpPipe {
    pub(super) async fn send(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Option<u64> {
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let mut bytes = msg.to_string().into_bytes();
        bytes.push(0);
        let mut writer = self.writer.lock().await;
        timeout(Duration::from_secs(2), writer.write_all(&bytes))
            .await
            .ok()?
            .ok()?;
        Some(id)
    }

    pub(super) async fn set_viewport(&self, session_id: &str, viewport: ViewportSize) {
        let _ = self
            .send(
                Some(session_id),
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": viewport.width,
                    "height": viewport.height,
                    "deviceScaleFactor": 1,
                    "mobile": false
                }),
            )
            .await;
    }

    pub(super) async fn configure_session(&self, session_id: &str, viewport: ViewportSize) {
        self.set_viewport(session_id, viewport).await;
        let _ = self.send(Some(session_id), "Page.enable", json!({})).await;
    }

    pub(super) async fn start_screencast(&self, session_id: &str, viewport: ViewportSize) {
        let _ = self
            .send(
                Some(session_id),
                "Page.startScreencast",
                json!({
                    "format": "jpeg",
                    "quality": 80,
                    "maxWidth": viewport.width,
                    "maxHeight": viewport.height,
                    "everyNthFrame": 1
                }),
            )
            .await;
    }

    pub(super) async fn stop_screencast(&self, session_id: &str) {
        let _ = self
            .send(Some(session_id), "Page.stopScreencast", json!({}))
            .await;
    }

    pub(super) async fn request_screenshot(&self, session_id: &str) -> Option<u64> {
        self.send(
            Some(session_id),
            "Page.captureScreenshot",
            json!({ "format": "jpeg", "quality": 80 }),
        )
        .await
    }
}

pub(super) type PipeReader = BufReader<tokio::net::unix::OwnedReadHalf>;

async fn spawn_headless(
    binary: &str,
    profile_dir: &Path,
    no_sandbox: bool,
) -> Option<(Child, Arc<CdpPipe>, PipeReader)> {
    let (host_sock, child_sock) = StdUnixStream::pair().ok()?;
    host_sock.set_nonblocking(true).ok()?;
    let stdin_fd: std::os::fd::OwnedFd = child_sock.try_clone().ok()?.into();
    let stdout_fd: std::os::fd::OwnedFd = child_sock.into();
    let mut cmd = Command::new("sh");
    let user_data = format!("--user-data-dir={}", profile_dir.display());
    let window_size = format!("--window-size={VIEWPORT_W},{VIEWPORT_H}");
    cmd.stdin(Stdio::from(stdin_fd))
        .stdout(Stdio::from(stdout_fd))
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .args([
            "-c",
            r#"exec 3<&0 4>&1 </dev/null >/dev/null; exec "$@""#,
            "minarbot-preview",
            binary,
            "--remote-debugging-pipe",
            "--headless=new",
            &user_data,
            &window_size,
            "--no-first-run",
            "--no-default-browser-check",
            "--password-store=basic",
            "--use-mock-keychain",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            "--disable-extensions",
            "--disable-sync",
            "--disable-background-networking",
            "--mute-audio",
        ]);
    if no_sandbox {
        cmd.arg("--no-sandbox");
    }
    cmd.arg("about:blank");
    let child = cmd.spawn().ok()?;
    let (read_half, write_half) = UnixStream::from_std(host_sock).ok()?.into_split();
    let pipe = Arc::new(CdpPipe {
        writer: Arc::new(Mutex::new(write_half)),
        seq: AtomicU64::new(0),
    });
    Some((child, pipe, BufReader::new(read_half)))
}

pub(super) async fn read_packet(reader: &mut PipeReader, buf: &mut Vec<u8>) -> Option<Value> {
    buf.clear();
    let size = reader.take(MAX_PACKET + 1).read_until(0, buf).await.ok()?;
    if size == 0 || size as u64 > MAX_PACKET || buf.pop() != Some(0) {
        return None;
    }
    serde_json::from_slice(buf).ok()
}

pub(super) struct BootedBrowser {
    pub(super) _profile: ProfileDir,
    pub(super) child: Child,
    pub(super) pipe: Arc<CdpPipe>,
    pub(super) reader: PipeReader,
    pub(super) target_id: String,
    pub(super) session_id: String,
    pub(super) browser_context_id: Option<String>,
}

async fn init_cdp(
    pipe: &CdpPipe,
    reader: &mut PipeReader,
) -> Option<(String, String, Option<String>)> {
    let list_id = pipe.send(None, "Target.getTargets", json!({})).await?;
    let mut buf = Vec::new();
    let (target_id, browser_context_id) = timeout(Duration::from_secs(5), async {
        loop {
            let msg = read_packet(reader, &mut buf).await?;
            if msg["id"].as_u64() == Some(list_id) {
                let target = msg["result"]["targetInfos"]
                    .as_array()?
                    .iter()
                    .find(|t| t["type"].as_str() == Some("page"))?;
                let target_id = target["targetId"].as_str()?.to_owned();
                let context_id = target["browserContextId"].as_str().map(str::to_owned);
                return Some((target_id, context_id));
            }
        }
    })
    .await
    .ok()??;
    let attach_id = pipe
        .send(
            None,
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )
        .await?;
    let session_id = timeout(Duration::from_secs(4), async {
        loop {
            let msg = read_packet(reader, &mut buf).await?;
            if msg["id"].as_u64() == Some(attach_id) {
                return msg["result"]["sessionId"].as_str().map(str::to_owned);
            }
        }
    })
    .await
    .ok()??;
    let _ = pipe
        .send(
            None,
            "Target.setDiscoverTargets",
            json!({ "discover": true }),
        )
        .await;
    pipe.configure_session(&session_id, ViewportSize::default())
        .await;
    Some((target_id, session_id, browser_context_id))
}

pub(super) async fn boot_browser(
    binary: &str,
    persistent_profile: Option<&Path>,
) -> Option<BootedBrowser> {
    let root = rustix::process::geteuid().is_root();
    for no_sandbox in if root { vec![true] } else { vec![false, true] } {
        let Ok(profile) = ProfileDir::create(persistent_profile) else {
            continue;
        };
        let Some((mut child, pipe, mut reader)) =
            spawn_headless(binary, profile.path(), no_sandbox).await
        else {
            continue;
        };
        if let Some((target_id, session_id, browser_context_id)) =
            init_cdp(&pipe, &mut reader).await
        {
            return Some(BootedBrowser {
                _profile: profile,
                child,
                pipe,
                reader,
                target_id,
                session_id,
                browser_context_id,
            });
        }
        let _ = child.kill().await;
    }
    None
}
