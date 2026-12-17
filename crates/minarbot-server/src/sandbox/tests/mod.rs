mod agents;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_agents;
#[cfg(target_os = "macos")]
mod macos_net;

use super::*;
use std::path::Path;

pub(super) fn assert_process_info_hardening(label: &str, sbpl: &str) -> crate::db::Result<()> {
    let lines: Vec<&str> = sbpl.lines().collect();
    let deny_proc_info = lines
        .iter()
        .position(|line| *line == "(deny process-info*)")
        .ok_or_else(|| format!("{label}: missing `(deny process-info*)`:\n{sbpl}"))?;
    let allow_same_sandbox = lines
        .iter()
        .position(|line| *line == "(allow process-info* (target same-sandbox))")
        .ok_or_else(|| {
            format!("{label}: missing `(allow process-info* (target same-sandbox))`:\n{sbpl}")
        })?;
    assert!(
        deny_proc_info < allow_same_sandbox,
        "{label}: `(deny process-info*)` must precede `(allow process-info* (target same-sandbox))`:\n{sbpl}"
    );

    let allow_sysctl = lines
        .iter()
        .position(|line| *line == "(allow sysctl-read)")
        .ok_or_else(|| format!("{label}: missing `(allow sysctl-read)`:\n{sbpl}"))?;
    let deny_kern_proc = lines
        .iter()
        .position(|line| *line == "(deny sysctl-read (sysctl-name-prefix \"kern.proc\"))")
        .ok_or_else(|| {
            format!(
                "{label}: missing `(deny sysctl-read (sysctl-name-prefix \"kern.proc\"))`:\n{sbpl}"
            )
        })?;
    assert!(
        allow_sysctl < deny_kern_proc,
        "{label}: `(deny sysctl-read (sysctl-name-prefix \"kern.proc\"))` must follow `(allow sysctl-read)`:\n{sbpl}"
    );
    Ok(())
}

#[test]
fn seatbelt_base_profile_denies_outside_process_info_and_kern_proc_sysctl() -> crate::db::Result<()>
{
    let minimal = SandboxPolicy::new(NetworkPolicy::None);
    let minimal_sbpl = seatbelt::profile(&minimal)?;
    assert_balanced_sexp(&minimal_sbpl)?;
    assert_process_info_hardening("minimal", &minimal_sbpl)?;
    Ok(())
}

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
    assert!(pdf_sbpl.contains("(subpath \"/opt/homebrew/Cellar\")"));
    assert!(pdf_sbpl.contains("(subpath \"/opt/homebrew/lib\")"));
    assert!(!pdf_sbpl.contains("(subpath \"/opt/homebrew\")"));
    assert!(!pdf_sbpl.contains("/opt/homebrew/etc"));
    assert!(!pdf_sbpl.contains("/opt/homebrew/var"));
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
    );
    let html_sbpl = seatbelt::profile(&html)?;
    assert_balanced_sexp(&html_sbpl)?;
    assert!(html_sbpl.starts_with("(version 1)\n(deny default)"));
    assert!(html_sbpl.contains("(subpath \"/Applications/Google Chrome.app\")"));
    assert!(html_sbpl.contains("(subpath \"/private/tmp/html-scratch\")"));
    assert!(html_sbpl.contains("(subpath \"/Library/Fonts\")"));
    assert!(html_sbpl.contains("(subpath \"/usr/share/icu\")"));
    assert!(html_sbpl.contains("(subpath \"/usr/share/langid\")"));
    // No POSIX shared memory, no DARWIN_USER_TEMP_DIR regex, no /private/var/db.
    assert!(!html_sbpl.contains("ipc-posix-shm"));
    assert!(!html_sbpl.contains("(regex #"));
    assert!(!html_sbpl.contains("var/folders"));
    assert!(!html_sbpl.contains("/private/var/db"));
    // Exact Mach register and lookup allowlists so any future addition is deliberate.
    let expected_mach_register = "(allow mach-register\n  (global-name-prefix \"com.google.Chrome.\")\n  (global-name-prefix \"org.chromium.\")\n  (global-name-prefix \"com.brave.Browser.\"))";
    let expected_mach_lookup = "(allow mach-lookup\n  (global-name-prefix \"com.google.Chrome.\")\n  (global-name-prefix \"org.chromium.\")\n  (global-name-prefix \"com.brave.Browser.\")\n  (global-name \"com.apple.coreservices.launchservicesd\")\n  (global-name \"com.apple.system.notification_center\"))";
    assert_eq!(
        extract_sexp_block(&html_sbpl, "(allow mach-register")?,
        expected_mach_register
    );
    assert_eq!(
        extract_sexp_block(&html_sbpl, "(allow mach-lookup")?,
        expected_mach_lookup
    );
    // Unix sockets are confined strictly to the private scratch directory.
    assert!(html_sbpl.contains(
        "(allow network-bind (local unix-socket (subpath \"/private/tmp/html-scratch\")))"
    ));
    assert!(html_sbpl.contains(
        "(allow network-inbound (local unix-socket (subpath \"/private/tmp/html-scratch\")))"
    ));
    assert!(html_sbpl.contains(
        "(allow network-outbound (remote unix-socket (subpath \"/private/tmp/html-scratch\")))"
    ));
    assert_eq!(html_sbpl.matches("(allow network-").count(), 3);
    // Never grants unrestricted mach-lookup, IP networking, DNS, Keychain, or WindowServer.
    assert!(!html_sbpl.contains("(allow mach-lookup)"));
    assert!(!html_sbpl.contains("(allow network-outbound)"));
    assert!(!html_sbpl.contains("mDNSResponder"));
    assert!(!html_sbpl.contains("SecurityServer"));
    assert!(!html_sbpl.contains("windowserver"));
    assert!(!html_sbpl.contains("/Users"));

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

    // Every rendered profile must enforce process-info and kern.proc sysctl
    // hardening, and never grant broad system subtrees (`/Library`,
    // `/private/etc`, `/etc`, `/sbin`, `/dev`, `/usr`, `/private/var/db`).
    for (label, sbpl) in [
        ("pdf", &pdf_sbpl),
        ("html", &html_sbpl),
        ("codegraph-ro", &cg_ro_sbpl),
        ("codegraph-rw", &cg_rw_sbpl),
        ("run_shell-ro", &sh_ro_sbpl),
        ("run_shell-rw", &sh_rw_sbpl),
    ] {
        assert_process_info_hardening(label, sbpl)?;
        for forbidden in [
            "(subpath \"/Library\")",
            "(subpath \"/private/etc\")",
            "(subpath \"/etc\")",
            "(subpath \"/sbin\")",
            "(subpath \"/dev\")",
            "(subpath \"/usr\")",
            "(subpath \"/private/var/db\")",
            "/Library/Keychains",
            "/Library/Preferences",
            "/Library/Application Support",
            "/Library/LaunchDaemons",
            "/Library/Managed Preferences",
        ] {
            assert!(
                !sbpl.contains(forbidden),
                "{label} profile must not grant {forbidden}:\n{sbpl}"
            );
        }
    }
    Ok(())
}

