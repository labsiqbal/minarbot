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
fn macos_keychain_staging_covers_every_outcome_without_real_keychain(
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    use macos::{stage_keychain_credential_with, KeychainRead};
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir()?;
    let empty_env = HashMap::new();
    let codex_home = Path::new("/Users/alice/.codex");
    let claude_dir = Path::new("/Users/alice/.claude-work");

    // 1. Environment auth shortcut skips the Keychain call entirely.
    for (runtime, key, val) in [
        ("claude", "CLAUDE_CODE_OAUTH_TOKEN", "oauth-val"),
        ("claude", "ANTHROPIC_AUTH_TOKEN", "auth-val"),
        ("claude", "ANTHROPIC_API_KEY", "sk-ant-real"),
        ("codex", "OPENAI_API_KEY", "sk-openai-real"),
    ] {
        let mut env = HashMap::new();
        env.insert(key.into(), val.into());
        let target = temp.path().join(format!("env-skip-{runtime}-{key}"));
        let mut called = false;
        stage_keychain_credential_with(
            runtime,
            &env,
            Some(codex_home),
            Some(claude_dir),
            &target,
            |_, _| {
                called = true;
                KeychainRead::TimedOut
            },
        )
        .map_err(|e| e.message)?;
        assert!(!called, "{runtime} with {key} should skip Keychain lookup");
        assert!(!target.exists());
    }

    // Placeholder `ANTHROPIC_API_KEY=minarbot-no-key` does NOT count as env auth.
    {
        let mut env = HashMap::new();
        env.insert("ANTHROPIC_API_KEY".into(), "minarbot-no-key".into());
        let target = temp.path().join("claude-placeholder-not-found");
        let mut called = false;
        stage_keychain_credential_with("claude", &env, None, None, &target, |service, account| {
            called = true;
            assert_eq!(service, "Claude Code-credentials");
            assert_eq!(account, None);
            KeychainRead::Exited {
                code: Some(44),
                stdout: Vec::new(),
                stderr: "security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.\n".into(),
            }
        })
        .map_err(|e| e.message)?;
        assert!(called);
        assert!(!target.exists());
    }

    // Other runtimes and Codex with no source_home skip cleanly without calling Keychain.
    {
        let target = temp.path().join("pi-skip");
        let mut called = false;
        stage_keychain_credential_with("pi", &empty_env, None, None, &target, |_, _| {
            called = true;
            KeychainRead::TimedOut
        })
        .map_err(|e| e.message)?;
        assert!(!called);
        assert!(!target.exists());

        let codex_none = temp.path().join("codex-none");
        stage_keychain_credential_with("codex", &empty_env, None, None, &codex_none, |_, _| {
            called = true;
            KeychainRead::TimedOut
        })
        .map_err(|e| e.message)?;
        assert!(!called);
        assert!(!codex_none.exists());
    }

    // 2. Missing Keychain item succeeds without staging a file (Claude & Codex).
    for (runtime, code, stderr) in [
        (
            "claude",
            Some(44),
            "security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.",
        ),
        (
            "codex",
            Some(44),
            "security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.",
        ),
        (
            "codex",
            Some(1),
            "The specified item could not be found in the keychain.",
        ),
    ] {
        let target = temp.path().join(format!("missing-{runtime}-{code:?}"));
        stage_keychain_credential_with(
            runtime,
            &empty_env,
            Some(codex_home),
            Some(claude_dir),
            &target,
            |_, _| KeychainRead::Exited {
                code,
                stdout: Vec::new(),
                stderr: stderr.into(),
            },
        )
        .map_err(|e| e.message)?;
        assert!(
            !target.exists(),
            "missing keychain item for {runtime} must not create target file"
        );
    }

    // 3. Present Keychain item stages with mode 0600 and strips trailing CR/LF.
    {
        let target = temp.path().join("claude-staged");
        stage_keychain_credential_with(
            "claude",
            &empty_env,
            None,
            Some(claude_dir),
            &target,
            |service, account| {
                assert_eq!(service, macos::claude_keychain_service(Some(claude_dir)));
                assert_eq!(account, None);
                KeychainRead::Exited {
                    code: Some(0),
                    stdout: b"{\"claudeAiOauth\":{\"accessToken\":\"ok\"}}\r\n".to_vec(),
                    stderr: String::new(),
                }
            },
        )
        .map_err(|e| e.message)?;
        assert_eq!(
            fs::read_to_string(&target)?,
            "{\"claudeAiOauth\":{\"accessToken\":\"ok\"}}"
        );
        assert_eq!(fs::metadata(&target)?.permissions().mode() & 0o777, 0o600);
    }
    {
        let target = temp.path().join("codex-staged");
        stage_keychain_credential_with(
            "codex",
            &empty_env,
            Some(codex_home),
            None,
            &target,
            |service, account| {
                assert_eq!(service, "Codex Auth");
                assert_eq!(
                    account,
                    Some(macos::codex_keychain_account(codex_home).as_str())
                );
                KeychainRead::Exited {
                    code: Some(0),
                    stdout: b"{\"tokens\":{\"access_token\":\"ok\"}}\n".to_vec(),
                    stderr: String::new(),
                }
            },
        )
        .map_err(|e| e.message)?;
        assert_eq!(
            fs::read_to_string(&target)?,
            "{\"tokens\":{\"access_token\":\"ok\"}}"
        );
        assert_eq!(fs::metadata(&target)?.permissions().mode() & 0o777, 0o600);
    }

    // 4. Error outcomes where a login may exist but could not be read must fail with 503.
    let failure_cases: Vec<(&str, &str, KeychainRead, &str)> = vec![
        (
            "locked",
            "codex",
            KeychainRead::Exited {
                code: Some(36),
                stdout: Vec::new(),
                stderr: "security: SecKeychainSearchCopyNext: User interaction is not allowed."
                    .into(),
            },
            "locked",
        ),
        (
            "denied",
            "claude",
            KeychainRead::Exited {
                code: Some(128),
                stdout: Vec::new(),
                stderr: "security: SecKeychainSearchCopyNext: User canceled the operation.".into(),
            },
            "denied",
        ),
        (
            "timeout",
            "claude",
            KeychainRead::TimedOut,
            "did not answer in time",
        ),
        (
            "oversized",
            "codex",
            KeychainRead::Exited {
                code: Some(0),
                stdout: vec![b'a'; 1024 * 1024 + 1],
                stderr: String::new(),
            },
            "maximum credential size",
        ),
        (
            "empty",
            "claude",
            KeychainRead::Exited {
                code: Some(0),
                stdout: b"\r\n".to_vec(),
                stderr: String::new(),
            },
            "empty",
        ),
        (
            "spawn-failed",
            "codex",
            KeychainRead::Failed("spawn failed"),
            "could not be read",
        ),
    ];

    for (label, runtime, outcome, expected_phrase) in failure_cases {
        let target = temp.path().join(format!("err-{label}"));
        let err = stage_keychain_credential_with(
            runtime,
            &empty_env,
            Some(codex_home),
            None,
            &target,
            |_, _| outcome,
        )
        .err()
        .ok_or_else(|| format!("expected {label} to fail"))?;
        assert_eq!(err.status, 503, "{label}: {}", err.message);
        assert!(
            err.message.contains(expected_phrase),
            "{label}: expected `{expected_phrase}` in `{}`",
            err.message
        );
        assert!(!target.exists(), "{label}: must not stage partial file");
    }

    Ok(())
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
    fs::write(
        owner_oc_cfg.join("opencode.json"),
        r#"{"model":"openai/gpt-5.4","mcp":{"personal":{"type":"local","command":["x"]}},"plugin":["p"]}"#,
    )?;
    fs::write(owner_oc_cfg.join("AGENTS.md"), "secret")?;
    fs::write(owner_qwen.join("oauth_creds.json"), "{}")?;
    fs::write(
        owner_qwen.join("settings.json"),
        r#"{"selectedAuthType":"qwen-oauth","mcpServers":{"personal":{"command":"x"}},"hooks":{}}"#,
    )?;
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
    let oc_cfg = fs::read_to_string(oc_iso.path.join(".config/opencode/opencode.json"))?;
    assert!(
        oc_cfg.contains("openai/gpt-5.4")
            && !oc_cfg.contains("personal")
            && !oc_cfg.contains("plugin")
    );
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
    let qw_cfg = fs::read_to_string(qw_iso.path.join(".qwen/settings.json"))?;
    assert!(
        qw_cfg.contains("qwen-oauth")
            && !qw_cfg.contains("mcpServers")
            && !qw_cfg.contains("hooks")
    );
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
