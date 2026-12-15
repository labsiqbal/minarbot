//! What each key protects, and how those secrets are cleared when their key is
//! gone, so nothing shows as set while it cannot be read.
//!
//! A cleared secret goes back to the state it had before it was entered, and a
//! line naming it is kept in `secret_reentry` for the Backup & restore screen.
//! An MCP token is the one exception: an empty token means "send none", so a
//! cleared one is marked `cleared` and using the connection asks for it again.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

type Result<T> = std::result::Result<T, rusqlite::Error>;

/// A key Minarbot keeps in a file beside the database (`<database><suffix>`).
pub struct FileKey {
    pub suffix: &'static str,
    /// What the owner loses without it, as the Backup & restore screen says it.
    pub protects: &'static str,
}

pub const FILE_KEYS: [FileKey; 7] = [
    FileKey {
        suffix: ".provider-key",
        protects: "Provider keys and the voice service key",
    },
    FileKey {
        suffix: ".composio-key",
        protects: "The connected apps key",
    },
    FileKey {
        suffix: ".peer-key",
        protects: "Paired machines",
    },
    FileKey {
        suffix: ".mcp-key",
        protects: "MCP connection tokens",
    },
    FileKey {
        suffix: ".routine-webhook-key",
        protects: "Routine webhook signing secrets",
    },
    FileKey {
        suffix: ".agent-mail-key",
        protects: "Agent email",
    },
    FileKey {
        suffix: ".project-env-key",
        protects: "Project environment secrets",
    },
];

pub const VAULT: &str = "Vault entries and the decision model key";

pub fn file_key(suffix: &str) -> Option<&'static FileKey> {
    FILE_KEYS.iter().find(|key| key.suffix == suffix)
}

fn table(db: &Connection, name: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [name],
        |row| row.get(0),
    )
}

fn exists(db: &Connection, name: &str, sql: &str) -> Result<bool> {
    Ok(table(db, name)? && db.prepare(sql)?.exists([])?)
}

/// Whether data encrypted under the file key `suffix` exists.
pub fn holds(db: &Connection, suffix: &str) -> Result<bool> {
    Ok(match suffix {
        ".provider-key" => {
            exists(db, "provider_instances", "SELECT 1 FROM provider_instances p, json_each(p.environment) e WHERE json_extract(e.value,'$.secret') AND coalesce(json_extract(e.value,'$.value'),'')<>''")?
                || exists(db, "voice_settings", "SELECT 1 FROM voice_settings WHERE coalesce(api_key,'')<>'' OR coalesce(custom_key,'')<>''")?
        }
        ".composio-key" => exists(db, "composio_settings", "SELECT 1 FROM composio_settings")?,
        ".peer-key" => exists(db, "paired_machines", "SELECT 1 FROM paired_machines")?,
        ".mcp-key" => exists(db, "mcp_connections", "SELECT 1 FROM mcp_connections WHERE token NOT IN('','cleared')")?,
        ".routine-webhook-key" => exists(db, "webhooks", "SELECT 1 FROM webhooks WHERE secret<>''")?,
        ".agent-mail-key" => {
            exists(db, "agent_email_messages", "SELECT 1 FROM agent_email_messages")?
                || exists(db, "agent_email_drafts", "SELECT 1 FROM agent_email_drafts")?
                || exists(db, "agent_email_settings", "SELECT 1 FROM agent_email_settings WHERE secret IS NOT NULL")?
        }
        ".project-env-key" => {
            exists(db, "project_environment", "SELECT 1 FROM project_environment")?
                || exists(db, "project_environment_redactions", "SELECT 1 FROM project_environment_redactions")?
        }
        _ => false,
    })
}

pub fn holds_vault(db: &Connection) -> Result<bool> {
    exists(db, "vault_entries", "SELECT 1 FROM vault_entries")
}

pub fn holds_hub(db: &Connection) -> Result<bool> {
    exists(db, "hub_link_identity", "SELECT 1 FROM hub_link_identity")
}

fn note(db: &Connection, item: String) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO secret_reentry(item) VALUES(?)",
        [item],
    )?;
    Ok(())
}

