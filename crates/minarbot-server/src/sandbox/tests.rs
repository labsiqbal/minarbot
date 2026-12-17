use super::*;
use std::path::Path;

#[test]
fn seatbelt_profile_for_all_four_policies_matches_security_contract() -> crate::db::Result<()> {
    // 1. PDF text extraction policy
    let pdf = crate::files::preview::pdf_sandbox_policy(
        Path::new("/opt/homebrew/bin/pdftotext"),
        Path::new("/private/tmp/pdf-scratch"),
    );
    let pdf_sbpl = seatbelt::profile(&pdf)?;
    assert_balanced_sexp(&pdf_sbpl)?;
    assert!(pdf_sbpl.starts_with("(version 1)\n(deny default)"));
    assert!(pdf_sbpl.contains("(literal \"/opt/homebrew/bin/pdftotext\")"));
    assert!(pdf_sbpl.contains("(subpath \"/opt/homebrew\")"));
    assert!(pdf_sbpl.contains("(subpath \"/private/tmp/pdf-scratch\")"));
    assert!(!pdf_sbpl.contains("(allow network-"));
    assert!(!pdf_sbpl.contains("(allow mach-lookup"));
    assert!(!pdf_sbpl.contains("/Users"));
    assert_eq!(
        seatbelt::ulimit_wrapper(&pdf.limits).as_deref(),
        Some("ulimit -t 3 -f 20480 -n 64; exec \"$@\"")
    );

    // 2. HTML preview policy
    let html = crate::files::rich_html::html_preview_sandbox_policy(
        Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
        Path::new("/private/tmp/html-scratch"),
        Some(PathBuf::from("/private/var/folders/xy/abc/T")),
    );
    let html_sbpl = seatbelt::profile(&html)?;
    assert_balanced_sexp(&html_sbpl)?;
    assert!(html_sbpl.starts_with("(version 1)\n(deny default)"));
    assert!(html_sbpl.contains("(subpath \"/Applications/Google Chrome.app\")"));
    assert!(html_sbpl.contains("(subpath \"/private/tmp/html-scratch\")"));
    assert!(html_sbpl.contains("(allow ipc-posix-shm*)"));
    assert!(html_sbpl.contains("(global-name-prefix \"com.google.Chrome.\")"));
    // Never grants unrestricted mach-lookup, IP networking, DNS, or Keychain.
    assert!(!html_sbpl.contains("(allow mach-lookup)"));
    assert!(!html_sbpl.contains("(allow network-outbound)"));
    assert!(!html_sbpl.contains("mDNSResponder"));
    assert!(!html_sbpl.contains("SecurityServer"));
    assert!(!html_sbpl.contains("/Users"));
    assert!(html_sbpl.contains(
        r#"^/private/var/folders/xy/abc/T/(com\.google\.Chrome|org\.chromium\.Chromium|com\.brave\.Browser)\.[^/]+(/.*)?$"#
    ));

    // 3. CodeGraph policy (read-only stdio vs writable sync)
    let cg_ro = crate::mcp::codegraph::codegraph_sandbox_policy(
        Path::new("/Users/alice/bin/minarbot-server"),
        Path::new("/Users/alice/work/repo"),
        Path::new("/Users/alice/.local/share/minarbot/state.codegraph-v1/abc"),
        Path::new("/private/tmp/cg-scratch"),
        false,
    );
    let cg_ro_sbpl = seatbelt::profile(&cg_ro)?;
    assert_balanced_sexp(&cg_ro_sbpl)?;
    let (ro_read, ro_write) = cg_ro_sbpl
        .split_once("(allow file-write*")
        .ok_or("missing write block")?;
    assert!(ro_read.contains("(literal \"/Users/alice/bin/minarbot-server\")"));
    assert!(ro_read.contains("(subpath \"/Users/alice/work/repo\")"));
    assert!(
        ro_read.contains("(subpath \"/Users/alice/.local/share/minarbot/state.codegraph-v1/abc\")")
    );
    // Neither the home dir nor the parent data dir is exposed; project and cache are read-only.
    assert!(!ro_read.contains("(subpath \"/Users/alice\")"));
    assert!(!ro_read.contains("(subpath \"/Users/alice/.local/share/minarbot\")"));
    assert!(!ro_write.contains("/Users/alice/work/repo"));
    assert!(!ro_write.contains("state.codegraph-v1/abc"));
    assert!(ro_write.contains("(subpath \"/private/tmp/cg-scratch\")"));
    assert!(!cg_ro_sbpl.contains("(allow network-"));

    let cg_rw = crate::mcp::codegraph::codegraph_sandbox_policy(
        Path::new("/Users/alice/bin/minarbot-server"),
        Path::new("/Users/alice/work/repo"),
        Path::new("/Users/alice/.local/share/minarbot/state.codegraph-v1/abc"),
        Path::new("/private/tmp/cg-scratch"),
        true,
    );
    let cg_rw_sbpl = seatbelt::profile(&cg_rw)?;
    assert_balanced_sexp(&cg_rw_sbpl)?;
    let (_, rw_write) = cg_rw_sbpl
        .split_once("(allow file-write*")
        .ok_or("missing write block")?;
    assert!(!rw_write.contains("/Users/alice/work/repo"));
    assert!(rw_write
        .contains("(subpath \"/Users/alice/.local/share/minarbot/state.codegraph-v1/abc\")"));

    // 4. run_shell policy (read-only vs writable workspace)
    let sh_ro = crate::turns::shell::shell_sandbox_policy(
        Path::new("/Users/alice/work/repo"),
        Path::new("/Users/alice/work/repo/sub"),
        false,
        Path::new("/private/tmp/sh-scratch"),
    );
    let sh_ro_sbpl = seatbelt::profile(&sh_ro)?;
    assert_balanced_sexp(&sh_ro_sbpl)?;
    let (sh_ro_read, sh_ro_write) = sh_ro_sbpl
        .split_once("(allow file-write*")
        .ok_or("missing write block")?;
    assert!(sh_ro_read.contains("(subpath \"/Users/alice/work/repo\")"));
    assert!(!sh_ro_write.contains("/Users/alice/work/repo"));
    assert!(sh_ro_write.contains("(subpath \"/private/tmp/sh-scratch\")"));
    assert!(!sh_ro_sbpl.contains("(allow network-"));

    let sh_rw = crate::turns::shell::shell_sandbox_policy(
        Path::new("/Users/alice/work/repo"),
        Path::new("/Users/alice/work/repo"),
        true,
        Path::new("/private/tmp/sh-scratch"),
    );
    let sh_rw_sbpl = seatbelt::profile(&sh_rw)?;
    assert_balanced_sexp(&sh_rw_sbpl)?;
    let (_, sh_rw_write) = sh_rw_sbpl
        .split_once("(allow file-write*")
        .ok_or("missing write block")?;
    assert!(sh_rw_write.contains("(subpath \"/Users/alice/work/repo\")"));
    assert!(sh_rw_write.contains("(subpath \"/private/tmp/sh-scratch\")"));
    assert!(!sh_rw_sbpl.contains("(allow network-"));
    Ok(())
}

