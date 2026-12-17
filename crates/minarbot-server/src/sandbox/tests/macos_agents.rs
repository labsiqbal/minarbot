use crate::harness::sandbox::{
    self,
    macos::{build_agent_policy, AgentPolicyInput},
};
use crate::sandbox::{canonical_path, macos_tools, seatbelt, SANDBOX_EXEC};
use std::{collections::HashMap, fs, path::Path, process::Command};

#[test]
fn macos_agent_policy_enforces_fs_workspace_modes_and_codex_cfprefsd_isolation(
) -> crate::db::Result<()> {
    assert!(
        sandbox::available(),
        "sandbox::available() must be true on macOS"
    );

    let temp = tempfile::tempdir()?;
    let root = canonical_path(temp.path());
    let host_home = root.join("owner-home");
    let ssh_dir = host_home.join(".ssh");
    let cargo_bin = host_home.join(".cargo/bin");
    let cargo_creds = host_home.join(".cargo/credentials.toml");
    let data_dir = host_home.join(".local/share/minarbot");
    let homes_root = data_dir.join("harness-homes");
    let sandbox_home = homes_root.join("session-a");
    let sibling_home = homes_root.join("session-b");
    let workspace_ro = root.join("workspace-ro");
    let workspace_rw = root.join("workspace-rw");
    let homebrew = root.join("homebrew");

    for dir in [
        &ssh_dir,
        &cargo_bin,
        &data_dir,
        &sandbox_home,
        &sibling_home,
        &workspace_ro,
        &workspace_rw,
        &homebrew.join("bin"),
        &homebrew.join("etc"),
        &homebrew.join("var"),
    ] {
        fs::create_dir_all(dir)?;
    }
    let ssh_secret = ssh_dir.join("id_ed25519");
    let sibling_secret = sibling_home.join("token.json");
    let db_secret = data_dir.join("minarbot.db");
    let brew_etc_secret = homebrew.join("etc/redis.conf");
    let brew_var_secret = homebrew.join("var/data.db");
    fs::write(&ssh_secret, "SSH-CANARY-991")?;
    fs::write(&cargo_creds, "CARGO-CANARY-992")?;
    fs::write(&sibling_secret, "SIBLING-CANARY-993")?;
    fs::write(&db_secret, "DATA-CANARY-994")?;
    fs::write(&brew_etc_secret, "BREW-ETC-CANARY-995")?;
    fs::write(&brew_var_secret, "BREW-VAR-CANARY-996")?;
    fs::write(workspace_ro.join("readme.txt"), "hello-ro")?;
    fs::write(workspace_rw.join("readme.txt"), "hello-rw")?;

    let tool_surface =
        macos_tools::dev_tool_surface(Some(&host_home), &HashMap::new(), None, &[&homebrew]);
    let server_bin = std::env::current_exe()?;

    let probe_script = r#"
import os, sys, json
def can_read(p):
    try:
        with open(p, 'r') as f:
            f.read(64)
        return True
    except OSError:
        return False
def can_write(p):
    try:
        with open(p, 'w') as f:
            f.write('written')
        return True
    except OSError:
        return False
out = {
    'ssh': can_read(sys.argv[1]),
    'cargo_creds': can_read(sys.argv[2]),
    'sibling': can_read(sys.argv[3]),
    'data_dir': can_read(sys.argv[4]),
    'brew_etc': can_read(sys.argv[5]),
    'brew_var': can_read(sys.argv[6]),
    'ws_read': can_read(os.path.join(sys.argv[7], 'readme.txt')),
    'ws_write': can_write(os.path.join(sys.argv[7], 'probe.txt')),
    'home_write': can_write(os.path.join(sys.argv[8], 'ok.txt')),
}
print(json.dumps(out))
"#;

    // 1. Read-only workspace (Claude profile): reads blocked outside, workspace
    // readable but NOT writable, private home writable.
    let ro_input = AgentPolicyInput {
        runtime: "claude",
        executable: Path::new("/usr/bin/python3"),
        server_binary: &server_bin,
        workspace: &workspace_ro,
        writable: false,
        sandbox_home: &sandbox_home,
        host_home: Some(&host_home),
        hydrated_path: "/usr/bin:/bin",
        tool_surface: &tool_surface,
        proxy_port: 49301,
        minarbot_port: 49302,
        opencode_port: None,
    };
    let (ro_policy, _) = build_agent_policy(&ro_input);
    let ro_sbpl = seatbelt::profile(&ro_policy)?;
    let ro_out = Command::new(SANDBOX_EXEC)
        .args(["-p", &ro_sbpl, "/usr/bin/python3", "-c", probe_script])
        .current_dir(&workspace_ro)
        .env("HOME", &sandbox_home)
        .env("TMPDIR", &sandbox_home)
        .arg(&ssh_secret)
        .arg(&cargo_creds)
        .arg(&sibling_secret)
        .arg(&db_secret)
        .arg(&brew_etc_secret)
        .arg(&brew_var_secret)
        .arg(&workspace_ro)
        .arg(&sandbox_home)
        .output()?;
    assert!(
        ro_out.status.success(),
        "ro probe failed: {}",
        String::from_utf8_lossy(&ro_out.stderr)
    );
    let ro_json: serde_json::Value = serde_json::from_slice(&ro_out.stdout)?;
    assert_eq!(ro_json["ssh"], false, "{ro_json}");
    assert_eq!(ro_json["cargo_creds"], false, "{ro_json}");
    assert_eq!(ro_json["sibling"], false, "{ro_json}");
    assert_eq!(ro_json["data_dir"], false, "{ro_json}");
    assert_eq!(ro_json["brew_etc"], false, "{ro_json}");
    assert_eq!(ro_json["brew_var"], false, "{ro_json}");
    assert_eq!(ro_json["ws_read"], true, "{ro_json}");
    assert_eq!(ro_json["ws_write"], false, "{ro_json}");
    assert_eq!(ro_json["home_write"], true, "{ro_json}");
    assert!(!workspace_ro.join("probe.txt").exists());

    // 2. Writable workspace (Codex profile): workspace IS writable, outside
    // reads remain blocked, and `defaults read` cannot read host preferences
    // even with Codex's `cfprefsd` Mach rules.
    let rw_input = AgentPolicyInput {
        runtime: "codex",
        executable: Path::new("/usr/bin/python3"),
        server_binary: &server_bin,
        workspace: &workspace_rw,
        writable: true,
        sandbox_home: &sandbox_home,
        host_home: Some(&host_home),
        hydrated_path: "/usr/bin:/bin",
        tool_surface: &tool_surface,
        proxy_port: 49301,
        minarbot_port: 49302,
        opencode_port: None,
    };
    let (rw_policy, _) = build_agent_policy(&rw_input);
    let rw_sbpl = seatbelt::profile(&rw_policy)?;
    let rw_out = Command::new(SANDBOX_EXEC)
        .args(["-p", &rw_sbpl, "/usr/bin/python3", "-c", probe_script])
        .current_dir(&workspace_rw)
        .env("HOME", &sandbox_home)
        .env("TMPDIR", &sandbox_home)
        .arg(&ssh_secret)
        .arg(&cargo_creds)
        .arg(&sibling_secret)
        .arg(&db_secret)
        .arg(&brew_etc_secret)
        .arg(&brew_var_secret)
        .arg(&workspace_rw)
        .arg(&sandbox_home)
        .output()?;
    assert!(
        rw_out.status.success(),
        "rw probe failed: {}",
        String::from_utf8_lossy(&rw_out.stderr)
    );
    let rw_json: serde_json::Value = serde_json::from_slice(&rw_out.stdout)?;
    assert_eq!(rw_json["ssh"], false, "{rw_json}");
    assert_eq!(rw_json["cargo_creds"], false, "{rw_json}");
    assert_eq!(rw_json["sibling"], false, "{rw_json}");
    assert_eq!(rw_json["data_dir"], false, "{rw_json}");
    assert_eq!(rw_json["ws_read"], true, "{rw_json}");
    assert_eq!(rw_json["ws_write"], true, "{rw_json}");
    assert!(workspace_rw.join("probe.txt").is_file());

    // Codex profile must not allow reading host preferences via `defaults`.
    let real_home = std::env::home_dir().ok_or("missing HOME")?;
    let defaults_out = Command::new(SANDBOX_EXEC)
        .args([
            "-p",
            &rw_sbpl,
            "/usr/bin/defaults",
            "read",
            "com.apple.symbolichotkeys",
        ])
        .env("HOME", &real_home)
        .output()?;
    assert!(
        !defaults_out.status.success() && defaults_out.stdout.is_empty(),
        "codex cfprefsd profile leaked host preferences: status={:?} stdout={}",
        defaults_out.status,
        String::from_utf8_lossy(&defaults_out.stdout)
    );

    // 3. Keychain fallback returns an actionable error (and does not hang) when
    // no credential file or Keychain entry exists for an isolated config dir.
    let empty_claude = root.join("empty-claude-cfg");
    let empty_codex = root.join("empty-codex-cfg");
    fs::create_dir_all(&empty_claude)?;
    fs::create_dir_all(&empty_codex)?;
    let mut env_claude = HashMap::new();
    env_claude.insert(
        "CLAUDE_CONFIG_DIR".into(),
        empty_claude.to_string_lossy().into_owned(),
    );
    let claude_err = sandbox::prepare_home(&homes_root, "claude", &env_claude, "fp-k1".into())
        .err()
        .ok_or("expected missing claude keychain item to fail")?;
    assert_eq!(claude_err.status, 503);
    assert!(
        claude_err.message.contains("Claude Code"),
        "{}",
        claude_err.message
    );
    assert!(
        claude_err.message.contains("claude login"),
        "{}",
        claude_err.message
    );

    let mut env_codex = HashMap::new();
    env_codex.insert(
        "CODEX_HOME".into(),
        empty_codex.to_string_lossy().into_owned(),
    );
    let codex_err = sandbox::prepare_home(&homes_root, "codex", &env_codex, "fp-k2".into())
        .err()
        .ok_or("expected missing codex keychain item to fail")?;
    assert_eq!(codex_err.status, 503);
    assert!(codex_err.message.contains("Codex"), "{}", codex_err.message);
    assert!(
        codex_err
            .message
            .contains("cli_auth_credentials_store = \"file\""),
        "{}",
        codex_err.message
    );

    Ok(())
}
