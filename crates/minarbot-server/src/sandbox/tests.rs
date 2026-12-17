use super::*;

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
        let policy = SandboxPolicy::new(NetworkPolicy::None)
            .read_system_macos()
            .write_subpath(path);
        let profile = seatbelt::profile(&policy).map_err(|e| format!("profile failed: {e}"))?;
        assert!(profile.starts_with("(version 1)\n(deny default)"));
        // Verify no unescaped injection escaped into a standalone allow rule.
        assert!(
            !profile.contains("(subpath \"/Users\")"),
            "injection leaked into profile:\n{profile}"
        );
        // Verify every line's parentheses outside quoted strings stay balanced.
        assert_balanced_sexp(&profile)?;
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
fn seatbelt_profile_for_chrome_scopes_mach_and_temp_dir_and_escapes_regex() -> crate::db::Result<()>
{
    let mut policy = SandboxPolicy::new(NetworkPolicy::None)
        .read_system_macos()
        .read_subpath("/Applications/Google Chrome.app")
        .write_subpath("/private/tmp/scratch.(1)+[2]");
    policy.macos_extras.chrome_ipc = true;
    policy
        .macos_extras
        .unix_socket_subpaths
        .push(PathBuf::from("/private/tmp/scratch.(1)+[2]"));
    policy.macos_extras.chrome_darwin_temp_dir =
        Some(PathBuf::from("/private/var/folders/a+b(c)/T"));

    let profile = seatbelt::profile(&policy)?;
    assert_balanced_sexp(&profile)?;
    assert!(profile.contains("(deny default)"));
    assert!(profile.contains("(allow ipc-posix-shm*)"));
    assert!(profile.contains("(global-name-prefix \"com.google.Chrome.\")"));
    // Never grants unrestricted mach-lookup or IP networking.
    assert!(!profile.contains("(allow mach-lookup)"));
    assert!(!profile.contains("(allow network-outbound)"));
    assert!(!profile.contains("mDNSResponder"));
    assert!(!profile.contains("SecurityServer"));
    // Regex metacharacters in DARWIN_USER_TEMP_DIR are escaped.
    assert!(profile.contains(r#"^/private/var/folders/a\+b\(c\)/T/(com\.google\.Chrome|"#));
    Ok(())
}

#[test]
fn bwrap_args_preserve_mounts_env_cwd_and_prlimit() -> crate::db::Result<()> {
    let mut policy = SandboxPolicy::new(NetworkPolicy::None)
        .cwd("/tmp")
        .env("LANG", "C.UTF-8")
        .limits(ResourceLimits {
            address_space_bytes: Some(268_435_456),
            cpu_seconds: Some(3),
            file_size_bytes: Some(10_485_760),
            nofile: Some(64),
            nproc: Some(16),
        });
    policy.linux_mounts = vec![
        LinuxMount::RoBind {
            source: "/usr/bin/pdftotext".into(),
            dest: "/usr/bin/pdftotext".into(),
        },
        LinuxMount::Tmpfs("/tmp".into()),
    ];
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

    let ulimit = seatbelt::ulimit_wrapper(&policy.limits).ok_or("expected ulimit wrapper")?;
    assert_eq!(ulimit, "ulimit -t 3 -f 20480 -n 64; exec \"$@\"");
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