#[test]
fn seatbelt_escapes_hostile_paths_without_breaking_sexp_structure() -> crate::db::Result<()> {
    let hostile = [
        "/tmp/with space/dir",
        "/tmp/with\"quote/dir",
        "/tmp/with(paren)and)close",
        "/tmp/with\\backslash",
        "/tmp/with;semicolon",
        "/tmp/with\nnewline",
        "/tmp/inject\") (allow file-read* (subpath \"/Users\")) (literal \"/tmp",
    ];
    for path in hostile {
        let p = Path::new(path);
        for policy in [
            crate::files::preview::pdf_sandbox_policy(Path::new("/opt/homebrew/bin/pdftotext"), p),
            crate::files::rich_html::html_preview_sandbox_policy(
                Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
                p,
                Some(p.to_path_buf()),
            ),
            crate::mcp::codegraph::codegraph_sandbox_policy(
                Path::new("/usr/local/bin/minarbot-server"),
                p,
                p,
                p,
                true,
            ),
            crate::turns::shell::shell_sandbox_policy(p, p, true, p),
        ] {
            let profile = seatbelt::profile(&policy)
                .map_err(|e| format!("profile failed for {path}: {e}"))?;
            assert!(profile.starts_with("(version 1)\n(deny default)"));
            assert!(
                !profile.contains("(subpath \"/Users\")"),
                "injection leaked into profile:\n{profile}"
            );
            assert_balanced_sexp(&profile)?;
        }
    }

    // Relative paths and NUL/control characters must be rejected.
    let relative = SandboxPolicy::new(NetworkPolicy::None).read_subpath("relative/path");
    assert!(seatbelt::profile(&relative).is_err());

    let ctrl = SandboxPolicy::new(NetworkPolicy::None).read_subpath("/tmp/bad\x07bell");
    assert!(seatbelt::profile(&ctrl).is_err());

    let nul = SandboxPolicy::new(NetworkPolicy::None).read_subpath("/tmp/bad\0nul");
    assert!(seatbelt::profile(&nul).is_err());
    Ok(())
}

