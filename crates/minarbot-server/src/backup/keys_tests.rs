use super::*;
use crate::data::options::Options;
use std::{cell::RefCell, collections::HashMap};

type TestResult = crate::db::Result<()>;

struct Folder(PathBuf);
impl Folder {
    fn new(label: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("minarbot-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn options(folder: &Path) -> Options {
    let mut options = Options::default();
    options.data_dir = Some(folder.to_owned());
    options
}

/// The Vault key is written to the system keyring where there is one, read
/// back from it for the backup, and put in the restored folder's own keyring
/// store, where a host whose system keyring lacks it reads it.
fn carries_a_system_keyring_key<R, W, D>(read: R, write: W, remove: D) -> TestResult
where
    R: Fn(&str, &str) -> keyring::Result<Option<String>>,
    W: Fn(&str, &str, &str) -> keyring::Result<()>,
    D: Fn(&str, &str) -> keyring::Result<()>,
{
    let source = Folder::new("keyring-source")?;
    let restored = Folder::new("keyring-restored")?;
    let name = format!("vault-aead/{}", uuid::Uuid::new_v4());
    let value = B64.encode([7u8; 32]);
    let taken = options(&source.0);
    taken
        .write_with_system(&name, &value, false, &write)
        .map_err(|failure| failure.message)?;
    if source.0.join("local-keyring.json").exists() {
        return Err("the key went to the data folder, not the system keyring".into());
    }
    let read_back = taken
        .read_with_system(&name, false, &read)
        .map_err(|failure| failure.message)?;
    if read_back.as_deref() != Some(value.as_str()) {
        return Err(format!("the backup read {read_back:?}").into());
    }
    let bundle = json!({"files": {}, "vault": {"name": name, "value": value}, "hub": null});
    // Remove the key from the system keyring before restoring so the restored
    // host sees an empty system keyring, like a different computer.
    remove(minarbot_launcher::VAULT_KEYRING_SERVICE, &name)?;
    let installed = install(
        bundle.to_string().as_bytes(),
        &restored.0,
        std::ffi::OsStr::new("state.sqlite"),
    )?;
    if !installed.vault {
        return Err("the Vault key was not installed".into());
    }
    let host = options(&restored.0);
    if read(minarbot_launcher::VAULT_KEYRING_SERVICE, &name)?.is_some() {
        return Err("the restore wrote to the system keyring".into());
    }
    let found = host
        .read_with_system(&name, false, &read)
        .map_err(|failure| failure.message)?;
    if found.as_deref() != Some(value.as_str()) {
        return Err(format!("the restored host read {found:?}").into());
    }
    Ok(())
}

#[test]
fn a_key_from_a_system_keyring_is_restored_into_the_data_folder() -> TestResult {
    let system = RefCell::new(HashMap::<(String, String), String>::new());
    carries_a_system_keyring_key(
        |service, name| Ok(system.borrow().get(&(service.into(), name.into())).cloned()),
        |service, name, value| {
            system
                .borrow_mut()
                .insert((service.into(), name.into()), value.into());
            Ok(())
        },
        |service, name| {
            system.borrow_mut().remove(&(service.into(), name.into()));
            Ok(())
        },
    )
}

/// The same with the real system keyring, inside a private session started
/// for the test, never the owner's own keyring:
///
/// ```sh
/// dbus-run-session -- sh -c 'printf test | gnome-keyring-daemon --unlock --components=secrets >/dev/null &&
///   MINARBOT_PRIVATE_KEYRING=1 <test binary> --ignored backup::keys::tests'
/// ```
/// with `HOME` and `XDG_DATA_HOME` pointing at an empty temporary folder.
#[test]
#[ignore = "needs a private keyring session"]
fn a_key_from_a_real_system_keyring_is_restored_into_the_data_folder() -> TestResult {
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    if std::env::var("MINARBOT_PRIVATE_KEYRING").as_deref() != Ok("1")
        || bus.is_empty()
        || bus.contains("/run/user/")
    {
        return Err("Run this only inside a private keyring session.".into());
    }
    let written = RefCell::new(Vec::new());
    let result = carries_a_system_keyring_key(
        crate::system_keyring::read,
        |service, name, value| {
            written
                .borrow_mut()
                .push((service.to_owned(), name.to_owned()));
            crate::system_keyring::write(service, name, value)
        },
        crate::system_keyring::remove,
    );
    for (service, name) in written.into_inner() {
        let _ = crate::system_keyring::remove(&service, &name);
    }
    result
}

fn provider_database(folder: &Path, secret: bool) -> crate::db::Result<PathBuf> {
    let database = folder.join("state.sqlite");
    let db = Connection::open(&database)?;
    db.execute_batch(
        "CREATE TABLE provider_instances(id TEXT PRIMARY KEY,environment TEXT NOT NULL)",
    )?;
    let environment = json!([{"name": "OPENAI_API_KEY", "value": if secret { "sealed" } else { "" }, "secret": true}]);
    db.execute(
        "INSERT INTO provider_instances VALUES('keyed',?)",
        [environment.to_string()],
    )?;
    Ok(database)
}

#[test]
fn no_new_key_is_made_while_secrets_sealed_with_the_old_one_exist() -> TestResult {
    let folder = Folder::new("key-guard")?;
    let database = provider_database(&folder.0, true)?;
    let refused = may_create(&database, ".provider-key").err();
    let message = refused
        .as_ref()
        .map(|failure| failure.message.clone())
        .unwrap_or_default();
    if refused.map(|failure| failure.code) != Some("key_missing")
        || !message.contains("the key file state.sqlite.provider-key is missing")
    {
        return Err(format!("refusal: {message:?}").into());
    }
    std::fs::write(sidecar(&database, ".provider-key"), [1u8; 32])?;
    may_create(&database, ".provider-key").map_err(|failure| failure.message)?;
    Ok(())
}

#[test]
fn a_key_is_made_when_nothing_was_sealed_with_an_earlier_one() -> TestResult {
    let folder = Folder::new("key-first")?;
    let database = provider_database(&folder.0, false)?;
    may_create(&database, ".provider-key").map_err(|failure| failure.message)?;
    may_create(&database, ".mcp-key").map_err(|failure| failure.message)?;
    Ok(())
}

#[test]
fn the_data_folder_keyring_makes_no_new_key_over_its_entries() -> TestResult {
    let folder = Folder::new("local-keyring")?;
    crate::local_keyring::write(&folder.0, "minarbot-vault", "first", "one")?;
    std::fs::remove_file(folder.0.join(".local-keyring.key"))?;
    let refused = crate::local_keyring::write(&folder.0, "minarbot-vault", "second", "two");
    if !refused
        .as_ref()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(format!("write without the key: {refused:?}").into());
    }
    if folder.0.join(".local-keyring.key").exists() {
        return Err("a new keyring key was made".into());
    }
    Ok(())
}
