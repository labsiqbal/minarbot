//! Encrypted local keyring fallback for headless systems where the OS secret
//! service (for example `gnome-keyring-daemon`) is unavailable or locked.
//!
//! Secrets are encrypted with AES-256-GCM using a 32-byte random master key
//! stored beside the encrypted store file inside `<data_dir>`. Both files are
//! written atomically with owner-only (`0600`) permissions on Unix.

use crate::sync::Mutex;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const KEY_FILE: &str = ".local-keyring.key";
const STORE_FILE: &str = "local-keyring.json";
const STORE_VERSION: u32 = 1;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct StoreFile {
    version: u32,
    entries: BTreeMap<String, BTreeMap<String, String>>,
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    static GUARD: Mutex<()> = Mutex::new(());
    GUARD.lock()
}

fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes)
        .map_err(|err| io::Error::other(format!("random bytes unavailable: {err}")))?;
    Ok(bytes)
}

fn key_path(data_dir: &Path) -> PathBuf {
    data_dir.join(KEY_FILE)
}

fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join(STORE_FILE)
}

fn aad_bytes(service: &str, name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(service.len() + name.len() + 32);
    out.extend_from_slice(b"minarbot-local-keyring:v1:");
    out.extend_from_slice(service.as_bytes());
    out.push(0);
    out.extend_from_slice(name.as_bytes());
    out
}

fn reject_symlink(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "local keyring refuses symlinks",
        )),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn ensure_dir(data_dir: &Path) -> io::Result<()> {
    if data_dir.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "local keyring requires a non-empty data directory",
        ));
    }
    if !data_dir.exists() {
        fs::create_dir_all(data_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(data_dir, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

fn write_atomic_owner_only(path: &Path, bytes: &[u8]) -> io::Result<()> {
    reject_symlink(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"))?;
    ensure_dir(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid file name"))?;
    let temp = parent.join(format!(".{file_name}.tmp.{}", uuid::Uuid::new_v4()));
    let result = (|| -> io::Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
        }
        drop(file);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn load_master_key(data_dir: &Path, create: bool) -> io::Result<Option<LessSafeKey>> {
    let path = key_path(data_dir);
    reject_symlink(&path)?;
    let encoded = match fs::read_to_string(&path) {
        Ok(text) => text.trim().to_owned(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if !create {
                return Ok(None);
            }
            let raw = random_bytes::<32>()?;
            let encoded = B64.encode(raw);
            write_atomic_owner_only(&path, encoded.as_bytes())?;
            encoded
        }
        Err(err) => return Err(err),
    };
    let raw = B64
        .decode(&encoded)
        .ok()
        .filter(|bytes| bytes.len() == 32)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid local keyring master key",
            )
        })?;
    let unbound = UnboundKey::new(&AES_256_GCM, &raw)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid AEAD key"))?;
    Ok(Some(LessSafeKey::new(unbound)))
}

fn load_store(data_dir: &Path) -> io::Result<Option<StoreFile>> {
    let path = store_path(data_dir);
    reject_symlink(&path)?;
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let parsed: StoreFile = serde_json::from_slice(&bytes)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if parsed.version != STORE_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported local keyring store version",
        ));
    }
    Ok(Some(parsed))
}

fn seal_value(key: &LessSafeKey, service: &str, name: &str, value: &str) -> io::Result<String> {
    let nonce = random_bytes::<12>()?;
    let mut buf = value.as_bytes().to_vec();
    let aad = aad_bytes(service, name);
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(&aad),
        &mut buf,
    )
    .map_err(|_| io::Error::other("local keyring encryption failed"))?;
    let mut combined = Vec::with_capacity(12 + buf.len());
    combined.extend_from_slice(&nonce);
    combined.extend_from_slice(&buf);
    Ok(B64.encode(combined))
}

fn open_value(key: &LessSafeKey, service: &str, name: &str, encoded: &str) -> io::Result<String> {
    let mut bytes = B64
        .decode(encoded)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let nonce: [u8; 12] = bytes
        .get(..12)
        .and_then(|slice| slice.try_into().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated ciphertext"))?;
    let aad = aad_bytes(service, name);
    let plain = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(&aad),
            &mut bytes[12..],
        )
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "local keyring decryption failed",
            )
        })?;
    String::from_utf8(plain.to_vec()).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

