use super::*;
use crate::computer::desktop_supervisor::cdp::Connection as Chrome;
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{sync::Semaphore, time::timeout};

static PREVIEWS: Semaphore = Semaphore::const_new(2);
const UNAVAILABLE: &str =
    "HTML preview requires Chrome or Chromium with a working process sandbox.";
const DIAGNOSTICS: &str = r#"<script>
(() => {
  const entries = [];
  Object.defineProperty(window, '__minarbotConsole', { value: entries });
  const record = (level, text) => {
    if (entries.length < 20) entries.push({ level, text: String(text).slice(0, 500) });
  };
  for (const method of ['log', 'info', 'warn', 'error']) {
    const original = console[method];
    console[method] = (...args) => {
      if (entries.length < 20) record(method === 'warn' ? 'warning' : method, args.slice(0, 5).map(String).join(' '));
      original.apply(console, args);
    };
  }
  addEventListener('error', event => record('error', event.message || 'Resource failed to load'), true);
  addEventListener('unhandledrejection', event => record('error', event.reason));
  addEventListener('securitypolicyviolation', event => record('warning', 'Blocked by policy: ' + event.violatedDirective));
})();
</script>"#;

async fn assets(source: &str) -> Result<String> {
    let mut html = source.to_owned();
    for (url, digest) in LIBRARIES.into_iter().zip(LIBRARY_DIGESTS) {
        if source.contains(url) {
            let bytes = crate::turns::web::pinned_script(url).await?;
            if format!("{:x}", Sha256::digest(&bytes)) != digest {
                return Err(error(
                    502,
                    "Pinned HTML preview script failed integrity verification.",
                ));
            }
            let data = format!("data:text/javascript;base64,{}", STANDARD.encode(bytes));
            // Replace one copy per dependency to bound expanded markup.
            html = html.replacen(url, &data, 1);
        }
    }
    Ok(html)
}

pub(super) async fn capture(source: String, width: u64, appearance: &str) -> Result<Value> {
    let _permit = PREVIEWS
        .try_acquire()
        .map_err(|_| error(429, "HTML previews are busy. Try again shortly."))?;
    timeout(Duration::from_secs(15), async {
        let html = assets(&source).await?;
        run(
            &document(&format!("{DIAGNOSTICS}{html}"), Some(appearance)),
            width,
            appearance,
        )
        .await
    })
    .await
    .map_err(|_| error(504, "HTML preview timed out."))?
}

