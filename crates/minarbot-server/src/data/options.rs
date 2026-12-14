use super::*;
use crate::sync::Mutex;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use serde::Deserialize;
use std::{collections::HashMap, path::PathBuf, sync::Arc};

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CanonicalBridge {
    pub origin: String,
    pub token: String,
    pub clerk: bool,
    pub mail: bool,
    pub webhook: bool,
}
impl CanonicalBridge {
    pub(crate) fn call(&self, operation: &str, value: &Value) -> Result<Value> {
        use std::io::{Read, Write};
        let url =
            crate::connectors::config::loopback(&self.origin).map_err(|_| Failure::storage())?;
        let address =
            std::net::SocketAddr::from(([127, 0, 0, 1], url.port().ok_or_else(Failure::storage)?));
        let mut socket =
            std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(5))
                .map_err(|_| Failure::storage())?;
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|_| Failure::storage())?;
        socket
            .set_write_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|_| Failure::storage())?;
        let body = value.to_string();
        write!(socket, "POST /{operation} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",self.origin.trim_start_matches("http://"),self.token,body.len(),body).map_err(|_|Failure::storage())?;
        let mut raw = String::new();
        socket
            .take(65537)
            .read_to_string(&mut raw)
            .map_err(|_| Failure::storage())?;
        if raw.len() > 65536 || !raw.starts_with("HTTP/1.1 200 ") {
            return Err(Failure::storage());
        }
        let (_, body) = raw.split_once("\r\n\r\n").ok_or_else(Failure::storage)?;
        serde_json::from_str::<Value>(body)
            .map_err(|_| Failure::storage())?
            .get("value")
            .cloned()
            .ok_or_else(Failure::storage)
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub test_canonical_bridge: Option<CanonicalBridge>,
    pub script_token: Option<String>,
    pub installation_id: Option<String>,
    pub mail_from: Option<String>,
    pub mail_origin: Option<String>,
    pub test_keyring: Option<HashMap<String, String>>,
    /// Test mode: keep keyring entries only in the data folder's own keyring
    /// store, as on a host without a system keyring.
    #[serde(default)]
    pub test_data_keyring: bool,
    #[serde(skip)]
    pub channel: minarbot_launcher::channel::Channel,
    #[serde(skip)]
    pub data_dir: Option<PathBuf>,
    #[serde(skip)]
    stored: Arc<Mutex<HashMap<String, String>>>,
}
pub(crate) fn unavailable(mail: bool) -> Failure {
    let mut error = if mail {
        Failure::new(
            503,
            "mail_key_unavailable",
            "Mail key is not available yet.",
        )
    } else {
        Failure::new(
            503,
            "keystore_unavailable",
            "Sync key is not configured yet.",
        )
    };
    error.retryable = true;
    error
}
impl Options {
    pub(crate) fn service(&self, name: &str, mail: bool) -> Result<String> {
        if name.starts_with("vault-aead/") {
            return Ok(self.channel.vault_keyring_service().into());
        }
        let installation = self
            .installation_id
            .as_ref()
            .ok_or_else(|| unavailable(mail))?;
        Ok(format!(
            "{}/{installation}{}",
            self.channel.server_keyring_prefix(),
            if name.starts_with("routine-webhook/") {
                "/routine-webhooks"
            } else {
                ""
            }
        ))
    }
    pub fn environment() -> Self {
        Self {
            script_token: std::env::var("MINARBOT_SCRIPT_TOKEN").ok(),
            installation_id: std::env::var("MINARBOT_INSTALLATION_ID").ok(),
            mail_from: std::env::var("MINARBOT_MAIL_FROM").ok(),
            mail_origin: std::env::var("MINARBOT_ORIGIN").ok(),
            ..Self::default()
        }
    }
    pub fn validate(&self) -> crate::db::Result<()> {
        if let Some(bridge) = &self.test_canonical_bridge {
            if std::env::var("MINARBOT_TEST_SERVER").as_deref() != Ok("rust") {
                return Err("Canonical fixture requires Rust test mode".into());
            }
            crate::connectors::config::loopback(&bridge.origin)?;
            if bridge.token.len() != 64 || !bridge.token.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err("Invalid canonical fixture token".into());
            }
        }
        if self.script_token.as_ref().is_some_and(|s| {
            !(32..=256).contains(&s.len())
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }) {
            return Err("MINARBOT_SCRIPT_TOKEN must be 32..256 URL-safe characters".into());
        }
        if self.installation_id.as_ref().is_some_and(|s| !uuid(s)) {
            return Err("Server installation ID must be UUID v4".into());
        }
        Ok(())
    }
    pub(crate) fn read(&self, name: &str, mail: bool) -> Result<Option<String>> {
        if let Some(bridge) = &self.test_canonical_bridge {
            if bridge.mail && name.starts_with("mail-") {
                return bridge
                    .call("mail-key", &json!({"name":name}))
                    .map(|v| v.as_str().map(str::to_owned))
                    .map_err(|_| unavailable(true));
            }
        }
        if let Some(stub) = &self.test_keyring {
            let saved = self.stored.lock();
            return Ok(saved.get(name).or_else(|| stub.get(name)).cloned());
        }
        if std::env::var("MINARBOT_TEST_SERVER").as_deref() == Ok("rust") {
            if self.test_data_keyring {
                return self.read_with_system(name, mail, |_, _| Ok(None));
            }
            return Err(unavailable(mail));
        }
        self.read_with_system(name, mail, crate::system_keyring::read)
    }
    pub(crate) fn read_with_system<F>(
        &self,
        name: &str,
        mail: bool,
        system_read: F,
    ) -> Result<Option<String>>
    where
        F: FnOnce(&str, &str) -> keyring::Result<Option<String>>,
    {
        let service = self.service(name, mail)?;
        crate::local_keyring::read_with(self.data_dir.as_deref(), &service, name, system_read)
            .map_err(|_| unavailable(mail))
    }
    pub(crate) fn write(&self, name: &str, value: &str, mail: bool) -> Result<()> {
        if self.test_keyring.is_some() {
            self.stored.lock().insert(name.into(), value.into());
            return Ok(());
        }
        if std::env::var("MINARBOT_TEST_SERVER").as_deref() == Ok("rust") {
            if self.test_data_keyring {
                return self.write_with_system(name, value, mail, |_, _, _| {
                    Err(keyring::Error::NoStorageAccess(Box::new(
                        std::io::Error::other("no system keyring in tests"),
                    )))
                });
            }
            return Err(unavailable(mail));
        }
        self.write_with_system(name, value, mail, crate::system_keyring::write)
    }
    pub(crate) fn write_with_system<F>(
        &self,
        name: &str,
        value: &str,
        mail: bool,
        system_write: F,
    ) -> Result<()>
    where
        F: FnOnce(&str, &str, &str) -> keyring::Result<()>,
    {
        let service = self.service(name, mail)?;
        crate::local_keyring::write_with(
            self.data_dir.as_deref(),
            &service,
            name,
            value,
            system_write,
        )
        .map_err(|_| unavailable(mail))
    }
    pub(crate) fn key(&self, name: &str, mail: bool) -> Result<Vec<u8>> {
        let encoded = self.read(name, mail)?.ok_or_else(|| unavailable(mail))?;
        B64.decode(&encoded)
            .ok()
            .filter(|b| b.len() == 32 && B64.encode(b) == encoded)
            .ok_or_else(|| unavailable(mail))
    }
    pub(super) fn sync_key(&self) -> Result<Vec<u8>> {
        let name = "sync-hmac/v1";
        ensure_sync_key(
            || self.read(name, false),
            |encoded| self.write(name, encoded, false),
        )?;
        self.key(name, false)
    }
    pub(super) fn mail(&self) -> Result<(String, Vec<u8>, Vec<u8>)> {
        let id = self
            .read("mail-aead/active", true)?
            .filter(|s| uuid(s))
            .ok_or_else(|| unavailable(true))?;
        Ok((
            id.clone(),
            self.key(&format!("mail-aead/{id}"), true)?,
            self.key("mail-lookup/v1", true)?,
        ))
    }
}