pub(crate) fn read(data_dir: &Path, service: &str, name: &str) -> io::Result<Option<String>> {
    let _guard = lock();
    let Some(store) = load_store(data_dir)? else {
        return Ok(None);
    };
    let Some(encoded) = store
        .entries
        .get(service)
        .and_then(|bucket| bucket.get(name))
    else {
        return Ok(None);
    };
    let Some(key) = load_master_key(data_dir, false)? else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "local keyring master key missing",
        ));
    };
    open_value(&key, service, name, encoded).map(Some)
}

pub(crate) fn write(data_dir: &Path, service: &str, name: &str, value: &str) -> io::Result<()> {
    let _guard = lock();
    ensure_dir(data_dir)?;
    let store = load_store(data_dir)?;
    // A new master key would leave every entry sealed with the old one unreadable.
    if store
        .as_ref()
        .is_some_and(|store| !store.entries.is_empty())
        && fs::symlink_metadata(key_path(data_dir)).is_err()
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The keyring key .local-keyring.key is missing from the data folder.",
        ));
    }
    let key = load_master_key(data_dir, true)?
        .ok_or_else(|| io::Error::other("local keyring master key could not be initialized"))?;
    let mut store = store.unwrap_or(StoreFile {
        version: STORE_VERSION,
        entries: BTreeMap::new(),
    });
    let sealed = seal_value(&key, service, name, value)?;
    store
        .entries
        .entry(service.to_owned())
        .or_default()
        .insert(name.to_owned(), sealed);
    let bytes = serde_json::to_vec_pretty(&store)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    write_atomic_owner_only(&store_path(data_dir), &bytes)
}

pub(crate) fn remove(data_dir: &Path, service: &str, name: &str) -> io::Result<()> {
    let _guard = lock();
    let Some(mut store) = load_store(data_dir)? else {
        return Ok(());
    };
    let removed = store
        .entries
        .get_mut(service)
        .is_some_and(|bucket| bucket.remove(name).is_some());
    if !removed {
        return Ok(());
    }
    if store.entries.get(service).is_some_and(BTreeMap::is_empty) {
        store.entries.remove(service);
    }
    let bytes = serde_json::to_vec_pretty(&store)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    write_atomic_owner_only(&store_path(data_dir), &bytes)
}

/// Says once per process that the system keyring could not be reached and
/// where secrets are kept instead, so a headless install shows why its
/// secrets live in the data directory.
fn system_unavailable(error: &keyring::Error, data_dir: &Path) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        eprintln!(
            "System keyring unavailable ({error}); secrets are kept encrypted in {}.",
            store_path(data_dir).display()
        );
    }
}

pub(crate) fn read_with<F>(
    data_dir: Option<&Path>,
    service: &str,
    name: &str,
    system_read: F,
) -> io::Result<Option<String>>
where
    F: FnOnce(&str, &str) -> keyring::Result<Option<String>>,
{
    match system_read(service, name) {
        Ok(Some(value)) => Ok(Some(value)),
        Ok(None) => match data_dir {
            Some(dir) => read(dir, service, name),
            None => Ok(None),
        },
        Err(err) => match data_dir {
            Some(dir) => {
                system_unavailable(&err, dir);
                read(dir, service, name)
            }
            None => Err(io::Error::other(err.to_string())),
        },
    }
}

pub(crate) fn write_with<F>(
    data_dir: Option<&Path>,
    service: &str,
    name: &str,
    value: &str,
    system_write: F,
) -> io::Result<()>
where
    F: FnOnce(&str, &str, &str) -> keyring::Result<()>,
{
    match system_write(service, name, value) {
        Ok(()) => {
            if let Some(dir) = data_dir {
                let _ = remove(dir, service, name);
            }
            Ok(())
        }
        Err(err) => match data_dir {
            Some(dir) => {
                system_unavailable(&err, dir);
                write(dir, service, name, value)
            }
            None => Err(io::Error::other(err.to_string())),
        },
    }
}