#[test]
fn pdf_policy_covers_homebrew_cellar_and_user_local_prefix() -> crate::db::Result<()> {
    // Homebrew Apple Silicon symlink resolves into /opt/homebrew/Cellar/...
    // Safe subdirectories are granted without exposing /opt/homebrew root, etc, or var.
    let cellar_bin = Path::new("/opt/homebrew/Cellar/poppler/25.03.0/bin/pdftotext");
    let brew = crate::files::preview::pdf_sandbox_policy(cellar_bin, Path::new("/private/tmp/s"));
    let brew_sbpl = seatbelt::profile(&brew)?;
    assert!(brew_sbpl.contains("(subpath \"/opt/homebrew/Cellar\")"));
    assert!(brew_sbpl.contains("(subpath \"/opt/homebrew/lib\")"));
    assert!(brew_sbpl.contains("(subpath \"/opt/homebrew/opt\")"));
    assert!(brew_sbpl.contains("(subpath \"/opt/homebrew/share\")"));
    assert!(!brew_sbpl.contains("(subpath \"/opt/homebrew\")"));
    assert!(!brew_sbpl.contains("/opt/homebrew/etc"));
    assert!(!brew_sbpl.contains("/opt/homebrew/var"));
    assert!(brew_sbpl.contains("(literal \"/opt/homebrew/Cellar/poppler/25.03.0/bin/pdftotext\")"));
    assert!(!brew_sbpl.contains("/Library"));

    // User-local Poppler (e.g. conda/micromamba under a home dir) grants only lib and share.
    let scratch = tempfile::tempdir()?;
    let prefix = canonical_path(scratch.path()).join("tools/poppler");
    std::fs::create_dir_all(prefix.join("bin"))?;
    std::fs::create_dir_all(prefix.join("lib"))?;
    std::fs::create_dir_all(prefix.join("share"))?;
    let local_bin = prefix.join("bin/pdftotext");
    let local = crate::files::preview::pdf_sandbox_policy(&local_bin, Path::new("/private/tmp/s"));
    let local_sbpl = seatbelt::profile(&local)?;
    assert!(local_sbpl.contains(&format!("(literal \"{}\")", local_bin.display())));
    assert!(local_sbpl.contains(&format!("(subpath \"{}\")", prefix.join("lib").display())));
    assert!(local_sbpl.contains(&format!("(subpath \"{}\")", prefix.join("share").display())));
    assert!(!local_sbpl.contains(&format!(
        "(subpath \"{}\")",
        canonical_path(scratch.path()).display()
    )));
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
fn macos_dev_tool_surface_and_path_filtering_exclude_secrets_and_unreadable_dirs(
) -> crate::db::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path());
    let home = root.join("alice");
    let brew = root.join("homebrew");
    let xcode_dev = root.join("Applications/Xcode.app/Contents/Developer");

    for dir in [
        home.join(".cargo/bin"),
        home.join(".rustup"),
        home.join(".local/bin"),
        home.join(".ssh"),
        home.join("private-bin"),
        brew.join("bin"),
        brew.join("Cellar"),
        brew.join("lib"),
        brew.join("etc"),
        brew.join("var"),
        xcode_dev.clone(),
    ] {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(home.join(".cargo/credentials.toml"), "token = 'secret'")?;
    std::fs::write(brew.join("etc/redis.conf"), "requirepass secret")?;

    let surface = macos_tools::dev_tool_surface(
        Some(&home),
        &std::collections::HashMap::new(),
        Some(&xcode_dev),
        &[brew.as_path()],
    );
    let policy = crate::turns::shell::shell_sandbox_policy_with_tools(
        &root.join("ws"),
        &root.join("ws"),
        false,
        &root.join("scratch"),
        "",
        &surface,
    );
    let sbpl = seatbelt::profile(&policy)?;
    assert_balanced_sexp(&sbpl)?;

    // Allowed tool locations
    assert!(sbpl.contains(&format!(
        "(subpath \"{}\")",
        home.join(".cargo/bin").display()
    )));
    assert!(sbpl.contains(&format!("(subpath \"{}\")", home.join(".rustup").display())));
    assert!(sbpl.contains(&format!("(subpath \"{}\")", brew.join("bin").display())));
    assert!(sbpl.contains(&format!("(subpath \"{}\")", brew.join("Cellar").display())));
    assert!(sbpl.contains(&format!("(subpath \"{}\")", brew.join("lib").display())));
    assert!(sbpl.contains(&format!(
        "(subpath \"{}\")",
        root.join("Applications/Xcode.app").display()
    )));
    assert_eq!(
        surface.rustup_home.as_deref(),
        Some(home.join(".rustup").as_path())
    );

    // Forbidden parent / secret directories
    for forbidden in [
        format!("(subpath \"{}\")", home.display()),
        format!("(subpath \"{}\")", home.join(".cargo").display()),
        format!("(subpath \"{}\")", home.join(".ssh").display()),
        format!("(subpath \"{}\")", brew.display()),
        format!("(subpath \"{}\")", brew.join("etc").display()),
        format!("(subpath \"{}\")", brew.join("var").display()),
        format!("(subpath \"{}\")", root.join("Applications").display()),
    ] {
        assert!(
            !sbpl.contains(&forbidden),
            "dev tool surface must not grant {forbidden}:\n{sbpl}"
        );
    }

    // PATH filters out unreadable directories and keeps readable ones.
    let raw_path = format!(
        "{}:{}:{}:{}:relative/bin:/usr/bin:/bin",
        home.join("private-bin").display(),
        brew.join("etc").display(),
        brew.join("bin").display(),
        home.join(".cargo/bin").display(),
    );
    let filtered = macos_tools::sandbox_path(&raw_path, &surface.read_roots, &[]);
    let entries: Vec<&str> = filtered.split(':').collect();
    assert!(entries.contains(&brew.join("bin").to_str().ok_or("brew bin")?));
    assert!(entries.contains(&home.join(".cargo/bin").to_str().ok_or("cargo bin")?));
    assert!(entries.contains(&"/usr/bin"));
    assert!(entries.contains(&"/bin"));
    assert!(!entries.iter().any(|e| e.contains("private-bin")));
    assert!(!entries.iter().any(|e| e.ends_with("/etc")));
    assert!(!entries.contains(&"relative/bin"));

    // PrivateScratch removes staged private files on drop.
    let staged_file;
    {
        let scratch = macos_tools::PrivateScratch::new(true)?;
        let priv_dir = scratch.path().join("private");
        std::fs::create_dir(&priv_dir)?;
        staged_file = priv_dir.join("value");
        std::fs::write(&staged_file, "SECRET_TO_WIPE")?;
        assert!(staged_file.is_file());
    }
    assert!(!staged_file.exists());
    Ok(())
}

