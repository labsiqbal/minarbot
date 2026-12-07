use super::*;

#[test]
fn secret_environment_is_redacted() -> Result<()> {
    let values = parse_environment(
        Some(&json!({"TOKEN":{"value":"secret","secret":true},"MODE":"fast"})),
        "[]",
    )?;
    assert_eq!(values.len(), 2);
    assert!(values.iter().any(|value| value["secret"] == true));
    Ok(())
}

#[test]
fn slugs_reject_paths() {
    assert!(valid_slug("codex"));
    assert!(!valid_slug("../codex"));
    assert!(!valid_slug(""));
}

#[test]
fn test_gateway_config_accepts_legacy_provider_shape() -> crate::db::Result<()> {
    let gateway: crate::harness::config::TestGateway = serde_json::from_value(json!({
        "baseURL": "http://127.0.0.1:1234/v1",
        "apiKey": "fixture-secret",
        "defaultModel": "fixture",
        "provider": "openai-compatible",
        "binary": "/tmp/fake-gateway-harness.mjs",
        "stream": true,
        "streamTermination": "marker",
        "maxTokens": 1024
    }))?;
    assert_eq!(gateway.base_url, "http://127.0.0.1:1234/v1");
    assert_eq!(gateway.api_key.as_deref(), Some("fixture-secret"));
    assert_eq!(gateway.default_model.as_deref(), Some("fixture"));
    assert_eq!(gateway.stream, Some(true));
    assert_eq!(gateway.max_tokens, Some(1024));
    Ok(())
}

