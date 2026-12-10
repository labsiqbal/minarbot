use super::{all, string, valid_slug};
use crate::data::provider_store;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};

pub(crate) fn migrate_legacy(db: &Connection) -> crate::db::Result<()> {
    let table = |name: &str| -> rusqlite::Result<bool> {
        Ok(db
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?",
                [name],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    };
    let database = db
        .query_row("PRAGMA database_list", [], |row| row.get::<_, String>(2))
        .map(PathBuf::from)
        .map_err(|_| "Cannot read database path")?;
    if database.as_os_str().is_empty() {
        return Ok(());
    }
    let data_root = database
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or("Cannot resolve database directory")?;
    let has_runtime = all(db, "PRAGMA table_info(agents)", [])
        .map_err(|_| "Cannot read agent columns")?
        .iter()
        .any(|column| column["name"] == "runtime");
    if table("engine_logins")? {
        let logins = all(
            db,
            "SELECT id,runtime,name,created FROM engine_logins WHERE runtime IN('codex','claude')",
            [],
        )
        .map_err(|_| "Cannot read legacy engine logins")?;
        for login in logins {
            let id = string(&login, "id");
            let runtime = string(&login, "runtime");
            let instance_id = format!("{runtime}-{id}");
            let home = data_root.join("engine-logins").join(runtime).join(id);
            db.execute(
                "INSERT OR IGNORE INTO provider_instances(id,kind,display_name,home_path,created,updated) VALUES(?,?,?,?,?,?)",
                params![instance_id, runtime, string(&login, "name"), home.to_string_lossy(), string(&login, "created"), string(&login, "created")],
            )?;
            // Older partial migrations created this row without its managed
            // home. Repair it in place so the login account is never lost.
            db.execute(
                "UPDATE provider_instances SET home_path=? WHERE id=? AND home_path=''",
                params![home.to_string_lossy(), instance_id],
            )?;
        }
    }
    if table("provider_accounts")? {
        let accounts = all(
            db,
            "SELECT id,name,family,base_url,key_ciphertext,default_model FROM provider_accounts WHERE family IN('openai-compatible','anthropic')",
            [],
        )
        .map_err(|_| "Cannot read legacy provider accounts")?;
        let managed_root = data_root.join("provider-instances");
        fs::create_dir_all(&managed_root)?;
        fs::set_permissions(&managed_root, fs::Permissions::from_mode(0o700))?;
        for account in accounts {
            let account_id = string(&account, "id");
            let family = string(&account, "family");
            let runtime = if family == "anthropic" {
                "claude"
            } else {
                "codex"
            };
            let instance_id = format!("{runtime}-api-{account_id}");
            if !valid_slug(&instance_id) {
                continue;
            }
            let home = managed_root.join(&instance_id);
            fs::create_dir_all(&home)?;
            fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
            let (environment, config) = if let Some(secret) =
                provider_store::reencrypt_legacy_secret(
                    &database,
                    account_id,
                    &instance_id,
                    string(&account, "key_ciphertext"),
                ) {
                if runtime == "codex" {
                    let key_name = "MINARBOT_CODEX_PROVIDER_KEY";
                    let config = format!(
                        "model = {}\nmodel_provider = \"minarbot\"\n[model_providers.minarbot]\nname = \"Minarbot provider\"\nbase_url = {}\nwire_api = \"responses\"\nenv_key = \"{key_name}\"\nrequires_openai_auth = false\nsupports_websockets = false\n",
                        json!(string(&account, "default_model")),
                        json!(string(&account, "base_url").trim_end_matches('/')),
                    );
                    (
                        json!([{"name":key_name,"value":secret,"secret":true}]),
                        Some(config),
                    )
                } else {
                    let base = string(&account, "base_url")
                        .trim_end_matches('/')
                        .trim_end_matches("/v1");
                    (
                        json!([
                            {"name":"ANTHROPIC_BASE_URL","value":base,"secret":false},
                            {"name":"ANTHROPIC_API_KEY","value":secret,"secret":true},
                        ]),
                        None,
                    )
                }
            } else {
                (json!([]), None)
            };
            db.execute(
                "INSERT OR IGNORE INTO provider_instances(id,kind,display_name,home_path,environment,created,updated) VALUES(?,?,?,?,?,?,?)",
                params![instance_id, runtime, string(&account, "name"), home.to_string_lossy(), environment.to_string(), "", ""],
            )?;
            if environment != json!([]) {
                db.execute(
                    "UPDATE provider_instances SET home_path=?,environment=? WHERE id=? AND (home_path='' OR environment='[]' OR environment LIKE '%legacyAccountId%')",
                    params![home.to_string_lossy(), environment.to_string(), instance_id],
                )?;
            } else {
                db.execute(
                    "UPDATE provider_instances SET home_path=? WHERE id=? AND home_path=''",
                    params![home.to_string_lossy(), instance_id],
                )?;
            }
            if let Some(config) = config {
                let path = home.join("config.toml");
                if !path.exists() {
                    let mut file = OpenOptions::new()
                        .create(true)
                        .truncate(true)
                        .write(true)
                        .mode(0o600)
                        .open(path)?;
                    std::io::Write::write_all(&mut file, config.as_bytes())?;
                }
            }
        }
        if has_runtime {
            db.execute(
                "UPDATE agents SET provider_instance=CASE WHEN provider_account<>'' AND EXISTS(SELECT 1 FROM provider_accounts p WHERE p.id=agents.provider_account AND p.family IN('openai-compatible','anthropic')) THEN CASE WHEN (SELECT family FROM provider_accounts p WHERE p.id=agents.provider_account)='anthropic' THEN 'claude-api-' ELSE 'codex-api-' END||provider_account ELSE provider_instance END, runtime=CASE WHEN provider_account<>'' AND EXISTS(SELECT 1 FROM provider_accounts p WHERE p.id=agents.provider_account AND p.family IN('openai-compatible','anthropic')) THEN CASE WHEN (SELECT family FROM provider_accounts p WHERE p.id=agents.provider_account)='anthropic' THEN 'claude' ELSE 'codex' END ELSE runtime END, model=CASE WHEN model='' AND provider_account<>'' THEN coalesce((SELECT default_model FROM provider_accounts p WHERE p.id=agents.provider_account),'') ELSE model END WHERE provider_instance=''",
                [],
            )?;
            // Gemini API accounts have no CLI instance in this wave. Keep the
            // agent profile and model, but make it visibly unconfigured.
            db.execute(
                "UPDATE agents SET runtime='codex',provider_instance='' WHERE runtime='api' AND provider_account IN(SELECT id FROM provider_accounts WHERE family='gemini')",
                [],
            )?;
        } else {
            db.execute(
                "UPDATE agents SET provider_instance=CASE WHEN provider_account<>'' AND EXISTS(SELECT 1 FROM provider_accounts p WHERE p.id=agents.provider_account AND p.family IN('openai-compatible','anthropic')) THEN CASE WHEN (SELECT family FROM provider_accounts p WHERE p.id=agents.provider_account)='anthropic' THEN 'claude-api-' ELSE 'codex-api-' END||provider_account ELSE provider_instance END, model=CASE WHEN model='' AND provider_account<>'' THEN coalesce((SELECT default_model FROM provider_accounts p WHERE p.id=agents.provider_account),'') ELSE model END WHERE provider_instance=''",
                [],
            )?;
        }
    }
    if table("engine_logins")? && has_runtime {
        db.execute(
            "UPDATE agents SET provider_instance=CASE WHEN provider_account='device' AND runtime IN('codex','claude') THEN runtime WHEN provider_account LIKE 'login:%' AND runtime IN('codex','claude') THEN runtime||'-'||substr(provider_account,7) ELSE provider_instance END WHERE provider_instance=''",
            [],
        )?;
    }
    for column in ["runtime", "provider_account", "backup_model"] {
        let present = all(db, "PRAGMA table_info(agents)", [])
            .map_err(|error| error.message)?
            .iter()
            .any(|row| row["name"] == column);
        if present {
            db.execute(&format!("ALTER TABLE agents DROP COLUMN {column}"), [])?;
        }
    }
    if table("provider_accounts")? {
        db.execute_batch("DROP TABLE provider_accounts")?;
    }
    if table("engine_logins")? {
        db.execute_batch("DROP TABLE engine_logins")?;
    }
    Ok(())
}
