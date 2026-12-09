//! `/api/settings/decisions`: the owner's decision model settings. API keys
//! live in Vault as private secrets; responses never include them.

use super::*;
use crate::computer::vault;

/// The provider to use and its key: the preferred one when its key is saved,
/// otherwise the first provider with a key.
pub(super) fn key(
    state: &AppState,
    db: &Connection,
    preference: &str,
) -> Result<Option<(Provider, String)>> {
    let mut order = Provider::ALL.to_vec();
    order.sort_by_key(|provider| provider.id() != preference);
    for provider in order {
        if let Some(key) = vault::private_secret(state, db, provider.vault_name(), provider.site())?
            .filter(|key| !key.is_empty())
        {
            return Ok(Some((provider, key)));
        }
    }
    Ok(None)
}

fn key_with_vault(
    db: &Connection,
    vault_key: Option<&ring::aead::LessSafeKey>,
    preference: &str,
) -> Result<Option<(Provider, String)>> {
    let mut order = Provider::ALL.to_vec();
    order.sort_by_key(|provider| provider.id() != preference);
    for provider in order {
        if let Some(key) =
            vault::private_secret_with_key(db, vault_key, provider.vault_name(), provider.site())?
                .filter(|key| !key.is_empty())
        {
            return Ok(Some((provider, key)));
        }
    }
    Ok(None)
}

fn has_decision_secrets(db: &Connection) -> Result<bool> {
    for provider in Provider::ALL {
        if crate::data::exists(
            db,
            "SELECT 1 FROM vault_entries WHERE name=? AND kind='secret'",
            [provider.vault_name()],
        )? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn status_with_key(db: &Connection, vault_key: Option<&ring::aead::LessSafeKey>) -> Result<Value> {
    let row = one(db, "SELECT * FROM decision_settings WHERE id=1", [])?;
    let field = |name: &str, default: bool| row.as_ref().map_or(default, |row| row[name] == 1);
    let preference = row.as_ref().map_or("auto", |row| string(row, "provider"));
    // A locked keyring reads as no key; Vault itself explains how to unlock.
    let saved = |provider: Provider| {
        vault::private_secret_with_key(db, vault_key, provider.vault_name(), provider.site())
            .ok()
            .flatten()
            .is_some()
    };
    let active = key_with_vault(db, vault_key, preference)
        .ok()
        .flatten()
        .map(|(provider, _)| provider.id());
    Ok(json!({
        "enabled": field("enabled", false),
        "memory": field("memory", true),
        "routing": field("routing", true),
        "ui": field("ui", true),
        "provider": preference,
        "model": row.as_ref().map_or("", |row| string(row, "model")),
        "revision": row.as_ref().and_then(|row| row["revision"].as_i64()).unwrap_or(0),
        "keys": Provider::ALL.iter().map(|p| (p.id().to_owned(), json!(saved(*p)))).collect::<serde_json::Map<_, _>>(),
        "active": active,
        "defaults": Provider::ALL.iter().map(|p| (p.id().to_owned(), json!(p.default_model()))).collect::<serde_json::Map<_, _>>(),
    }))
}

fn provider(id: &str) -> Option<Provider> {
    Provider::ALL
        .into_iter()
        .find(|provider| provider.id() == id)
}

fn valid_model(model: &str) -> bool {
    model.len() <= 100
        && model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:/~@".contains(&c))
}

fn validate_save(body: &Value) -> Result<(i64, Option<Provider>)> {
    let flag = |name: &str| body[name].as_bool();
    let key = &body["key"];
    let valid_key = key.is_null()
        || closed(key, &["provider", "value"])
            && provider(string(key, "provider")).is_some()
            && key["value"].as_str().is_some_and(|value| {
                (8..=512).contains(&value.len()) && value.bytes().all(|c| c.is_ascii_graphic())
            });
    if !closed(
        body,
        &[
            "id", "revision", "enabled", "memory", "routing", "ui", "provider", "model", "key",
        ],
    ) || [flag("enabled"), flag("memory"), flag("routing"), flag("ui")].contains(&None)
        || !matches!(string(body, "provider"), "auto" | "typesafe" | "openrouter")
        || !body["model"].as_str().is_some_and(valid_model)
        || !valid_key
    {
        return Err(error(400, "Invalid decision model settings."));
    }
    let revision = body["revision"]
        .as_i64()
        .ok_or_else(|| error(400, "Invalid revision."))?;
    Ok((revision, provider(string(key, "provider"))))
}

fn save_with_key(
    db: &Connection,
    vault_key: Option<&ring::aead::LessSafeKey>,
    revision: i64,
    saved_provider: Option<Provider>,
    body: &Value,
) -> Result<()> {
    let flag = |name: &str| body[name].as_bool();
    let current = one(db, "SELECT revision FROM decision_settings WHERE id=1", [])?
        .and_then(|row| row["revision"].as_i64())
        .unwrap_or(0);
    if current != revision {
        return Err(error(409, "Decision model settings changed. Reload them."));
    }
    if let Some(saved) = saved_provider {
        let vault_key =
            vault_key.ok_or_else(|| error(503, "Unlock the system keyring to use Vault."))?;
        vault::store_private_secret_with_key(
            db,
            vault_key,
            saved.vault_name(),
            saved.site(),
            string(&body["key"], "value"),
        )?;
    }
    db.execute(
        "INSERT INTO decision_settings(id,enabled,memory,routing,ui,provider,model,revision)
           VALUES(1,?,?,?,?,?,?,1) ON CONFLICT(id) DO UPDATE SET
           enabled=excluded.enabled,memory=excluded.memory,routing=excluded.routing,
           ui=excluded.ui,provider=excluded.provider,model=excluded.model,revision=revision+1",
        params![
            flag("enabled"),
            flag("memory"),
            flag("routing"),
            flag("ui"),
            string(body, "provider"),
            string(body, "model"),
        ],
    )?;
    Ok(())
}

/// One small yes/no question, to check the key and the provider answer.
async fn check(state: &AppState) -> Result<Value> {
    let has_secrets = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        has_decision_secrets(&guard.connection)?
    };
    let vault_key = if has_secrets {
        Some(vault::load_key_async(state, false).await?)
    } else {
        None
    };
    let decider = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let row = one(
            db,
            "SELECT provider,model FROM decision_settings WHERE id=1",
            [],
        )?;
        let preference = row.as_ref().map_or("auto", |row| string(row, "provider"));
        let (provider, key) = key_with_vault(db, vault_key.as_ref(), preference)?
            .ok_or_else(|| error(409, "Save a TypeSafe or OpenRouter API key first."))?;
        Decider::new(
            state,
            provider,
            key,
            row.as_ref().map_or("", |row| string(row, "model")),
        )
    };
    let started = std::time::Instant::now();
    let questions =
        json!({"check": {"type": "noul", "instructions": "Is the sky blue on a clear day?"}});
    let reply = decider
        .request(&json!("A clear summer afternoon."), &questions)
        .await
        .map_err(|reason| {
            error(
                502,
                format!("The decision model did not answer ({reason})."),
            )
        })?;
    Ok(json!({
        "provider": decider.provider.id(),
        "model": decider.model,
        "yes": yes(&reply.answers["check"]),
        "milliseconds": started.elapsed().as_millis() as u64,
    }))
}

