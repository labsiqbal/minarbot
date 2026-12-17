use super::*;

#[test]
fn a_sandboxed_agent_never_runs_without_its_sandbox() {
    let wrapped = (PathBuf::from(BWRAP), vec!["--".to_owned()]);
    assert_eq!(
        sandboxed_launch(Some(wrapped.clone()), None).ok(),
        Some(wrapped)
    );
    for missing in [
        NOT_SUPPORTED,
        NO_BWRAP,
        NO_NAMESPACES,
        macos::NO_SANDBOX_EXEC,
        macos::SEATBELT_BLOCKED,
    ] {
        let refused = sandboxed_launch::<(PathBuf, Vec<String>)>(None, Some(missing)).err();
        assert_eq!(
            refused.map(|failure| (failure.status, failure.message)),
            Some((503, missing.message.to_owned()))
        );
    }
    assert!(sandboxed_launch::<(PathBuf, Vec<String>)>(None, None).is_err());
}

#[test]
fn the_refusal_names_what_the_host_lacks() {
    assert_eq!(missing_on(false, true, || true), Some(NOT_SUPPORTED));
    assert_eq!(missing_on(true, false, || true), Some(NO_BWRAP));
    assert_eq!(missing_on(true, true, || false), Some(NO_NAMESPACES));
    assert_eq!(missing_on(true, true, || true), None);
    assert!(NO_BWRAP.message.contains("apt install bubblewrap"));

    assert_eq!(
        macos::missing_on(false, || true),
        Some(macos::NO_SANDBOX_EXEC)
    );
    assert_eq!(
        macos::missing_on(true, || false),
        Some(macos::SEATBELT_BLOCKED)
    );
    assert_eq!(macos::missing_on(true, || true), None);
    assert!(macos::NO_SANDBOX_EXEC.message.contains("sandbox-exec"));
    assert!(macos::SEATBELT_BLOCKED.message.contains("Seatbelt"));
}

#[test]
fn macos_keychain_service_account_and_failure_messages_are_exact() {
    assert_eq!(
        macos::claude_keychain_service(None),
        "Claude Code-credentials"
    );
    let custom = macos::claude_keychain_service(Some(Path::new("/Users/alice/.claude-work")));
    assert!(custom.starts_with("Claude Code-credentials-"));
    assert_eq!(custom.len(), "Claude Code-credentials-".len() + 8);

    let codex_account = macos::codex_keychain_account(Path::new("/Users/alice/.codex"));
    assert!(codex_account.starts_with("cli|"));
    assert_eq!(codex_account.len(), "cli|".len() + 16);

    let codex_locked = macos::keychain_failure_message("codex", "User interaction is not allowed.");
    assert!(codex_locked.contains("Codex"));
    assert!(codex_locked.contains("cli_auth_credentials_store = \"file\""));
    assert!(codex_locked.contains("codex login"));

    let claude_timeout = macos::keychain_failure_message("claude", "timed out");
    assert!(claude_timeout.contains("Claude Code"));
    assert!(claude_timeout.contains("claude login"));
    assert!(claude_timeout.contains("did not answer in time"));
}