fn names(db: &Connection, name: &str, sql: &str) -> Result<Vec<String>> {
    if !table(db, name)? {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare(sql)?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

fn clear_provider_instances(db: &Connection) -> Result<()> {
    if !table(db, "provider_instances")? {
        return Ok(());
    }
    let rows = {
        let mut statement =
            db.prepare("SELECT id,display_name,environment FROM provider_instances")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>>>()?
    };
    for (id, display, environment) in rows {
        let Ok(Value::Array(mut values)) = serde_json::from_str::<Value>(&environment) else {
            continue;
        };
        let mut changed = false;
        for value in &mut values {
            if value["secret"] == true && value["value"].as_str().is_some_and(|v| !v.is_empty()) {
                value["value"] = Value::String(String::new());
                changed = true;
                let name = value["name"].as_str().unwrap_or_default();
                note(db, format!("{display}: {name}"))?;
            }
        }
        if changed {
            db.execute(
                "UPDATE provider_instances SET environment=?,revision=revision+1 WHERE id=?",
                params![Value::Array(values).to_string(), id],
            )?;
        }
    }
    Ok(())
}

/// Clears what the file key `suffix` protects.
pub fn clear(db: &Connection, suffix: &str) -> Result<()> {
    create(db)?;
    match suffix {
        ".provider-key" => {
            clear_provider_instances(db)?;
            if exists(
                db,
                "voice_settings",
                "SELECT 1 FROM voice_settings WHERE coalesce(api_key,'')<>'' OR coalesce(custom_key,'')<>''",
            )? {
                db.execute("UPDATE voice_settings SET api_key=NULL,custom_key=NULL", [])?;
                note(db, "Voice service key".into())?;
            }
        }
        ".composio-key" if holds(db, suffix)? => {
            db.execute("DELETE FROM composio_settings", [])?;
            note(db, "Connected apps key".into())?;
        }
        ".peer-key" => {
            for name in names(db, "paired_machines", "SELECT name FROM paired_machines")? {
                note(db, format!("Paired machine {name}: pair it again"))?;
            }
            if table(db, "paired_machines")? {
                db.execute_batch(
                    "DELETE FROM machine_update_policy WHERE environment_id IN(SELECT environment_id FROM paired_machines);
                     DELETE FROM paired_machines;",
                )?;
            }
        }
        ".mcp-key" => {
            for name in names(
                db,
                "mcp_connections",
                "SELECT name FROM mcp_connections WHERE token NOT IN('','cleared')",
            )? {
                note(db, format!("MCP connection {name}: token"))?;
            }
            if table(db, "mcp_connections")? {
                db.execute(
                    "UPDATE mcp_connections SET token='cleared',enabled=0,revision=revision+1 WHERE token NOT IN('','cleared')",
                    [],
                )?;
            }
        }
        ".routine-webhook-key" => {
            let sql = "SELECT coalesce((SELECT name FROM routines r WHERE r.id=w.routine),w.routine) FROM webhooks w WHERE w.secret<>''";
            for name in names(db, "webhooks", sql)? {
                note(db, format!("Webhook signing secret of routine {name}"))?;
            }
            if table(db, "webhooks")? {
                db.execute("UPDATE webhooks SET secret='' WHERE secret<>''", [])?;
            }
        }
        ".agent-mail-key" if holds(db, suffix)? => {
            let messages: i64 = if table(db, "agent_email_messages")? {
                db.query_row("SELECT count(*) FROM agent_email_messages", [], |r| {
                    r.get(0)
                })?
            } else {
                0
            };
            for (name, sql) in [
                ("agent_email_messages", "DELETE FROM agent_email_messages"),
                ("agent_email_drafts", "DELETE FROM agent_email_drafts"),
                ("agent_email_settings", "UPDATE agent_email_settings SET secret=NULL,revision=revision+1 WHERE secret IS NOT NULL"),
            ] {
                if table(db, name)? {
                    db.execute(sql, [])?;
                }
            }
            note(
                db,
                format!(
                    "Agent email: receiving secret ({messages} messages could not be carried over)"
                ),
            )?;
        }
        ".project-env-key" => {
            let sql = if table(db, "projects")? {
                "SELECT coalesce((SELECT name FROM projects p WHERE p.id=e.project),e.project)||': '||e.name FROM project_environment e"
            } else {
                "SELECT e.project||': '||e.name FROM project_environment e"
            };
            for name in names(db, "project_environment", sql)? {
                note(db, format!("Project environment secret {name}"))?;
            }
            for (name, sql) in [
                ("project_environment", "DELETE FROM project_environment"),
                (
                    "project_environment_redactions",
                    "DELETE FROM project_environment_redactions",
                ),
            ] {
                if table(db, name)? {
                    db.execute(sql, [])?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Clears Vault: its entries (the decision model key among them) and the name
/// of the key they were sealed with, so Vault makes a new key on its next save.
pub fn clear_vault(db: &Connection) -> Result<()> {
    create(db)?;
    for name in names(db, "vault_entries", "SELECT name FROM vault_entries")? {
        note(db, format!("Vault entry {name}"))?;
    }
    for (name, sql) in [
        ("vault_grants", "DELETE FROM vault_grants"),
        ("vault_entries", "DELETE FROM vault_entries"),
        ("vault_key", "DELETE FROM vault_key"),
    ] {
        if table(db, name)? {
            db.execute(sql, [])?;
        }
    }
    Ok(())
}

/// Forgets the hub link, whose identity keys did not come along.
pub fn clear_hub(db: &Connection) -> Result<()> {
    create(db)?;
    if holds_hub(db)? {
        db.execute("DELETE FROM hub_link_identity", [])?;
        note(db, "Hub link: link this computer again".into())?;
    }
    Ok(())
}

pub fn create(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS secret_reentry(item TEXT PRIMARY KEY) STRICT;")
}

/// The secrets cleared since the owner last dismissed the list.
pub fn reentry(db: &Connection) -> Result<Vec<String>> {
    names(
        db,
        "secret_reentry",
        "SELECT item FROM secret_reentry ORDER BY item",
    )
}

pub fn dismiss(db: &Connection) -> Result<()> {
    if table(db, "secret_reentry")? {
        db.execute("DELETE FROM secret_reentry", [])?;
    }
    Ok(())
}

/// The Vault key's name, when Vault has one.
pub fn vault_key_name(db: &Connection) -> Result<Option<String>> {
    if !table(db, "vault_key")? {
        return Ok(None);
    }
    db.query_row("SELECT name FROM vault_key WHERE id=1", [], |row| {
        row.get(0)
    })
    .optional()
}

/// The hub link's installation, whose keyring entries hold its identity keys.
pub fn hub_installation(db: &Connection) -> Result<Option<String>> {
    if !table(db, "hub_link_identity")? {
        return Ok(None);
    }
    db.query_row(
        "SELECT installation_id FROM hub_link_identity WHERE id=1",
        [],
        |row| row.get(0),
    )
    .optional()
}

#[cfg(test)]
#[path = "clear_tests.rs"]
mod tests;