pub(crate) async fn route(
    state: &AppState,
    path: &str,
    method: &Method,
    body: &Value,
) -> Result<Value> {
    match (path, method) {
        ("/api/settings/decisions", &Method::GET) => {
            let has_secrets = {
                let guard = state.database.lock().map_err(|_| Failure::storage())?;
                has_decision_secrets(&guard.connection)?
            };
            let vault_key = if has_secrets {
                vault::load_key_async(state, false).await.ok()
            } else {
                None
            };
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            status_with_key(&guard.connection, vault_key.as_ref())
        }
        ("/api/settings/decisions", &Method::POST) => {
            let (revision, saved_provider) = validate_save(body)?;
            let vault_key = if saved_provider.is_some() {
                Some(vault::load_key_async(state, true).await?)
            } else {
                let has_secrets = {
                    let guard = state.database.lock().map_err(|_| Failure::storage())?;
                    has_decision_secrets(&guard.connection)?
                };
                if has_secrets {
                    vault::load_key_async(state, false).await.ok()
                } else {
                    None
                }
            };
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            let db = &guard.connection;
            transaction(db, || {
                save_with_key(db, vault_key.as_ref(), revision, saved_provider, body)
            })?;
            status_with_key(db, vault_key.as_ref())
        }
        ("/api/settings/decisions/check", &Method::POST) => check(state).await,
        _ => Err(error(
            405,
            "Use GET to read or POST to save decision model settings.",
        )),
    }
}
