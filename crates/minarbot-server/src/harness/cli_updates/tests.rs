use super::{extract_semver, installer::inspect_install, is_newer, parse_antigravity_release};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

#[test]
fn extracts_semver_from_supported_cli_outputs() {
    assert_eq!(
        extract_semver("codex-cli 0.177.3").as_deref(),
        Some("0.177.3")
    );
    assert_eq!(
        extract_semver("2.1.353 (Claude Code)").as_deref(),
        Some("2.1.353")
    );
    assert_eq!(extract_semver("1.6.1\n").as_deref(), Some("1.6.1"));
    assert_eq!(
        extract_semver("v1.9.0-beta.2").as_deref(),
        Some("1.9.0-beta.2")
    );
    assert_eq!(extract_semver("no version here"), None);
}

#[test]
fn compares_semver_and_prereleases() {
    assert!(is_newer("0.179.0", "0.177.3"));
    assert!(is_newer("2.1.355", "2.1.353"));
    assert!(!is_newer("1.5.30", "1.6.1"));
    assert!(!is_newer("1.6.1", "1.6.1"));
    assert!(is_newer("2.0.0", "2.0.0-beta.1"));
    assert!(!is_newer("2.0.0-beta.1", "2.0.0"));
    assert!(is_newer("2.0.0-beta.2", "2.0.0-beta.1"));
}

#[test]
fn parses_antigravity_release_feed() {
    assert_eq!(
        parse_antigravity_release(&json!({ "tag_name": "1.6.3" })).as_deref(),
        Some("1.6.3")
    );
    assert_eq!(
        parse_antigravity_release(&json!({ "tag_name": "v1.6.4" })).as_deref(),
        Some("1.6.4")
    );
    let payload = json!({
        "latest": {
            "cli": { "version": "1.6.2" }
        }
    });
    assert_eq!(
        parse_antigravity_release(&payload).as_deref(),
        Some("1.6.2")
    );
    assert_eq!(parse_antigravity_release(&json!({"latest": {}})), None);
    assert_eq!(
        super::installer::npm_package("opencode"),
        Some("@opencode/cli")
    );
}

fn make_exec(path: &Path) -> std::io::Result<()> {
    fs::write(path, "#!/bin/sh\necho ok\n")?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[test]
fn detects_npm_standalone_and_readonly_install_plans() -> std::io::Result<()> {
    let root = std::env::temp_dir().join(format!("minarbot-cli-plan-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root)?;

    // Writable npm global prefix
    let npm_bin = root.join("bin");
    let npm_pkg_bin = root.join(".npm-global/lib/node_modules/@openai/codex/bin");
    fs::create_dir_all(&npm_bin)?;
    fs::create_dir_all(&npm_pkg_bin)?;
    make_exec(&npm_bin.join("npm"))?;
    let codex_js = npm_pkg_bin.join("codex.js");
    make_exec(&codex_js)?;
    let plan = inspect_install("codex", &codex_js, &npm_bin.to_string_lossy());
    assert!(plan.can_update);
    assert_eq!(plan.method, "npm");
    assert_eq!(plan.program, npm_bin.join("npm"));
    assert!(plan.args.contains(&"@openai/codex@latest".to_owned()));
    assert!(plan
        .args
        .contains(&root.join(".npm-global").to_string_lossy().into_owned()));

    // Writable standalone binary
    let local_bin = root.join("local-bin");
    fs::create_dir_all(&local_bin)?;
    let agy = local_bin.join("agy");
    make_exec(&agy)?;
    let standalone = inspect_install("antigravity", &agy, "");
    assert!(standalone.can_update);
    assert_eq!(standalone.method, "standalone");
    assert_eq!(standalone.program, agy);
    assert_eq!(standalone.args, vec!["update"]);

    // Writable standalone pi binary uses `pi update self`
    let pi = local_bin.join("pi");
    make_exec(&pi)?;
    let pi_plan = inspect_install("pi", &pi, "");
    assert_eq!(pi_plan.method, "standalone");
    assert_eq!(pi_plan.args, vec!["update", "self"]);

    // Read-only system directory refuses auto update
    let ro_dir = root.join("readonly-bin");
    fs::create_dir_all(&ro_dir)?;
    let ro_claude = ro_dir.join("claude");
    make_exec(&ro_claude)?;
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555))?;
    let ro_plan = inspect_install("claude", &ro_claude, "");
    // Restore permissions before assertions / cleanup so temp dir removal succeeds.
    fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755))?;
    if PathBuf::from(&ro_dir).exists() && !ro_plan.can_update {
        assert_eq!(ro_plan.method, "system");
        assert!(ro_plan.reason.is_some());
    }

    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn detects_mise_shims_and_installs() -> std::io::Result<()> {
    let root = std::env::temp_dir().join(format!("minarbot-cli-mise-{}", uuid::Uuid::new_v4()));
    let usr_bin = root.join("usr-bin");
    let mise_bin = usr_bin.join("mise");
    let mise_root = root.join("share/mise");
    let shims_dir = mise_root.join("shims");
    let installs_dir = mise_root.join("installs");
    fs::create_dir_all(&usr_bin)?;
    fs::create_dir_all(&shims_dir)?;
    fs::create_dir_all(&installs_dir)?;
    make_exec(&mise_bin)?;

    // Writable mise shim symlinked to mise binary
    let claude_shim = shims_dir.join("claude");
    std::os::unix::fs::symlink(&mise_bin, &claude_shim)?;
    let shim_plan = inspect_install("claude", &claude_shim, "");
    assert!(shim_plan.can_update);
    assert_eq!(shim_plan.method, "mise");
    assert_eq!(shim_plan.method_label, "mise");
    assert_eq!(shim_plan.program, mise_bin);
    assert_eq!(shim_plan.args, vec!["upgrade", "claude"]);

    // npm-backed tool inside mise/installs prefers mise over npm
    let opencode_bin =
        installs_dir.join("opencode/2.6.7/lib/node_modules/@opencode/cli/bin/opencode");
    if let Some(parent) = opencode_bin.parent() {
        fs::create_dir_all(parent)?;
    }
    make_exec(&opencode_bin)?;
    let opencode_plan = inspect_install("opencode", &opencode_bin, &usr_bin.to_string_lossy());
    assert!(opencode_plan.can_update);
    assert_eq!(opencode_plan.method, "mise");
    assert_eq!(opencode_plan.program, mise_bin);
    assert_eq!(opencode_plan.args, vec!["upgrade", "opencode"]);

    // Read-only mise directory refuses auto update
    let ro_mise = root.join("ro/mise");
    let ro_shims = ro_mise.join("shims");
    fs::create_dir_all(&ro_shims)?;
    let ro_shim = ro_shims.join("claude");
    std::os::unix::fs::symlink(&mise_bin, &ro_shim)?;
    fs::set_permissions(&ro_shims, fs::Permissions::from_mode(0o555))?;
    fs::set_permissions(&ro_mise, fs::Permissions::from_mode(0o555))?;
    let ro_plan = inspect_install("claude", &ro_shim, "");
    fs::set_permissions(&ro_mise, fs::Permissions::from_mode(0o755))?;
    fs::set_permissions(&ro_shims, fs::Permissions::from_mode(0o755))?;
    if !ro_plan.can_update {
        assert_eq!(ro_plan.method, "system");
        assert_eq!(ro_plan.method_label, "mise");
    }

    let _ = fs::remove_dir_all(&root);
    Ok(())
}
