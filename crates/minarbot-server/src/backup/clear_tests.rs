use super::*;
use crate::backup::keys::{clear_missing, Installed};
use crate::db;

struct Folder(std::path::PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A database holding one secret of every kind a key protects.
fn seeded() -> db::Result<(Folder, db::Database)> {
    let folder =
        Folder(std::env::temp_dir().join(format!("minarbot-clear-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&folder.0)?;
    let database = db::open(&folder.0.join("state.sqlite"), false, 0)?;
    crate::initialize_local(&database)?;
    database.connection.execute_batch(
        r#"PRAGMA foreign_keys=OFF;
        INSERT INTO provider_instances(id,kind,display_name,environment) VALUES
            ('keyed','openai-compatible','Keyed','[{"name":"OPENAI_BASE_URL","value":"https://models","secret":false},{"name":"OPENAI_API_KEY","value":"sealed","secret":true}]');
        INSERT INTO voice_settings VALUES(1,'r','{}','sealed','sealed');
        INSERT INTO composio_settings VALUES(1,1,'sealed');
        INSERT INTO paired_machines VALUES('machine','Desk','https://desk.example','sealed','local',NULL,'paired','online','1',NULL,'[]',1);
        INSERT INTO machine_update_policy VALUES('machine',1);
        INSERT INTO mcp_connections VALUES('docs','Docs','https://mcp.example','sealed','[]',1,1),('open','Open','https://open.example','','[]',1,1);
        INSERT INTO webhooks VALUES('routine','native-routine','sealed','','[]',1);
        UPDATE agent_email_settings SET secret='sealed';
        INSERT INTO agent_email_messages(id,agent,received,digest,ciphertext) VALUES('mail','agent',1,'d','sealed');
        INSERT INTO project_environment VALUES('project','TOKEN','sealed',1);
        INSERT INTO project_environment_redactions VALUES('project','TOKEN','sealed');
        INSERT INTO vault_key VALUES(1,'vault-aead/test');
        INSERT INTO vault_entries VALUES('github','secret',1,x'00');
        INSERT INTO hub_link_identity VALUES(1,'installation','node','https://hub.example','key',NULL,NULL,NULL,0);"#,
    )?;
    Ok((folder, database))
}

fn holds_any(db: &Connection) -> Result<Vec<&'static str>> {
    let mut held = Vec::new();
    for key in &FILE_KEYS {
        if holds(db, key.suffix)? {
            held.push(key.suffix);
        }
    }
    if holds_vault(db)? {
        held.push("vault");
    }
    if holds_hub(db)? {
        held.push("hub");
    }
    Ok(held)
}

#[test]
fn every_secret_without_its_key_is_cleared_and_listed_for_reentry() -> db::Result<()> {
    let (_folder, database) = seeded()?;
    let db = &database.connection;
    ensure_all_held(db)?;
    clear_missing(db, &Installed::default())?;
    let held = holds_any(db)?;
    if !held.is_empty() {
        return Err(format!("still held after clearing: {held:?}").into());
    }
    let listed = reentry(db)?;
    for expected in [
        "Keyed: OPENAI_API_KEY",
        "Voice service key",
        "Connected apps key",
        "Paired machine Desk: pair it again",
        "MCP connection Docs: token",
        "Webhook signing secret of routine routine",
        "Agent email: receiving secret (1 messages could not be carried over)",
        "Project environment secret project: TOKEN",
        "Vault entry github",
        "Hub link: link this computer again",
    ] {
        if !listed.iter().any(|item| item == expected) {
            return Err(format!("{expected:?} is not listed: {listed:?}").into());
        }
    }
    let environment: String = db.query_row(
        "SELECT environment FROM provider_instances WHERE id='keyed'",
        [],
        |row| row.get(0),
    )?;
    if !environment.contains(r#""value":"https://models""#) || environment.contains("sealed") {
        return Err(format!("provider settings: {environment}").into());
    }
    let tokens: Vec<(String, i64)> = db
        .prepare("SELECT token,enabled FROM mcp_connections ORDER BY id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_>>()?;
    if tokens != [("cleared".to_owned(), 0), (String::new(), 1)] {
        return Err(format!("MCP connections: {tokens:?}").into());
    }
    clear_missing(db, &Installed::default())?;
    if reentry(db)?.len() != listed.len() {
        return Err("a second pass listed more".into());
    }
    dismiss(db)?;
    if !reentry(db)?.is_empty() {
        return Err("dismissed list kept items".into());
    }
    Ok(())
}

fn ensure_all_held(db: &Connection) -> db::Result<()> {
    let held = holds_any(db)?;
    if held.len() != FILE_KEYS.len() + 2 {
        return Err(format!("the seed holds only {held:?}").into());
    }
    Ok(())
}

#[test]
fn secrets_whose_keys_came_along_are_kept() -> db::Result<()> {
    let (_folder, database) = seeded()?;
    let db = &database.connection;
    let installed = Installed {
        files: FILE_KEYS.iter().map(|key| key.suffix.to_owned()).collect(),
        vault: true,
        hub: true,
    };
    clear_missing(db, &installed)?;
    ensure_all_held(db)?;
    if !reentry(db)?.is_empty() {
        return Err("kept secrets were listed for re-entry".into());
    }
    Ok(())
}