#[test]
fn private_scratch_wipe_never_follows_symlinks_into_outside_files() -> crate::db::Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let outside = tempfile::tempdir()?;
    let outside_file = outside.path().join("keep.txt");
    let outside_sub = outside.path().join("subdir");
    let outside_nested = outside_sub.join("nested.txt");
    std::fs::create_dir(&outside_sub)?;
    std::fs::write(&outside_file, "OUTSIDE_FILE_MUST_SURVIVE")?;
    std::fs::set_permissions(&outside_file, std::fs::Permissions::from_mode(0o644))?;
    std::fs::write(&outside_nested, "OUTSIDE_NESTED_MUST_SURVIVE")?;

    // 1. Symlink to an outside file and symlink to an outside directory inside
    // `private`, alongside a read-only regular file inside `private`.
    let readonly_staged;
    {
        let scratch = macos_tools::PrivateScratch::new(true)?;
        let priv_dir = scratch.path().join("private");
        std::fs::create_dir(&priv_dir)?;
        symlink(&outside_file, priv_dir.join("escape-file"))?;
        symlink(&outside_sub, priv_dir.join("escape-dir"))?;
        readonly_staged = priv_dir.join("ro-secret");
        std::fs::write(&readonly_staged, "READONLY_SECRET")?;
        std::fs::set_permissions(&readonly_staged, std::fs::Permissions::from_mode(0o400))?;
    }
    assert!(!readonly_staged.exists());
    assert_eq!(
        std::fs::read_to_string(&outside_file)?,
        "OUTSIDE_FILE_MUST_SURVIVE"
    );
    assert_eq!(
        std::fs::metadata(&outside_file)?.permissions().mode() & 0o777,
        0o644
    );
    assert_eq!(
        std::fs::read_to_string(&outside_nested)?,
        "OUTSIDE_NESTED_MUST_SURVIVE"
    );

    // 2. `private` itself replaced by a symlink to an outside directory must
    // not be descended into or wiped.
    {
        let scratch = macos_tools::PrivateScratch::new(true)?;
        symlink(&outside_sub, scratch.path().join("private"))?;
    }
    assert_eq!(
        std::fs::read_to_string(&outside_nested)?,
        "OUTSIDE_NESTED_MUST_SURVIVE"
    );
    Ok(())
}