#[test]
fn legacy_login_migration_keeps_managed_home() -> crate::db::Result<()> {
    let directory = std::env::temp_dir().join(format!(
        "minarbot-provider-migration-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(directory.join("engine-logins/codex/login"))?;
    let database = directory.join("state.sqlite");
    let db = Connection::open(&database)?;
    db.execute_batch(
            "CREATE TABLE provider_instances(id TEXT PRIMARY KEY,kind TEXT NOT NULL,display_name TEXT NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,binary_path TEXT NOT NULL DEFAULT '',home_path TEXT NOT NULL DEFAULT '',shadow_home_path TEXT NOT NULL DEFAULT '',launch_args TEXT NOT NULL DEFAULT '[]',environment TEXT NOT NULL DEFAULT '[]',accent_color TEXT NOT NULL DEFAULT '',revision INTEGER NOT NULL DEFAULT 1,created TEXT NOT NULL DEFAULT '',updated TEXT NOT NULL DEFAULT '');
             CREATE TABLE agents(id TEXT PRIMARY KEY,provider_instance TEXT NOT NULL DEFAULT '',provider_account TEXT NOT NULL DEFAULT '',runtime TEXT NOT NULL DEFAULT 'api');
             CREATE TABLE engine_logins(id TEXT PRIMARY KEY,runtime TEXT NOT NULL,name TEXT NOT NULL,created TEXT NOT NULL);",
        )?;
    db.execute(
        "INSERT INTO engine_logins VALUES('login','codex','Personal','2026-01-01')",
        [],
    )?;
    migrate_legacy(&db)?;
    let home: String = db.query_row(
        "SELECT home_path FROM provider_instances WHERE id='codex-login'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(
        home,
        directory
            .join("engine-logins/codex/login")
            .to_string_lossy()
    );
    fs::remove_dir_all(directory)?;
    Ok(())
}

#[test]
fn migrates_018_legacy_bindings_and_drops_legacy_storage() -> crate::db::Result<()> {
    let directory = std::env::temp_dir().join(format!(
        "minarbot-provider-migration-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&directory)?;
    let database = directory.join("state.sqlite");
    let db = Connection::open(&database)?;
    db.execute_batch(
            "CREATE TABLE provider_instances(id TEXT PRIMARY KEY,kind TEXT NOT NULL,display_name TEXT NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,binary_path TEXT NOT NULL DEFAULT '',home_path TEXT NOT NULL DEFAULT '',shadow_home_path TEXT NOT NULL DEFAULT '',launch_args TEXT NOT NULL DEFAULT '[]',environment TEXT NOT NULL DEFAULT '[]',accent_color TEXT NOT NULL DEFAULT '',revision INTEGER NOT NULL DEFAULT 1,created TEXT NOT NULL DEFAULT '',updated TEXT NOT NULL DEFAULT '');
             CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT NOT NULL,model TEXT NOT NULL,instructions TEXT NOT NULL,provider_instance TEXT NOT NULL DEFAULT '',model_options TEXT NOT NULL DEFAULT '{}',provider_account TEXT NOT NULL DEFAULT '',runtime TEXT NOT NULL DEFAULT 'api',backup_model TEXT NOT NULL DEFAULT '');
             CREATE TABLE provider_accounts(id TEXT PRIMARY KEY,name TEXT NOT NULL,family TEXT NOT NULL,base_url TEXT NOT NULL,key_ciphertext TEXT NOT NULL,default_model TEXT NOT NULL,revision INTEGER NOT NULL DEFAULT 1);
             CREATE TABLE engine_logins(id TEXT PRIMARY KEY,runtime TEXT NOT NULL,name TEXT NOT NULL,created TEXT NOT NULL);
             CREATE TABLE turns(id TEXT PRIMARY KEY,agent TEXT NOT NULL,text TEXT NOT NULL);
             CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT NOT NULL,name TEXT NOT NULL);",
        )?;
    let codex_secret = provider_store::encrypt_legacy_secret(&database, "openai", "secret-codex")?;
    let claude_secret =
        provider_store::encrypt_legacy_secret(&database, "anthropic", "secret-claude")?;
    db.execute(
            "INSERT INTO provider_accounts VALUES('openai','OpenAI','openai-compatible','https://provider.example',?,'gpt-5',1),('anthropic','Claude','anthropic','https://anthropic.example',?,'claude-sonnet',1),('gemini','Gemini','gemini','https://gemini.example','ciphertext','gemini-2',1)",
            params![codex_secret, claude_secret],
        )?;
    db.execute(
        "INSERT INTO engine_logins VALUES('login','codex','Personal','2026-01-01')",
        [],
    )?;
    db.execute(
        "INSERT INTO agents VALUES
                ('api-codex','API Codex','','','', '{}','openai','api',''),
                ('device-codex','Device Codex','','','', '{}','login:login','codex',''),
                ('api-gemini','API Gemini','','','', '{}','gemini','api','')",
        [],
    )?;
    db.execute(
        "INSERT INTO threads VALUES('thread','api-codex','History')",
        [],
    )?;
    db.execute(
        "INSERT INTO turns VALUES('turn','api-codex','Conversation')",
        [],
    )?;

    migrate_legacy(&db)?;

    let instance: String = db.query_row(
        "SELECT provider_instance FROM agents WHERE id='api-codex'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(instance, "codex-api-openai");
    let login_instance: String = db.query_row(
        "SELECT provider_instance FROM agents WHERE id='device-codex'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(login_instance, "codex-login");
    let gemini_instance: String = db.query_row(
        "SELECT provider_instance FROM agents WHERE id='api-gemini'",
        [],
        |row| row.get(0),
    )?;
    assert!(gemini_instance.is_empty());
    let environment: String = db.query_row(
        "SELECT environment FROM provider_instances WHERE id='codex-api-openai'",
        [],
        |row| row.get(0),
    )?;
    assert!(!environment.contains("secret-codex"));
    assert!(!environment.contains("legacyAccountId"));
    assert!(db
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE type='table' AND name IN('provider_accounts','engine_logins')",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_none());
    let columns = all(&db, "PRAGMA table_info(agents)", []).map_err(|e| e.message)?;
    for name in ["runtime", "provider_account", "backup_model"] {
        assert!(!columns.iter().any(|column| column["name"] == name));
    }
    assert_eq!(
        db.query_row("SELECT text FROM turns WHERE id='turn'", [], |row| row
            .get::<_, String>(
            0
        ))?,
        "Conversation"
    );
    fs::remove_dir_all(directory)?;
    Ok(())
}
