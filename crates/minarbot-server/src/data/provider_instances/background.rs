//! Which provider runs Minarbot's own background work for an agent.

use super::auth;
use crate::data::{all, string, Result};
use rusqlite::Connection;
use serde_json::Value;
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

/// Minarbot's own background work stays off Antigravity. It goes to an
/// installed, enabled Codex or Claude Code provider: the first one in Settings
/// order that shows a sign-in, or else the first one.
pub(crate) fn background_target<'a>(
    db: &Connection,
    current: &Value,
    model: &'a str,
    executable: impl Fn(&str) -> Option<PathBuf>,
) -> Result<Option<(String, &'a str)>> {
    if current["kind"] != "antigravity" {
        return Ok(Some((string(current, "id").to_owned(), model)));
    }
    let mut installed = all(
        db,
        "SELECT id,kind,binary_path,home_path FROM provider_instances WHERE enabled=1 AND kind IN('codex','claude') ORDER BY rowid",
        [],
    )?;
    installed.retain(|provider| {
        let binary = string(provider, "binary_path");
        let path = if binary.is_empty() {
            executable(string(provider, "kind"))
        } else {
            Some(PathBuf::from(binary))
        };
        path.is_some_and(|path| {
            path.metadata()
                .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })
    });
    let provider = installed
        .iter()
        .find(|provider| auth::local_status(provider)["status"] == "authenticated")
        .or(installed.first());
    Ok(provider.map(|provider| (string(provider, "id").to_owned(), "")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, harness::process::ProbeHome};
    use serde_json::json;

    fn home(credential: Option<&str>) -> db::Result<(ProbeHome, String)> {
        let home = ProbeHome::new()?;
        if let Some(name) = credential {
            std::fs::write(home.0.join(name), "{}")?;
        }
        let path = home.0.to_str().ok_or("home path")?.to_owned();
        Ok((home, path))
    }

    #[test]
    fn background_work_for_antigravity_goes_to_a_signed_in_provider() -> db::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../provider-instances.sql"))?;
        let antigravity = json!({"id":"agy","kind":"antigravity"});
        let codex = json!({"id":"codex","kind":"codex"});
        let target = |provider| {
            background_target(&db, provider, "agent-model", |_| None)
                .map_err(|failure| failure.message)
        };
        assert_eq!(target(&antigravity)?, None);
        let (_signed_out, signed_out) = home(None)?;
        let (_signed_in, signed_in) = home(Some(".credentials.json"))?;
        db.execute(
            "INSERT INTO provider_instances(id,kind,display_name,enabled,binary_path,home_path) VALUES
                ('disabled','claude','Disabled',0,'/bin/sh',?2),
                ('missing','claude','Missing',1,'/does-not-exist',?2),
                ('codex','codex','Codex',1,'/bin/sh',?1),
                ('claude','claude','Claude',1,'/bin/sh',?2)",
            [&signed_out, &signed_in],
        )?;
        assert_eq!(target(&antigravity)?, Some(("claude".into(), "")));
        assert_eq!(target(&codex)?, Some(("codex".into(), "agent-model")));
        // With no sign-in to be seen, the first installed provider still runs:
        // it may sign in through its own environment.
        db.execute("UPDATE provider_instances SET home_path=?", [&signed_out])?;
        assert_eq!(target(&antigravity)?, Some(("codex".into(), "")));
        Ok(())
    }
}