fn ensure_sync_key(
    read: impl Fn() -> Result<Option<String>>,
    write: impl FnOnce(&str) -> Result<()>,
) -> Result<()> {
    if read()?.is_none() {
        let mut key = [0; 32];
        getrandom::getrandom(&mut key).map_err(|_| unavailable(false))?;
        let encoded = B64.encode(key);
        write(&encoded)?;
        if read()?.as_deref() != Some(&encoded) {
            return Err(unavailable(false));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_keyring_retains_one_verified_key_and_rejects_unavailable_storage() -> Result<()> {
        let installation = uuid::Uuid::new_v4().to_string();
        let options = Options {
            installation_id: Some(installation.clone()),
            test_keyring: Some(HashMap::new()),
            ..Options::default()
        };
        let name = "sync-hmac/v1";
        assert_eq!(
            options.service(name, false)?,
            format!("minarbot/server/{installation}")
        );
        let key = options.sync_key()?;
        assert_eq!(key.len(), 32);
        assert_eq!(options.sync_key()?, key);
        let stored = options.stored.lock();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored.get(name), Some(&B64.encode(&key)));
        drop(stored);
        options.write(name, "corrupt", false)?;
        assert_eq!(
            options.sync_key().err().map(|error| error.code),
            Some("keystore_unavailable")
        );
        let writes = std::cell::Cell::new(0);
        let locked = ensure_sync_key(
            || Err(unavailable(false)),
            |_| {
                writes.set(writes.get() + 1);
                Ok(())
            },
        );
        assert_eq!(
            locked.err().map(|error| error.code),
            Some("keystore_unavailable")
        );
        assert_eq!(writes.get(), 0);
        let lost_write = ensure_sync_key(|| Ok(None), |_| Ok(()));
        assert_eq!(
            lost_write.err().map(|error| error.code),
            Some("keystore_unavailable")
        );
        Ok(())
    }

    #[test]
    fn headless_local_keyring_fallback_persists_vault_and_sync_keys_across_reloads() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("minarbot-opts-kr-{}", uuid::Uuid::new_v4()));
        let installation = uuid::Uuid::new_v4().to_string();
        let vault_key_name = format!("vault-aead/{}", uuid::Uuid::new_v4());
        let encoded_vault_key = B64.encode([42u8; 32]);
        let locked_err = || {
            keyring::Error::PlatformFailure(Box::new(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "headless system keyring unavailable",
            )))
        };

        // First Options instance: system keyring fails, writes fall back to local keyring.
        let first = Options {
            installation_id: Some(installation.clone()),
            data_dir: Some(dir.clone()),
            ..Options::default()
        };
        assert_eq!(
            first.read_with_system(&vault_key_name, false, |_, _| Err(locked_err()))?,
            None
        );
        first.write_with_system(&vault_key_name, &encoded_vault_key, false, |_, _, _| {
            Err(locked_err())
        })?;
        first.write_with_system("sync-hmac/v1", &B64.encode([7u8; 32]), false, |_, _, _| {
            Err(locked_err())
        })?;

        // Fresh Options instance simulating a server restart: reads back from local keyring.
        let reloaded = Options {
            installation_id: Some(installation),
            data_dir: Some(dir.clone()),
            ..Options::default()
        };
        assert_eq!(
            reloaded
                .read_with_system(&vault_key_name, false, |_, _| Err(locked_err()))?
                .as_deref(),
            Some(encoded_vault_key.as_str())
        );
        assert_eq!(
            reloaded
                .read_with_system("sync-hmac/v1", false, |_, _| Ok(None))?
                .as_deref(),
            Some(B64.encode([7u8; 32]).as_str())
        );

        // When system keyring later succeeds on write, stale local fallback entry is cleared.
        reloaded.write_with_system(&vault_key_name, &encoded_vault_key, false, |_, _, _| Ok(()))?;
        assert_eq!(
            reloaded.read_with_system(&vault_key_name, false, |_, _| Ok(None))?,
            None
        );

        // Without a data_dir, system keyring failure still surfaces keystore_unavailable.
        let without_dir = Options::default();
        assert_eq!(
            without_dir
                .read_with_system(&vault_key_name, false, |_, _| Err(locked_err()))
                .err()
                .map(|error| error.code),
            Some("keystore_unavailable")
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