#[test]
fn prepare_home_isolates_home_and_copies_only_auth_credentials(
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let temp = std::env::temp_dir().join(format!("minarbot-sandbox-test-{}", uuid::Uuid::new_v4()));
    let owner_codex = temp.join("owner-codex");
    fs::create_dir_all(&owner_codex)?;
    fs::write(owner_codex.join("auth.json"), r#"{"token":"ok"}"#)?;
    fs::write(
        owner_codex.join("AGENTS.md"),
        "PERSONAL SECRET INSTRUCTIONS",
    )?;

    let homes_root = temp.join("homes");
    fs::create_dir_all(&homes_root)?;
    let mut env = HashMap::new();
    env.insert(
        "CODEX_HOME".into(),
        owner_codex.to_string_lossy().into_owned(),
    );

    let isolated = prepare_home(&homes_root, "codex", &env, "fp1".into()).map_err(|e| e.message)?;
    let new_codex = PathBuf::from(
        isolated
            .environment
            .get("CODEX_HOME")
            .ok_or("missing CODEX_HOME")?,
    );
    assert!(new_codex.starts_with(&isolated.path));
    assert!(new_codex.join("auth.json").is_file());
    assert!(!new_codex.join("AGENTS.md").exists());

    // Claude with a credential file copies only `.credentials.json` and sets
    // `CLAUDE_CODE_TMPDIR` inside the private home on macOS.
    let owner_claude = temp.join("owner-claude");
    fs::create_dir_all(&owner_claude)?;
    fs::write(owner_claude.join(".credentials.json"), r#"{"ok":true}"#)?;
    fs::write(owner_claude.join("CLAUDE.md"), "PERSONAL CLAUDE PROMPT")?;
    let mut claude_env = HashMap::new();
    claude_env.insert(
        "CLAUDE_CONFIG_DIR".into(),
        owner_claude.to_string_lossy().into_owned(),
    );
    let claude_iso =
        prepare_home(&homes_root, "claude", &claude_env, "fp-cl".into()).map_err(|e| e.message)?;
    assert!(claude_iso.path.join(".claude/.credentials.json").is_file());
    assert!(!claude_iso.path.join(".claude/CLAUDE.md").exists());
    #[cfg(target_os = "macos")]
    {
        let tmp = claude_iso
            .environment
            .get("CLAUDE_CODE_TMPDIR")
            .ok_or("missing CLAUDE_CODE_TMPDIR")?;
        assert!(Path::new(tmp).starts_with(&claude_iso.path));
        assert!(Path::new(tmp).is_dir());
    }

    // Pi, OpenCode, and Qwen Code isolate credentials without copying personal prompts.
    let owner_home = temp.join("owner-home");
    let owner_pi = owner_home.join(".pi/agent");
    let owner_oc_share = owner_home.join(".local/share/opencode");
    let owner_oc_cfg = owner_home.join(".config/opencode");
    let owner_qwen = owner_home.join(".qwen");
    for dir in [&owner_pi, &owner_oc_share, &owner_oc_cfg, &owner_qwen] {
        fs::create_dir_all(dir)?;
    }
    fs::write(owner_pi.join("auth.json"), "{}")?;
    fs::write(owner_pi.join("models.json"), "{}")?;
    fs::write(owner_pi.join("AGENTS.md"), "secret")?;
    fs::write(owner_oc_share.join("auth.json"), "{}")?;
    fs::write(owner_oc_cfg.join("opencode.json"), "{}")?;
    fs::write(owner_oc_cfg.join("AGENTS.md"), "secret")?;
    fs::write(owner_qwen.join("oauth_creds.json"), "{}")?;
    fs::write(owner_qwen.join("settings.json"), "{}")?;
    fs::write(owner_qwen.join("QWEN.md"), "secret")?;

    let mut host_env = HashMap::new();
    host_env.insert("HOME".into(), owner_home.to_string_lossy().into_owned());

    let pi_iso =
        prepare_home(&homes_root, "pi", &host_env, "fp-pi".into()).map_err(|e| e.message)?;
    assert!(pi_iso.path.join(".pi/agent/auth.json").is_file());
    assert!(pi_iso.path.join(".pi/agent/models.json").is_file());
    assert!(!pi_iso.path.join(".pi/agent/AGENTS.md").exists());

    let oc_iso =
        prepare_home(&homes_root, "opencode", &host_env, "fp-oc".into()).map_err(|e| e.message)?;
    assert!(oc_iso
        .path
        .join(".local/share/opencode/auth.json")
        .is_file());
    assert!(oc_iso.path.join(".config/opencode/opencode.json").is_file());
    assert!(!oc_iso.path.join(".config/opencode/AGENTS.md").exists());

    // Antigravity gets its sign-in, and nothing else of the owner's folder.
    let owner_agy = owner_home.join(".gemini/antigravity-cli");
    fs::create_dir_all(owner_agy.join("skills"))?;
    fs::write(owner_agy.join("antigravity-oauth-token"), "{}")?;
    fs::write(owner_home.join(".gemini/GEMINI.md"), "secret")?;
    let agy_iso = prepare_home(&homes_root, "antigravity", &host_env, "fp-agy".into())
        .map_err(|e| e.message)?;
    let agy = agy_iso.path.join(".gemini/antigravity-cli");
    assert!(agy.join("antigravity-oauth-token").is_file());
    assert!(!agy.join("skills").exists());
    assert!(!agy_iso.path.join(".gemini/GEMINI.md").exists());

    let qw_iso =
        prepare_home(&homes_root, "qwen", &host_env, "fp-qw".into()).map_err(|e| e.message)?;
    assert!(qw_iso.path.join(".qwen/oauth_creds.json").is_file());
    assert!(qw_iso.path.join(".qwen/settings.json").is_file());
    assert!(!qw_iso.path.join(".qwen/QWEN.md").exists());

    let _ = fs::remove_dir_all(&temp);
    Ok(())
}

#[test]
fn wrap_args_skips_symlink_mount_in_ro_bin_and_binds_current_exe(
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let temp = std::env::temp_dir().join(format!("minarbot-bwrap-test-{}", uuid::Uuid::new_v4()));
    let fake_home = temp.join("home");
    let local_bin = fake_home.join(".local/bin");
    let version_dir = fake_home.join(".local/share/claude/versions");
    let server_dir = fake_home.join(".local/share/minarbot/bin");
    let workspace = temp.join("workspace");
    let sandbox_home = temp.join("sandbox-home");
    for dir in [
        &local_bin,
        &version_dir,
        &server_dir,
        &workspace,
        &sandbox_home,
    ] {
        fs::create_dir_all(dir)?;
    }
    let target_cli = version_dir.join("2.1.99");
    fs::write(
        &target_cli,
        "#!/bin/sh\necho sandbox-ok $(grep -c : /proc/net/dev) $(cat /proc/1/comm)\n",
    )?;
    fs::set_permissions(&target_cli, fs::Permissions::from_mode(0o755))?;
    let symlink_cli = local_bin.join("claude");
    symlink(&target_cli, &symlink_cli)?;

    let fake_server = server_dir.join("minarbot-server");
    fs::write(&fake_server, "#!/bin/sh\nshift\nexec \"$@\"\n")?;
    let socket = temp.join("proxy.sock");
    fs::write(&socket, "")?;
    fs::set_permissions(&fake_server, fs::Permissions::from_mode(0o755))?;

    let args = build_wrap_args(
        &symlink_cli,
        &[],
        &workspace,
        true,
        &sandbox_home,
        &HashMap::new(),
        Some(&fake_home),
        &fake_server,
        &[(socket.clone(), network::PROXY_SOCKET)],
    )
    .ok_or("expected wrap args")?;
    for flag in UNSHARE {
        assert!(args.iter().any(|arg| arg == flag), "{flag}: {args:?}");
    }
    let socket_str = socket.to_string_lossy().into_owned();
    assert!(args
        .windows(3)
        .any(|w| w[0] == "--ro-bind" && w[1] == socket_str && w[2] == network::PROXY_SOCKET));
    let command = &args[args
        .iter()
        .position(|arg| arg == "--")
        .ok_or("no command")?
        + 1..];
    assert_eq!(command[1], supervisor::ARGUMENT);

    let symlink_str = symlink_cli.to_string_lossy().into_owned();
    let target_str = fs::canonicalize(&target_cli)?
        .to_string_lossy()
        .into_owned();
    let server_str = fs::canonicalize(&fake_server)?
        .to_string_lossy()
        .into_owned();

    assert!(
        !args
            .windows(3)
            .any(|w| (w[0] == "--ro-bind" || w[0] == "--ro-bind-try") && w[1] == symlink_str),
        "unexpected bind over symlink inside ro dir: {args:?}"
    );
    assert!(args
        .windows(3)
        .any(|w| w[0] == "--ro-bind-try" && w[1] == target_str && w[2] == target_str));
    assert!(args
        .windows(3)
        .any(|w| w[0] == "--ro-bind-try" && w[1] == server_str && w[2] == server_str));

    #[cfg(target_os = "linux")]
    if available() {
        let output = Command::new(BWRAP).args(&args).output()?;
        assert!(
            output.status.success(),
            "bwrap failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "sandbox-ok 1 bwrap"
        );
    }

    let _ = fs::remove_dir_all(&temp);
    Ok(())
}
