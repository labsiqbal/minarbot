//! Chrome settings a Computer's browser profile starts with.

use super::super::{error, Result};
use crate::web::Failure;
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

fn safe_read(path: &Path) -> Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .map_err(|_| error(503, "Desktop file is unavailable or unsafe."))?;
    let mut b = Vec::new();
    f.take(16 * 1024 * 1024)
        .read_to_end(&mut b)
        .map_err(|_| Failure::storage())?;
    Ok(b)
}

pub(super) fn seed(profile: &Path) -> Result<()> {
    let preferences = profile.join("Default/Preferences");
    let mut v: Value = if fs::symlink_metadata(&preferences).is_ok() {
        serde_json::from_slice(&safe_read(&preferences)?)
            .map_err(|_| error(503, "Desktop file is unavailable or unsafe."))?
    } else {
        json!({})
    };
    for (k, x) in [
        ("signin", json!({"allowed":false})),
        // The supervisor restores tabs with their Minarbot IDs.
        ("session", json!({"restore_on_startup":5})),
        (
            "profile",
            json!({"password_manager_enabled":false,"exit_type":"Normal","exited_cleanly":true}),
        ),
        (
            "download",
            json!({"default_directory":"/home/desktop/Downloads","prompt_for_download":true}),
        ),
        ("custom_handlers", json!({"enabled":false})),
    ] {
        if !v[k].is_object() {
            v[k] = json!({});
        }
        for (key, value) in x.as_object().into_iter().flatten() {
            v[k][key] = value.clone();
        }
    }
    v["credentials_enable_service"] = false.into();
    let tmp = profile.join(format!("Default/Preferences-{}", uuid::Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|_| Failure::storage())?;
    file.write_all(v.to_string().as_bytes())
        .map_err(|_| Failure::storage())?;
    fs::rename(&tmp, &preferences).map_err(|_| Failure::storage())?;
    Ok(())
}
