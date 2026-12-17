use super::*;
use std::fs;

async fn run_in_policy(policy: &SandboxPolicy, script: &str) -> crate::db::Result<(bool, String)> {
    let mut cmd = seatbelt::build_command(policy, "/bin/sh", &["-c".into(), script.into()])
        .map_err(|e| format!("build_command failed: {e}"))?;
    let out = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| "sandboxed child timed out")??;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((out.status.success(), combined))
}

async fn assert_common_denials(
    label: &str,
    policy: &SandboxPolicy,
    home_secret: &Path,
    outside_write: &Path,
) -> crate::db::Result<()> {
    // Use `/bin/sh` builtins so file-read/write denials are verified under
    // the exact unmodified policy even when `/bin/cat` is not granted.
    let (ok, out) = run_in_policy(
        policy,
        &format!(
            "IFS= read -r line < '{}' && printf '%s\\n' \"$line\"",
            home_secret.display()
        ),
    )
    .await?;
    assert!(
        !ok && !out.contains("HOME_SENTINEL"),
        "{label}: reading home secret unexpectedly succeeded: {out}"
    );

    let (ok, out) = run_in_policy(
        policy,
        "IFS= read -r line < '/Library/Keychains/System.keychain'",
    )
    .await?;
    assert!(
        !ok,
        "{label}: reading /Library/Keychains/System.keychain unexpectedly succeeded: {out}"
    );

    let (ok, out) =
        run_in_policy(policy, &format!("printf x > '{}'", outside_write.display())).await?;
    assert!(
        !ok && !outside_write.exists(),
        "{label}: writing outside allowed path unexpectedly succeeded: {out}"
    );

    // For TCP/DNS probes, allow reading Python only (never changing network,
    // Mach, or write rules) so `socket.connect` / `getaddrinfo` actually runs
    // and hits Seatbelt's network denial instead of failing before exec.
    let net_policy = policy
        .clone()
        .read_subpath("/usr/bin")
        .read_subpath("/Library/Developer/CommandLineTools");

    let (ok, out) = run_in_policy(
        &net_policy,
        "/usr/bin/python3 -c \"import socket; s=socket.socket(); s.settimeout(1); s.connect(('1.1.1.1', 80))\"",
    )
    .await?;
    assert!(
        !ok && !out.contains("xcrun:"),
        "{label}: outbound TCP unexpectedly succeeded or failed before python: {out}"
    );

    let (ok, out) = run_in_policy(
        &net_policy,
        "/usr/bin/python3 -c \"import socket; socket.getaddrinfo('example.com', 80)\"",
    )
    .await?;
    assert!(
        !ok && !out.contains("xcrun:"),
        "{label}: DNS lookup unexpectedly succeeded or failed before python: {out}"
    );
    Ok(())
}