/// Returns the enclosing `.app` bundle on macOS (for example
/// `/Applications/Google Chrome.app`) so headless Chrome can read its
/// frameworks and helper executables inside Seatbelt.
fn macos_app_bundle(browser: &Path) -> Option<PathBuf> {
    for ancestor in browser.ancestors() {
        if ancestor
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

/// Builds the sandbox policy for headless Chrome HTML preview.
///
/// Security guarantees enforced on Linux (`bwrap`) and macOS (Seatbelt
/// `sandbox-exec`):
/// - No network access (no TCP, UDP, ICMP, or DNS). On macOS, Unix domain
///   sockets are allowed only inside the private scratch directory; `TMPDIR`
///   and Chromium's `MAC_CHROMIUM_TMPDIR` are pointed at that short scratch
///   directory so Chrome keeps its `com.google.Chrome.*` ProcessSingleton
///   socket strictly inside the sandbox and cannot reach `DARWIN_USER_TEMP_DIR`
///   or any other browser instance.
/// - No read of the owner's home directory, credentials, Keychain, other
///   agents' files, or Minarbot's data directory; only minimal system
///   libraries, macOS ICU/langid data, system fonts, the browser
///   bundle/installation, and the private scratch directory are readable.
/// - No write outside the private scratch directory (Linux: private `--tmpfs
///   /tmp`; macOS: private `TempDir` under `/tmp` with `HOME`/`TMPDIR`/
///   `MAC_CHROMIUM_TMPDIR` pointed there).
/// - On macOS, Seatbelt forbids nested `sandbox_init()`, so Chrome runs with
///   `--no-sandbox` and this outer Seatbelt policy carries the full isolation
///   guarantee (with an empirically minimized Mach allowlist excluding DNS,
///   networkd, Keychain, WindowServer, pasteboard, and POSIX shared memory).
/// - Time and output bounds: 15 s total timeout, 2 concurrent previews,
///   `MCP_PREVIEW_LIMIT` screenshot cap, and process-group kill on exit.
pub(crate) fn html_preview_sandbox_policy(
    browser: &Path,
    scratch: &Path,
) -> crate::sandbox::SandboxPolicy {
    use crate::sandbox::{LinuxMount, NetworkPolicy, SandboxPolicy};

    let mut policy = SandboxPolicy::new(NetworkPolicy::None)
        .read_system_macos()
        // POSIX shell required for the CDP pipe fd-duplication wrapper.
        .read_literal("/bin/sh")
        // macOS ICU and LanguageIdentifier tables read by Foundation/AppKit at Chrome startup.
        .read_subpath("/usr/share/icu")
        .read_subpath("/usr/share/langid")
        // System-wide installed fonts for HTML text rendering (never `/Library` as a whole).
        .read_subpath("/Library/Fonts")
        .write_subpath(scratch)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8");

    if let Some(bundle) = macos_app_bundle(browser) {
        policy = policy.read_subpath(bundle);
    } else {
        policy = policy.read_literal(browser);
        for prefix in ["/opt/homebrew", "/usr/local"] {
            if browser.starts_with(prefix) {
                for dir in crate::sandbox::macos_tools::package_prefix_read_paths(Path::new(prefix))
                {
                    policy = policy.read_subpath(dir);
                }
            }
        }
    }

    policy.macos_extras.chrome_ipc = true;
    policy
        .macos_extras
        .unix_socket_subpaths
        .push(scratch.to_path_buf());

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
        LinuxMount::Dev("/dev".into()),
        LinuxMount::Proc("/proc".into()),
        LinuxMount::Tmpfs("/tmp".into()),
    ];
    for path in ["/opt/google/chrome", "/etc/fonts"] {
        if Path::new(path).is_dir() {
            policy.linux_mounts.push(LinuxMount::RoBind {
                source: path.into(),
                dest: path.into(),
            });
        }
    }

    if cfg!(target_os = "macos") {
        let scratch_str = scratch.to_string_lossy().into_owned();
        policy = policy
            .cwd(scratch)
            .env("HOME", scratch_str.clone())
            .env("TMPDIR", scratch_str.clone())
            // Chromium's `base::GetTempDir()` on macOS checks `MAC_CHROMIUM_TMPDIR`
            // before `NSTemporaryDirectory()` (`DARWIN_USER_TEMP_DIR`), confining
            // its `com.google.Chrome.*` ProcessSingleton socket to `scratch`.
            .env("MAC_CHROMIUM_TMPDIR", scratch_str);
    } else {
        policy = policy.env("HOME", "/tmp");
    }
    policy
}

async fn run(html: &str, width: u64, appearance: &str) -> Result<Value> {
    let (_scratch, mut chrome, mut child) = spawn_chrome()?;
    let result = capture_page(&mut chrome, html, width, appearance).await;
    child.kill_group();
    let _ = child.0.kill().await;
    result
}

fn spawn_chrome() -> Result<(tempfile::TempDir, Chrome, crate::sandbox::SandboxChild)> {
    let report = crate::host_prerequisites::check_fresh();
    if let Some(problem) = report.html_preview_problem() {
        return Err(error(503, problem));
    }
    let browser_path = report
        .browser
        .html_preview_path
        .as_deref()
        .ok_or_else(|| error(503, UNAVAILABLE))?;
    let browser = browser_path
        .to_str()
        .ok_or_else(|| error(503, UNAVAILABLE))?;

    // On macOS, place the private scratch directory under `/tmp` with a short
    // prefix so Chrome's `<scratch>/com.google.Chrome.XXXXXX/SingletonSocket`
    // stays well below macOS's 104-byte Unix domain socket `sun_path` limit.
    let scratch = if cfg!(target_os = "macos") {
        tempfile::Builder::new()
            .prefix("mb-")
            .tempdir_in("/tmp")
            .or_else(|_| tempfile::tempdir())
            .map_err(|_| Failure::storage())?
    } else {
        tempfile::tempdir().map_err(|_| Failure::storage())?
    };
    let scratch_path = crate::sandbox::canonical_path(scratch.path());
    let profile_dir = if cfg!(target_os = "macos") {
        let dir = scratch_path.join("p");
        std::fs::create_dir_all(&dir).map_err(|_| Failure::storage())?;
        dir.to_string_lossy().into_owned()
    } else {
        "/tmp/profile".to_owned()
    };
    let policy = html_preview_sandbox_policy(browser_path, &scratch_path);
    let mut command = policy
        .command("/bin/sh", &[])
        .map_err(|_| error(503, UNAVAILABLE))?;
    command.stderr(Stdio::null());
    let chrome = Chrome::configure(&mut command, browser).map_err(|_| error(503, UNAVAILABLE))?;
    command.args([
        "--headless",
        &format!("--user-data-dir={profile_dir}"),
        "--disable-dev-shm-usage",
        "--disable-gpu",
        "--disable-background-networking",
        "--disable-extensions",
        "--no-first-run",
        "--hide-scrollbars",
    ]);
    if cfg!(target_os = "macos") {
        // macOS Seatbelt does not allow nested sandbox_init(); Chrome's inner
        // renderer sandbox fails inside sandbox-exec, so the outer Seatbelt
        // profile carries the full filesystem, Mach, and network isolation.
        command.arg("--no-sandbox");
    }
    let child = crate::sandbox::SandboxChild(
        command
            .arg("about:blank")
            .spawn()
            .map_err(|_| error(503, UNAVAILABLE))?,
    );
    Ok((scratch, chrome, child))
}

async fn capture_page(
    chrome: &mut Chrome,
    html: &str,
    width: u64,
    appearance: &str,
) -> Result<Value> {
    let start = |_: crate::computer::desktop_supervisor::cdp::Error| error(503, UNAVAILABLE);
    let fail = |_: crate::computer::desktop_supervisor::cdp::Error| {
        error(422, "Chrome could not finish the HTML preview.")
    };
    let targets = chrome
        .call(None, "Target.getTargets", json!({}))
        .await
        .map_err(start)?;
    let target = targets["targetInfos"]
        .as_array()
        .and_then(|targets| targets.iter().find(|t| t["type"] == "page"))
        .and_then(|t| t["targetId"].as_str())
        .ok_or_else(|| error(503, UNAVAILABLE))?;
    let attach = chrome
        .call(
            None,
            "Target.attachToTarget",
            json!({"targetId":target,"flatten":true}),
        )
        .await
        .map_err(start)?;
    let session = Some(
        attach["sessionId"]
            .as_str()
            .ok_or_else(|| error(503, UNAVAILABLE))?,
    );
    chrome
        .call(
            session,
            "Emulation.setDeviceMetricsOverride",
            json!({"width":width,"height":80,"deviceScaleFactor":1,"mobile":false}),
        )
        .await
        .map_err(fail)?;
    chrome
        .call(
            session,
            "Emulation.setEmulatedMedia",
            json!({"features":[{"name":"prefers-color-scheme","value":appearance}]}),
        )
        .await
        .map_err(fail)?;
    let tree = chrome
        .call(session, "Page.getFrameTree", json!({}))
        .await
        .map_err(fail)?;
    chrome
        .call(
            session,
            "Page.setDocumentContent",
            json!({"frameId":tree["frameTree"]["frame"]["id"],"html":html}),
        )
        .await
        .map_err(fail)?;
    let measured = chrome.call(session, "Runtime.evaluate", json!({
        "expression": "(async () => { await document.fonts.ready; await new Promise(resolve => setTimeout(resolve, 150)); const root = document.documentElement; return { height: Math.ceil(root.scrollHeight > root.clientHeight ? root.scrollHeight : root.getBoundingClientRect().height), console: window.__minarbotConsole }; })()",
        "awaitPromise":true,"returnByValue":true,
    })).await.map_err(fail)?;
    let measurement = &measured["result"]["value"];
    let height = measurement["height"]
        .as_u64()
        .filter(|height| *height > 0)
        .ok_or_else(|| error(422, "HTML preview could not measure the page."))?;
    let captured = height.clamp(80, 2000);
    chrome
        .call(
            session,
            "Emulation.setDeviceMetricsOverride",
            json!({"width":width,"height":captured,"deviceScaleFactor":1,"mobile":false}),
        )
        .await
        .map_err(fail)?;
    let png = chrome
        .call(
            session,
            "Page.captureScreenshot",
            json!({"format":"png","fromSurface":true}),
        )
        .await
        .map_err(fail)?;
    let data = png["data"]
        .as_str()
        .filter(|s| s.len() <= MCP_PREVIEW_LIMIT - 64 * 1024)
        .ok_or_else(|| error(413, "HTML preview screenshot exceeds the size limit."))?;
    let console = measurement["console"]
        .as_array()
        .into_iter()
        .flatten()
        .take(20)
        .filter_map(|entry| {
            let level = entry["level"]
                .as_str()
                .filter(|level| matches!(*level, "log" | "info" | "warning" | "error"))?;
            let text: String = entry["text"].as_str()?.chars().take(500).collect();
            Some(json!({"level":level,"text":text}))
        })
        .collect::<Vec<_>>();
    Ok(
        json!({"width":width,"contentHeight":height,"capturedHeight":captured,"consoleMessages":console,"screenshot":{"mimeType":"image/png","data":data,"width":width,"height":captured}}),
    )
}