#[test]
fn bwrap_args_preserve_mounts_env_cwd_and_prlimit() -> crate::db::Result<()> {
    let policy = crate::files::preview::pdf_sandbox_policy(
        Path::new("/usr/bin/pdftotext"),
        Path::new("/tmp"),
    );
    let args = bwrap::args(&policy, "/usr/bin/pdftotext", &["-".into(), "-".into()]);
    assert!(args.starts_with(&[
        "--unshare-all".to_owned(),
        "--die-with-parent".to_owned(),
        "--new-session".to_owned(),
        "--clearenv".to_owned(),
    ]));
    assert!(args.contains(&"/usr/bin/prlimit".to_owned()));
    assert!(args.contains(&"--as=268435456".to_owned()));
    assert!(args.contains(&"--cpu=3".to_owned()));
    assert!(args.contains(&"--fsize=10485760".to_owned()));
    assert!(args.contains(&"--nofile=64".to_owned()));
    assert!(args.contains(&"--nproc=16".to_owned()));
    assert!(args.ends_with(&["/usr/bin/pdftotext".to_owned(), "-".into(), "-".into()]));
    Ok(())
}

fn assert_balanced_sexp(profile: &str) -> crate::db::Result<()> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for ch in profile.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Err(format!("unbalanced ')' in Seatbelt profile:\n{profile}").into());
                }
            }
            _ => {}
        }
    }
    if in_string || depth != 0 {
        return Err(format!(
            "unbalanced Seatbelt profile (in_string={in_string}, depth={depth}):\n{profile}"
        )
        .into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos_enforcement {
    use super::*;
    use std::fs;

    async fn run_in_policy(
        policy: &SandboxPolicy,
        script: &str,
    ) -> crate::db::Result<(bool, String)> {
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
        let (ok, out) = run_in_policy(policy, &format!("cat '{}'", home_secret.display())).await?;
        assert!(
            !ok && !out.contains("HOME_SENTINEL"),
            "{label}: reading home secret unexpectedly succeeded: {out}"
        );

        let (ok, out) =
            run_in_policy(policy, &format!("printf x > '{}'", outside_write.display())).await?;
        assert!(
            !ok && !outside_write.exists(),
            "{label}: writing outside allowed path unexpectedly succeeded: {out}"
        );

        let (ok, out) = run_in_policy(
            policy,
            "/usr/bin/python3 -c \"import socket; s=socket.socket(); s.settimeout(1); s.connect(('1.1.1.1', 80))\"",
        )
        .await?;
        assert!(!ok, "{label}: outbound TCP unexpectedly succeeded: {out}");

        let (ok, out) = run_in_policy(
            policy,
            "/usr/bin/python3 -c \"import socket; socket.getaddrinfo('example.com', 80)\"",
        )
        .await?;
        assert!(!ok, "{label}: DNS lookup unexpectedly succeeded: {out}");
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
                "printf 'pdf-ok' > '{}/ok.txt' && cat '{}/ok.txt'",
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
        let html_scratch = tempfile::tempdir()?;
        let html_scratch_path = canonical_path(html_scratch.path());
        let browser = crate::host_prerequisites::html_preview_browser().unwrap_or_else(|| {
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        });
        let html_policy = crate::files::rich_html::html_preview_sandbox_policy(
            &browser,
            &html_scratch_path,
            seatbelt::darwin_user_temp_dir(),
        );
        assert_common_denials("html_preview", &html_policy, &home_secret, &outside_write).await?;
        let (ok, out) = run_in_policy(
            &html_policy,
            &format!(
                "printf 'html-ok' > '{}/ok.txt' && cat '{}/ok.txt'",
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
        let (ok, out) =
            run_in_policy(&cg_ro, &format!("cat '{}/app.ts'", cg_root_path.display())).await?;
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
                "printf sync-ok > '{}/ok.db' && cat '{}/ok.db'",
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
}