pub(crate) fn remove_with<F>(
    data_dir: Option<&Path>,
    service: &str,
    name: &str,
    system_remove: F,
) -> io::Result<()>
where
    F: FnOnce(&str, &str) -> keyring::Result<()>,
{
    let local_res = match data_dir {
        Some(dir) => remove(dir, service, name),
        None => Ok(()),
    };
    match system_remove(service, name) {
        Ok(()) => local_res,
        Err(err) if data_dir.is_some() => local_res.map_err(|_| io::Error::other(err.to_string())),
        Err(err) => Err(io::Error::other(err.to_string())),
    }
}

pub(crate) fn read_or_fallback(
    data_dir: Option<&Path>,
    service: &str,
    name: &str,
) -> io::Result<Option<String>> {
    read_with(data_dir, service, name, crate::system_keyring::read)
}

pub(crate) fn write_or_fallback(
    data_dir: Option<&Path>,
    service: &str,
    name: &str,
    value: &str,
) -> io::Result<()> {
    write_with(data_dir, service, name, value, crate::system_keyring::write)
}

pub(crate) fn remove_or_fallback(
    data_dir: Option<&Path>,
    service: &str,
    name: &str,
) -> io::Result<()> {
    remove_with(data_dir, service, name, crate::system_keyring::remove)
}

pub(crate) fn get(
    state: &crate::AppState,
    service: &str,
    name: &str,
) -> io::Result<Option<String>> {
    read_or_fallback(
        state
            .config
            .database
            .parent()
            .filter(|p| !p.as_os_str().is_empty()),
        service,
        name,
    )
}

pub(crate) fn set(
    state: &crate::AppState,
    service: &str,
    name: &str,
    value: &str,
) -> io::Result<()> {
    write_or_fallback(
        state
            .config
            .database
            .parent()
            .filter(|p| !p.as_os_str().is_empty()),
        service,
        name,
        value,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> io::Result<PathBuf> {
        let dir =
            std::env::temp_dir().join(format!("minarbot-local-keyring-{}", uuid::Uuid::new_v4()));
        Ok(dir)
    }

    #[test]
    fn encrypts_persists_verifies_permissions_and_removes_entries() -> io::Result<()> {
        let dir = temp_dir()?;
        assert_eq!(read(&dir, "minarbot/vault", "vault-aead/test")?, None);

        write(&dir, "minarbot/vault", "vault-aead/test", "top-secret-key")?;
        assert_eq!(
            read(&dir, "minarbot/vault", "vault-aead/test")?.as_deref(),
            Some("top-secret-key")
        );
        assert_eq!(read(&dir, "minarbot/other", "vault-aead/test")?, None);

        let raw_json = fs::read_to_string(store_path(&dir))?;
        assert!(
            !raw_json.contains("top-secret-key"),
            "plaintext secret must never appear on disk"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let key_mode = fs::metadata(key_path(&dir))?.permissions().mode() & 0o777;
            let store_mode = fs::metadata(store_path(&dir))?.permissions().mode() & 0o777;
            let dir_mode = fs::metadata(&dir)?.permissions().mode() & 0o777;
            assert_eq!(key_mode, 0o600);
            assert_eq!(store_mode, 0o600);
            assert_eq!(dir_mode, 0o700);
        }

        // Swapping ciphertext across entry names must fail AEAD verification.
        let mut parsed: StoreFile = serde_json::from_str(&raw_json)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        let stolen = parsed
            .entries
            .get("minarbot/vault")
            .and_then(|bucket| bucket.get("vault-aead/test"))
            .cloned()
            .ok_or_else(|| io::Error::other("missing stored ciphertext"))?;
        parsed
            .entries
            .entry("minarbot/vault".into())
            .or_default()
            .insert("vault-aead/other".into(), stolen);
        let tampered = serde_json::to_vec(&parsed)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        write_atomic_owner_only(&store_path(&dir), &tampered)?;
        assert!(read(&dir, "minarbot/vault", "vault-aead/other").is_err());

        remove(&dir, "minarbot/vault", "vault-aead/test")?;
        assert_eq!(read(&dir, "minarbot/vault", "vault-aead/test")?, None);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
