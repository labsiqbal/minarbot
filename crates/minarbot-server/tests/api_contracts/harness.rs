use super::json;
use crate::server::{Result, TestRoot};
use serde_json::json;
use std::{ffi::OsStr, fs, os::unix::fs::PermissionsExt, path::Path};

fn executable(path: &Path, script: &str) -> Result<()> {
    fs::write(path, script)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[tokio::test]
async fn device_sign_in_runs_mise_without_resolving_its_own_shim() -> Result<()> {
    let root = TestRoot::new()?;
    let dir = root.path();
    let owner = dir.join("owner");
    let xdg_data = dir.join("xdg-data");
    let mise_data = xdg_data.join("mise");
    let shims = mise_data.join("shims");
    fs::create_dir_all(owner.join(".claude"))?;
    fs::create_dir_all(&shims)?;
    let credentials = owner.join(".claude/.credentials.json");
    fs::write(&credentials, "{}")?;
    fs::set_permissions(credentials, fs::Permissions::from_mode(0o600))?;
    let shim = dir.join("claude");
    executable(
        &shim,
        "#!/bin/sh\nmise use -g --quiet claude || exit 1\nexec mise x claude -- claude \"$@\"\n",
    )?;
    executable(
        &dir.join("mise"),
        r#"#!/bin/sh
case ":$PATH:" in *":$MISE_DATA_DIR/"*) exit 3;; esac
case "$1" in
  use) exit 0;;
  x) shift 4
    [ "$1" = --version ] && { echo 'claude fixture 1.0'; exit 0; }
    [ "$1 $2" = 'auth status' ] && [ -f "$HOME/.claude/.credentials.json" ] && exit 0
    exit 1;;
esac
exit 2
"#,
    )?;
    let shell = dir.join("fixture-shell");
    executable(&shell, "#!/bin/sh\nexec /bin/sh -c \"$2\"\n")?;
    let path = std::env::join_paths([dir, &shims, Path::new("/usr/bin"), Path::new("/bin")])?;
    let environment: [(&str, &OsStr); 5] = [
        ("PATH", &path),
        ("HOME", owner.as_os_str()),
        ("SHELL", shell.as_os_str()),
        ("MISE_DATA_DIR", mise_data.as_os_str()),
        ("XDG_DATA_HOME", xdg_data.as_os_str()),
    ];
    let app = root.start_with_env(json!({}), &environment).await?;
    let runtimes = json(app.get("/api/runtimes"), 200).await?;
    let claude = runtimes["choices"]
        .as_array()
        .ok_or("missing runtime choices")?
        .iter()
        .find(|row| row["runtime"] == "claude")
        .ok_or("Claude absent from runtime catalog")?;
    assert_eq!(
        [
            &claude["available"],
            &claude["version"],
            &claude["signedIn"]
        ],
        [&json!(true), &json!("claude fixture 1.0"), &json!(true)],
        "{:?}",
        claude["reason"]
    );
    Ok(())
}

/// The login shell that reads PATH at startup runs in its own session, so a
/// server started from a terminal (or WSL) cannot have it stopped by SIGTTOU.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_login_shell_runs_without_the_server_terminal() -> Result<()> {
    fn session(stat: &str) -> Option<String> {
        stat.rsplit_once(") ")?
            .1
            .split(' ')
            .nth(3)
            .map(str::to_owned)
    }
    let root = TestRoot::new()?;
    let owner = root.path().join("owner");
    fs::create_dir_all(&owner)?;
    fs::write(
        owner.join(".bash_profile"),
        "cat /proc/$$/stat > \"$HOME/login-stat\"\n",
    )?;
    let shell = OsStr::new("/bin/bash");
    let path = OsStr::new("/usr/bin:/bin");
    let environment: [(&str, &OsStr); 3] = [
        ("PATH", path),
        ("HOME", owner.as_os_str()),
        ("SHELL", shell),
    ];
    let _app = root.start_with_env(json!({}), &environment).await?;
    let login = fs::read_to_string(owner.join("login-stat"))?;
    let ours = fs::read_to_string("/proc/self/stat")?;
    let (login, ours) = (
        session(&login).ok_or("login shell stat")?,
        session(&ours).ok_or("test stat")?,
    );
    assert_ne!(login, ours, "the login shell shares the server's session");
    Ok(())
}

#[tokio::test]
async fn the_antigravity_editor_launcher_is_not_taken_for_the_engine() -> Result<()> {
    let root = TestRoot::new()?;
    let dir = root.path();
    let owner = dir.join("owner");
    fs::create_dir_all(&owner)?;
    let bin = dir.join("bin");
    fs::create_dir_all(&bin)?;
    executable(
        &bin.join("antigravity"),
        "#!/bin/sh\necho 'Usage: antigravity [options]'\nexit 0\n",
    )?;
    let path = std::env::join_paths([bin.as_path(), Path::new("/bin")])?;
    let environment: [(&str, &OsStr); 2] = [("PATH", &path), ("HOME", owner.as_os_str())];
    let app = root.start_with_env(json!({}), &environment).await?;
    let runtimes = json(app.get("/api/runtimes"), 200).await?;
    let antigravity = runtimes["choices"]
        .as_array()
        .ok_or("missing runtime choices")?
        .iter()
        .find(|row| row["runtime"] == "antigravity")
        .ok_or("Antigravity absent from runtime catalog")?;
    assert_eq!(antigravity["available"], json!(false), "{antigravity}");
    let providers = json(app.get("/api/provider-instances"), 200).await?;
    let installed = providers["providers"]
        .as_array()
        .ok_or("missing providers")?
        .iter()
        .any(|row| row["kind"] == "antigravity" && row["installed"] == true);
    assert!(!installed, "{providers}");
    Ok(())
}