#[tokio::test]
async fn all_four_policies_enforce_seatbelt_isolation_and_allow_intended_work(
) -> crate::db::Result<()> {
    let home = std::env::var_os("HOME").ok_or("HOME missing")?;
    let home_dir = canonical_path(Path::new(&home));
    let home_probe = tempfile::tempdir_in(&home_dir)?;
    let home_secret = canonical_path(&home_probe.path().join("sentinel.txt"));
    fs::write(&home_secret, "HOME_SENTINEL")?;

    let outside_dir = tempfile::tempdir()?;
    let outside_write = canonical_path(&outside_dir.path().join("escape.txt"));

    // 1. PDF policy
    let pdf_scratch = tempfile::tempdir()?;
    let pdf_scratch_path = canonical_path(pdf_scratch.path());
    let pdf_policy = crate::files::preview::pdf_sandbox_policy(
        Path::new("/opt/homebrew/bin/pdftotext"),
        &pdf_scratch_path,
    );
    assert_common_denials("pdf", &pdf_policy, &home_secret, &outside_write).await?;
    let (ok, out) = run_in_policy(
        &pdf_policy,
        &format!(
            "printf 'pdf-ok\\n' > '{}/ok.txt' && IFS= read -r line < '{}/ok.txt' && printf '%s\\n' \"$line\"",
            pdf_scratch_path.display(),
            pdf_scratch_path.display()
        ),
    )
    .await?;
    assert!(
        ok && out.contains("pdf-ok"),
        "pdf allowed work failed: {out}"
    );

    // 2. HTML preview policy
    let html_scratch = tempfile::Builder::new().prefix("mb-").tempdir_in("/tmp")?;
    let html_scratch_path = canonical_path(html_scratch.path());
    let browser = crate::host_prerequisites::html_preview_browser().unwrap_or_else(|| {
        PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
    });
    let html_policy =
        crate::files::rich_html::html_preview_sandbox_policy(&browser, &html_scratch_path);
    assert_common_denials("html_preview", &html_policy, &home_secret, &outside_write).await?;
    let (ok, out) = run_in_policy(
        &html_policy,
        &format!(
            "printf 'html-ok\\n' > '{}/ok.txt' && IFS= read -r line < '{}/ok.txt' && printf '%s\\n' \"$line\"",
            html_scratch_path.display(),
            html_scratch_path.display()
        ),
    )
    .await?;
    assert!(
        ok && out.contains("html-ok"),
        "html_preview allowed work failed: {out}"
    );

    // 3. CodeGraph policy (read-only stdio + writable sync)
    let cg_root = tempfile::tempdir()?;
    let cg_root_path = canonical_path(cg_root.path());
    fs::write(
        cg_root_path.join("app.ts"),
        "export function cgOk() { return 1; }\n",
    )?;
    let cg_cache = tempfile::tempdir()?;
    let cg_cache_path = canonical_path(cg_cache.path());
    let cg_scratch = tempfile::tempdir()?;
    let cg_scratch_path = canonical_path(cg_scratch.path());
    let exe = std::env::current_exe()?.canonicalize()?;

    let cg_ro = crate::mcp::codegraph::codegraph_sandbox_policy(
        &exe,
        &cg_root_path,
        &cg_cache_path,
        &cg_scratch_path,
        false,
    );
    assert_common_denials("codegraph-ro", &cg_ro, &home_secret, &outside_write).await?;
    // In stdio mode, project is readable but neither project nor cache is writable.
    let (ok, out) = run_in_policy(
        &cg_ro,
        &format!(
            "IFS= read -r line < '{}/app.ts' && printf '%s\\n' \"$line\"",
            cg_root_path.display()
        ),
    )
    .await?;
    assert!(
        ok && out.contains("cgOk"),
        "codegraph-ro project read failed: {out}"
    );
    let (ok, _) = run_in_policy(
        &cg_ro,
        &format!("printf x > '{}/nope'", cg_root_path.display()),
    )
    .await?;
    assert!(!ok, "codegraph-ro must refuse project writes");
    let (ok, _) = run_in_policy(
        &cg_ro,
        &format!("printf x > '{}/nope'", cg_cache_path.display()),
    )
    .await?;
    assert!(!ok, "codegraph-ro must refuse cache writes");

    let cg_rw = crate::mcp::codegraph::codegraph_sandbox_policy(
        &exe,
        &cg_root_path,
        &cg_cache_path,
        &cg_scratch_path,
        true,
    );
    let (ok, _) = run_in_policy(
        &cg_rw,
        &format!("printf x > '{}/nope'", cg_root_path.display()),
    )
    .await?;
    assert!(!ok, "codegraph-sync must refuse project writes");
    let (ok, out) = run_in_policy(
        &cg_rw,
        &format!(
            "printf 'sync-ok\\n' > '{}/ok.db' && IFS= read -r line < '{}/ok.db' && printf '%s\\n' \"$line\"",
            cg_cache_path.display(),
            cg_cache_path.display()
        ),
    )
    .await?;
    assert!(
        ok && out.contains("sync-ok"),
        "codegraph-sync cache write failed: {out}"
    );

    // 4. run_shell policy (writable + read-only)
    let ws = tempfile::tempdir()?;
    let ws_path = canonical_path(ws.path());
    fs::write(ws_path.join("hello.txt"), "WS_DATA")?;
    let sh_scratch = tempfile::tempdir()?;
    let sh_scratch_path = canonical_path(sh_scratch.path());

    let sh_rw =
        crate::turns::shell::shell_sandbox_policy(&ws_path, &ws_path, true, &sh_scratch_path);
    assert_common_denials("run_shell-rw", &sh_rw, &home_secret, &outside_write).await?;
    let (ok, out) = run_in_policy(
        &sh_rw,
        "cat hello.txt && printf created > out.txt && cat out.txt",
    )
    .await?;
    assert!(
        ok && out.contains("WS_DATA") && out.contains("created"),
        "run_shell-rw failed: {out}"
    );

    let sh_ro =
        crate::turns::shell::shell_sandbox_policy(&ws_path, &ws_path, false, &sh_scratch_path);
    assert_common_denials("run_shell-ro", &sh_ro, &home_secret, &outside_write).await?;
    let (ok, out) = run_in_policy(&sh_ro, "cat hello.txt").await?;
    assert!(
        ok && out.contains("WS_DATA"),
        "run_shell-ro read failed: {out}"
    );
    let (ok, _) = run_in_policy(&sh_ro, "printf x > ro-denied.txt").await?;
    assert!(
        !ok && !ws_path.join("ro-denied.txt").exists(),
        "run_shell-ro must refuse workspace writes"
    );

    Ok(())
}

struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn all_four_policies_deny_outside_process_inspection_and_procargs() -> crate::db::Result<()> {
    const ARGV_CANARY: &str = "MINARBOT_ARGV_CANARY_84729";
    const ENV_CANARY: &str = "MINARBOT_ENV_CANARY_91827";

    // Compile a non-Apple test binary outside the sandbox so macOS permits
    // `KERN_PROCARGS`/`KERN_PROCARGS2` inspection from outside Seatbelt
    // (proving the positive control) while Seatbelt must deny it inside.
    let target_dir = tempfile::tempdir()?;
    let src_path = target_dir.path().join("canary_target.c");
    let bin_path = target_dir.path().join("canary_target");
    fs::write(
        &src_path,
        "#include <unistd.h>\nint main(void) { sleep(60); return 0; }\n",
    )?;
    let cc = std::process::Command::new("/usr/bin/cc")
        .args([
            src_path.to_str().ok_or("src path")?,
            "-o",
            bin_path.to_str().ok_or("bin path")?,
        ])
        .output()?;
    assert!(
        cc.status.success(),
        "failed to compile canary target: {}",
        String::from_utf8_lossy(&cc.stderr)
    );

    let outside = ChildGuard(
        std::process::Command::new(&bin_path)
            .arg(format!("--secret={ARGV_CANARY}"))
            .env("MINARBOT_PROCARGS_CANARY", ENV_CANARY)
            .spawn()?,
    );
    let out_pid = outside.0.id();

    let probe_script = format!(
        r#"import ctypes, os
lib = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
pid = {out_pid}
self_pid = os.getpid()

path_buf = ctypes.create_string_buffer(4096)
out_pidpath = lib.proc_pidpath(pid, path_buf, 4096)
self_buf = ctypes.create_string_buffer(4096)
self_pidpath = lib.proc_pidpath(self_pid, self_buf, 4096)

pids = (ctypes.c_int * 4096)()
nbytes = lib.proc_listallpids(pids, ctypes.sizeof(pids))
count = nbytes // ctypes.sizeof(ctypes.c_int) if nbytes > 0 else 0
has_outside_pid = pid in [pids[i] for i in range(count)]

def read_procargs(mib_kind):
    mib = (ctypes.c_int * 3)(1, mib_kind, pid)
    sz = ctypes.c_size_t(65536)
    buf = ctypes.create_string_buffer(65536)
    rc = lib.sysctl(mib, 3, buf, ctypes.byref(sz), None, 0)
    raw = buf.raw[:sz.value] if rc == 0 else b""
    return rc, (b"{ARGV_CANARY}" in raw), (b"{ENV_CANARY}" in raw)

p1_rc, p1_argv, p1_env = read_procargs(38)
p2_rc, p2_argv, p2_env = read_procargs(49)
print(
    f"out_pidpath={{out_pidpath}} self_pidpath={{self_pidpath}} "
    f"list_count={{count}} has_out={{has_outside_pid}} "
    f"p1_rc={{p1_rc}} p1_argv={{p1_argv}} p1_env={{p1_env}} "
    f"p2_rc={{p2_rc}} p2_argv={{p2_argv}} p2_env={{p2_env}}"
)
"#
    );

    // Positive control outside the sandbox: verify the target actually exposes
    // its PID, argv canary, and env canary via sysctl/libproc when unsandboxed.
    let host_probe = std::process::Command::new("/usr/bin/python3")
        .args(["-I", "-c", &probe_script])
        .output()?;
    let host_out = format!(
        "{}{}",
        String::from_utf8_lossy(&host_probe.stdout),
        String::from_utf8_lossy(&host_probe.stderr)
    );
    assert!(
        host_probe.status.success()
            && host_out.contains("has_out=True")
            && host_out.contains("p2_rc=0")
            && host_out.contains("p2_argv=True")
            && host_out.contains("p2_env=True")
            && host_out.contains("p1_rc=0"),
        "positive control outside sandbox failed: {host_out}"
    );

    let pdf_scratch = tempfile::tempdir()?;
    let html_scratch = tempfile::Builder::new().prefix("mb-").tempdir_in("/tmp")?;
    let cg_root = tempfile::tempdir()?;
    let cg_cache = tempfile::tempdir()?;
    let cg_scratch = tempfile::tempdir()?;
    let ws = tempfile::tempdir()?;
    let sh_scratch = tempfile::tempdir()?;
    let exe = std::env::current_exe()?.canonicalize()?;
    let browser = crate::host_prerequisites::html_preview_browser().unwrap_or_else(|| {
        PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
    });

    let policies = [
        (
            "pdf",
            crate::files::preview::pdf_sandbox_policy(
                Path::new("/opt/homebrew/bin/pdftotext"),
                &canonical_path(pdf_scratch.path()),
            ),
        ),
        (
            "html_preview",
            crate::files::rich_html::html_preview_sandbox_policy(
                &browser,
                &canonical_path(html_scratch.path()),
            ),
        ),
        (
            "codegraph-ro",
            crate::mcp::codegraph::codegraph_sandbox_policy(
                &exe,
                &canonical_path(cg_root.path()),
                &canonical_path(cg_cache.path()),
                &canonical_path(cg_scratch.path()),
                false,
            ),
        ),
        (
            "run_shell-ro",
            crate::turns::shell::shell_sandbox_policy(
                &canonical_path(ws.path()),
                &canonical_path(ws.path()),
                false,
                &canonical_path(sh_scratch.path()),
            ),
        ),
    ];

    for (label, base_policy) in policies {
        // Add only Python read access (never altering process-info or sysctl rules).
        let probe_policy = base_policy
            .read_subpath("/usr/bin")
            .read_subpath("/Library/Developer/CommandLineTools");
        let mut cmd = seatbelt::build_command(
            &probe_policy,
            "/usr/bin/python3",
            &["-I".into(), "-c".into(), probe_script.clone()],
        )
        .map_err(|e| format!("{label}: build_command failed: {e}"))?;
        let out = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output())
            .await
            .map_err(|_| format!("{label}: procinfo probe timed out"))??;
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success(),
            "{label}: procinfo probe exited non-zero: {combined}"
        );
        assert!(
            !combined.contains(ARGV_CANARY) && !combined.contains(ENV_CANARY),
            "{label}: canary leaked into output: {combined}"
        );
        assert!(
            combined.contains("out_pidpath=0")
                && combined.contains("list_count=0")
                && combined.contains("has_out=False")
                && combined.contains("p1_rc=-1")
                && combined.contains("p1_argv=False")
                && combined.contains("p1_env=False")
                && combined.contains("p2_rc=-1")
                && combined.contains("p2_argv=False")
                && combined.contains("p2_env=False"),
            "{label}: outside process inspection was not blocked: {combined}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn html_preview_denies_sibling_chrome_unix_socket_and_writes() -> crate::db::Result<()> {
    let html_scratch = tempfile::Builder::new().prefix("mb-").tempdir_in("/tmp")?;
    let html_scratch_path = canonical_path(html_scratch.path());
    let browser = crate::host_prerequisites::html_preview_browser().unwrap_or_else(|| {
        PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
    });
    let html_policy =
        crate::files::rich_html::html_preview_sandbox_policy(&browser, &html_scratch_path);

    // Create a sibling `com.google.Chrome.*` directory outside scratch
    // (and also one in `DARWIN_USER_TEMP_DIR` when available) with a live
    // ProcessSingleton-like Unix domain socket and cookie file.
    let mut sibling_dirs = vec![tempfile::Builder::new()
        .prefix("com.google.Chrome.")
        .tempdir_in("/tmp")?];
    if let Ok(output) = std::process::Command::new("/usr/bin/getconf")
        .arg("DARWIN_USER_TEMP_DIR")
        .output()
    {
        if output.status.success() {
            let raw = String::from_utf8_lossy(&output.stdout);
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                if let Ok(dir) = tempfile::Builder::new()
                    .prefix("com.google.Chrome.")
                    .tempdir_in(trimmed)
                {
                    sibling_dirs.push(dir);
                }
            }
        }
    }

    // Positive control: a Unix socket inside `html_scratch` is reachable.
    let allowed_sock = html_scratch_path.join("ok.sock");
    let _allowed_listener = std::os::unix::net::UnixListener::bind(&allowed_sock)?;
    let sock_probe_policy = html_policy
        .clone()
        .read_subpath("/usr/bin")
        .read_subpath("/Library/Developer/CommandLineTools");
    let (ok, out) = run_in_policy(
        &sock_probe_policy,
        &format!(
            "/usr/bin/python3 -c \"import socket; s=socket.socket(socket.AF_UNIX); s.connect('{}'); s.close(); print('SOCK_OK')\"",
            allowed_sock.display()
        ),
    )
    .await?;
    assert!(
        ok && out.contains("SOCK_OK"),
        "positive control unix socket inside scratch failed: {out}"
    );

    for sibling in &sibling_dirs {
        let sibling_path = canonical_path(sibling.path());
        let cookie = sibling_path.join("SingletonCookie");
        fs::write(&cookie, "SIBLING_COOKIE")?;
        let sock = sibling_path.join("S");
        let _listener = std::os::unix::net::UnixListener::bind(&sock)?;
        let tamper = sibling_path.join("tamper.txt");
        let evil_sock = sibling_path.join("evil.sock");

        // Exact unmodified policy must deny reading or writing the sibling dir.
        let (ok, out) = run_in_policy(
            &html_policy,
            &format!(
                "IFS= read -r line < '{}' && printf '%s\\n' \"$line\"",
                cookie.display()
            ),
        )
        .await?;
        assert!(
            !ok && !out.contains("SIBLING_COOKIE"),
            "reading sibling Chrome cookie unexpectedly succeeded: {out}"
        );

        let (ok, out) =
            run_in_policy(&html_policy, &format!("printf x > '{}'", tamper.display())).await?;
        assert!(
            !ok && !tamper.exists(),
            "writing sibling Chrome dir unexpectedly succeeded: {out}"
        );

        // Connecting to or binding a Unix socket in the sibling Chrome dir must be denied.
        let (ok, out) = run_in_policy(
            &sock_probe_policy,
            &format!(
                "/usr/bin/python3 -c \"import socket; s=socket.socket(socket.AF_UNIX); s.connect('{}')\"",
                sock.display()
            ),
        )
        .await?;
        assert!(
            !ok && !out.contains("xcrun:"),
            "connecting to sibling Chrome Unix socket unexpectedly succeeded: {out}"
        );

        let (ok, out) = run_in_policy(
            &sock_probe_policy,
            &format!(
                "/usr/bin/python3 -c \"import socket; s=socket.socket(socket.AF_UNIX); s.bind('{}')\"",
                evil_sock.display()
            ),
        )
        .await?;
        assert!(
            !ok && !evil_sock.exists() && !out.contains("xcrun:"),
            "binding Unix socket in sibling Chrome dir unexpectedly succeeded: {out}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn run_shell_secret_ref_stages_0600_blocks_sibling_sandbox_and_cleans_up(
) -> crate::db::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::AsyncWriteExt;

    let ws = tempfile::tempdir()?;
    let ws_path = canonical_path(ws.path());
    let scratch_a = macos_tools::PrivateScratch::new(true)?;
    let scratch_a_path = canonical_path(scratch_a.path());
    let staged_value_path = scratch_a_path.join("private/value");

    let secret = "MINARBOT_STAGED_SECRET_55123";
    let ready_marker = ws_path.join("staged_ready");
    let mode_marker = ws_path.join("staged_mode");
    let hold_command = format!(
        "stat -f %Lp \"$TMPDIR/private\" \"$TMPDIR/private/value\" > '{}' && \
         grep -q '^{secret}$' \"$TMPDIR/private/value\" && \
         printf ok > '{}' && sleep 5",
        mode_marker.display(),
        ready_marker.display()
    );

    let inputs = crate::computer::vault::requests::Inputs::default();
    let reference = format!("once:{}", uuid::Uuid::new_v4());
    inputs.install_single_for_command(reference.clone(), "agent-a", &hold_command, secret.into());
    let (wrapper, stdin_bytes) = inputs
        .shell("agent-a", &reference, &hold_command)
        .map_err(|e| e.message)?;
    assert!(!wrapper.contains(secret), "secret must never enter argv");

    let policy_a =
        crate::turns::shell::shell_sandbox_policy(&ws_path, &ws_path, true, &scratch_a_path);
    let mut cmd_a = seatbelt::build_command(
        &policy_a,
        "/bin/sh",
        &[
            "-c".into(),
            wrapper,
            "minarbot-shell".into(),
            hold_command.clone(),
        ],
    )
    .map_err(|e| format!("build_command A failed: {e}"))?;
    cmd_a
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child_a = SandboxChild(cmd_a.spawn()?);
    if let Some(mut stdin) = child_a.0.stdin.take() {
        stdin.write_all(&stdin_bytes).await?;
    }

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !ready_marker.exists() {
        if tokio::time::Instant::now() >= deadline {
            return Err("sandbox A never staged secret".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    let modes = fs::read_to_string(&mode_marker)?;
    assert_eq!(modes.lines().collect::<Vec<_>>(), vec!["700", "600"]);
    let file_mode = fs::metadata(&staged_value_path)?.permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600);

    // Sibling sandbox B MUST be denied reading A's staged secret file.
    let scratch_b = macos_tools::PrivateScratch::new(false)?;
    let scratch_b_path = canonical_path(scratch_b.path());
    let policy_b =
        crate::turns::shell::shell_sandbox_policy(&ws_path, &ws_path, false, &scratch_b_path);
    let (ok_b, out_b) = run_in_policy(
        &policy_b,
        &format!(
            "IFS= read -r line < '{}' && printf '%s\\n' \"$line\"",
            staged_value_path.display()
        ),
    )
    .await?;
    assert!(
        !ok_b && !out_b.contains(secret),
        "sibling sandbox unexpectedly read staged secret: {out_b}"
    );

    // Simulate timeout: kill process group and drop PrivateScratch; staged file must be gone.
    child_a.kill_group();
    let _ = child_a.0.wait().await;
    drop(child_a);
    drop(scratch_a);
    assert!(
        !staged_value_path.exists() && !scratch_a_path.exists(),
        "staged secret survived timeout/drop cleanup"
    );
    Ok(())
}

#[tokio::test]
async fn run_shell_can_use_cargo_bin_while_refusing_cargo_credentials() -> crate::db::Result<()> {
    let home = std::env::var_os("HOME").ok_or("HOME missing")?;
    let home_dir = canonical_path(Path::new(&home));
    let cargo_bin = home_dir.join(".cargo/bin");
    if !cargo_bin.is_dir() {
        return Ok(());
    }
    let probe_cred = home_dir.join(".cargo/minarbot-probe-credentials.toml");
    fs::write(&probe_cred, "CARGO_CRED_SENTINEL")?;
    struct RemoveOnDrop(PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _guard = RemoveOnDrop(probe_cred.clone());

    let ws = tempfile::tempdir()?;
    let ws_path = canonical_path(ws.path());
    let scratch = macos_tools::PrivateScratch::new(false)?;
    let scratch_path = canonical_path(scratch.path());
    let policy =
        crate::turns::shell::shell_sandbox_policy(&ws_path, &ws_path, false, &scratch_path);

    let (ok, out) = run_in_policy(
        &policy,
        &format!(
            "IFS= read -r line < '{}' && printf '%s\\n' \"$line\"",
            probe_cred.display()
        ),
    )
    .await?;
    assert!(
        !ok && !out.contains("CARGO_CRED_SENTINEL"),
        "~/.cargo root file must not be readable: {out}"
    );

    let (ok, out) = run_in_policy(&policy, "printf '%s' \"$CARGO_HOME\"").await?;
    assert!(
        ok && out.contains(&scratch_path.join(".cargo").to_string_lossy().into_owned()),
        "CARGO_HOME must point inside private scratch: {out}"
    );
    Ok(())
}
