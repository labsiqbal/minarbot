//! The Codex home of Minarbot's background calls (memory, summaries,
//! checks): the owner's sign-in and nothing else, so such a call starts none
//! of the tool servers in the owner's Codex configuration and loads none of
//! the owner's global instructions.
//!
//! The sign-in files are links to the owner's own, so a background call and
//! the owner's Codex share one sign-in and one lock. Should Codex replace the
//! link with a file when it refreshes the sign-in, [`Home::settle`] carries
//! the refreshed sign-in back to the owner's home and links it again.

use crate::harness::{config, Result};
use crate::web::Failure;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The files of a Codex sign-in, linked from the owner's home.
const SIGN_IN: [&str; 3] = ["auth.json", "auth.json.lock", "auth.lock"];

pub(super) struct Home {
    pub(super) path: PathBuf,
    source: PathBuf,
}

/// The owner's Codex home for this environment: `CODEX_HOME`, else
/// `~/.codex`.
fn source(env: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(home) = env.get("CODEX_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    env.get("HOME")
        .cloned()
        .or_else(|| std::env::var("HOME").ok())
        .filter(|v| !v.is_empty())
        .map(|home| Path::new(&home).join(".codex"))
}

/// Prepares the background home for the owner's Codex home in `env`, under
/// Minarbot's harness homes, and points `env` at it.
pub(super) fn codex(state: &crate::AppState, env: &mut HashMap<String, String>) -> Result<Home> {
    let source = source(env).ok_or_else(Failure::storage)?;
    let root = config::homes_root(&state.config.database).map_err(|_| Failure::storage())?;
    let home = prepare(&root, &source).map_err(|_| Failure::storage())?;
    env.insert(
        "CODEX_HOME".into(),
        home.path.to_string_lossy().into_owned(),
    );
    Ok(home)
}

/// The home for `source` inside `root`, with an empty configuration and
/// links to the sign-in files `source` has.
pub(super) fn prepare(root: &Path, source: &Path) -> std::io::Result<Home> {
    use sha2::{Digest, Sha256};
    let digest = format!(
        "{:x}",
        Sha256::digest(source.as_os_str().as_encoded_bytes())
    );
    let path = root.join(format!("background-codex-{}", &digest[..16]));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)?;
    let config = path.join("config.toml");
    if !config.exists() {
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&config)?;
    }
    let home = Home {
        path,
        source: source.to_owned(),
    };
    home.link()?;
    Ok(home)
}

impl Home {
    /// Links each sign-in file of the owner's home that is not linked yet.
    fn link(&self) -> std::io::Result<()> {
        for name in SIGN_IN {
            let (target, link) = (self.source.join(name), self.path.join(name));
            if fs::read_link(&link).is_ok_and(|to| to == target) {
                continue;
            }
            if !target.exists() {
                continue;
            }
            match fs::symlink_metadata(&link) {
                Ok(meta) if meta.is_dir() => continue,
                Ok(_) => fs::remove_file(&link)?,
                Err(_) => {}
            }
            std::os::unix::fs::symlink(&target, &link)?;
        }
        Ok(())
    }

    /// After a call: a sign-in Codex refreshed into a file of this home goes
    /// back to the owner's home, which the link then shows again.
    pub(super) fn settle(&self) -> std::io::Result<()> {
        let link = self.path.join("auth.json");
        let refreshed = fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_file());
        if refreshed {
            let bytes = fs::read(&link)?;
            let target = self.source.join("auth.json");
            let staged = self
                .source
                .join(format!(".auth.json.{}", uuid::Uuid::new_v4()));
            {
                use std::io::Write;
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&staged)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
            }
            fs::rename(&staged, &target)?;
            fs::remove_file(&link)?;
        }
        self.link()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::process::ProbeHome;

    #[test]
    fn background_home_holds_only_the_owners_sign_in_and_returns_a_refresh() -> std::io::Result<()>
    {
        let scratch = ProbeHome::new()?;
        let owner = scratch.0.join("owner-codex");
        fs::create_dir_all(&owner)?;
        fs::write(owner.join("auth.json"), "signed-in")?;
        fs::write(
            owner.join("config.toml"),
            "[mcp_servers.tool]\ncommand = \"x\"\n",
        )?;
        fs::write(owner.join("AGENTS.md"), "Owner rules.")?;
        let root = scratch.0.join("homes");
        let home = prepare(&root, &owner)?;
        assert_eq!(
            fs::read_to_string(home.path.join("auth.json"))?,
            "signed-in"
        );
        assert!(fs::symlink_metadata(home.path.join("auth.json"))?.is_symlink());
        assert_eq!(fs::read_to_string(home.path.join("config.toml"))?, "");
        assert!(!home.path.join("AGENTS.md").exists());
        assert!(!home.path.join("auth.lock").exists());
        // The same owner home gets the same background home.
        assert_eq!(prepare(&root, &owner)?.path, home.path);

        // Codex wrote a refreshed sign-in in place of the link.
        fs::remove_file(home.path.join("auth.json"))?;
        fs::write(home.path.join("auth.json"), "refreshed")?;
        home.settle()?;
        assert_eq!(fs::read_to_string(owner.join("auth.json"))?, "refreshed");
        assert!(fs::symlink_metadata(home.path.join("auth.json"))?.is_symlink());
        // A link left alone stays as it is.
        home.settle()?;
        assert_eq!(fs::read_to_string(owner.join("auth.json"))?, "refreshed");
        Ok(())
    }

    #[test]
    fn owners_codex_home_comes_from_codex_home_then_home() {
        let env = HashMap::from([("CODEX_HOME".to_owned(), "/x/codex".to_owned())]);
        assert_eq!(source(&env), Some(PathBuf::from("/x/codex")));
        let env = HashMap::from([("HOME".to_owned(), "/home/o".to_owned())]);
        assert_eq!(source(&env), Some(PathBuf::from("/home/o/.codex")));
    }
}