#[test]
fn seatbelt_local_tcp_ports_renders_exact_tcp_rules_without_ip_or_wildcards(
) -> crate::db::Result<()> {
    let two_endpoints = SandboxPolicy::new(NetworkPolicy::LocalTcpPorts {
        outbound: vec![49290, 49291],
        bind_inbound: vec![],
    });
    let sbpl = seatbelt::profile(&two_endpoints)?;
    assert_balanced_sexp(&sbpl)?;
    assert_process_info_hardening("local-tcp-two", &sbpl)?;
    assert!(sbpl.contains("(remote tcp \"localhost:49290\")"));
    assert!(sbpl.contains("(remote tcp \"localhost:49291\")"));
    assert!(!sbpl.contains("(remote ip "));
    assert!(!sbpl.contains("localhost:*"));
    assert!(!sbpl.contains("(allow network-bind"));
    assert!(!sbpl.contains("(allow network-inbound"));
    assert!(!sbpl.contains("mDNSResponder"));

    let with_bind = SandboxPolicy::new(NetworkPolicy::LocalTcpPorts {
        outbound: vec![49290, 49291, 49292],
        bind_inbound: vec![49292],
    });
    let sbpl_bind = seatbelt::profile(&with_bind)?;
    assert_balanced_sexp(&sbpl_bind)?;
    assert!(sbpl_bind.contains("(allow network-bind\n  (local tcp \"localhost:49292\"))"));
    assert!(sbpl_bind.contains("(allow network-inbound\n  (local tcp \"localhost:49292\"))"));
    assert!(!sbpl_bind.contains("(local tcp \"localhost:49290\")"));
    assert!(!sbpl_bind.contains("(remote ip "));
    assert!(!sbpl_bind.contains("localhost:*"));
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

pub(super) fn extract_sexp_block<'a>(profile: &'a str, header: &str) -> crate::db::Result<&'a str> {
    let start = profile
        .find(header)
        .ok_or_else(|| format!("missing block `{header}` in Seatbelt profile:\n{profile}"))?;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in profile[start..].char_indices() {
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
                if depth == 0 {
                    return Ok(&profile[start..start + offset + 1]);
                }
            }
            _ => {}
        }
    }
    Err(format!("unterminated block `{header}` in Seatbelt profile").into())
}

pub(super) fn assert_balanced_sexp(profile: &str) -> crate::db::Result<()> {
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
