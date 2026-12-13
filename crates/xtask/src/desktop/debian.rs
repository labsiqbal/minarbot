use super::{gstreamer, Result};
use serde_json::{json, Value};
use std::{fs, path::Path};

pub(super) fn bundle_settings(base: &Value, profile: &Path, nightly: bool) -> Result<Value> {
    let mut settings = base.clone();
    // Tauri names the executable and icon after this binary. Use separate paths
    // for Stable and Nightly so apt can install both packages at once.
    let name = if nightly {
        "minarbot-nightly"
    } else {
        "minarbot-tauri"
    };
    fs::copy(profile.join("minarbot-desktop-tauri"), profile.join(name))?;
    settings["mainBinaryName"] = json!(name);
    settings["bundle"]["publisher"] = json!("Minarbot <labsiqbal@gmail.com>");
    settings["bundle"]["shortDescription"] = json!("Minarbot Desktop");
    settings["bundle"]["longDescription"] =
        json!("Open your Minarbot workspace and run its bundled server from your desktop.");

    // The Tauri CLI also adds WebKitGTK and GTK. On Noble, libgtk-3-0t64
    // provides the libgtk-3-0 name that Tauri uses.
    let depends = ["ca-certificates", "curl", "openssl", "python3"]
        .into_iter()
        .chain(gstreamer::packages()?)
        .collect::<Vec<_>>();
    settings["bundle"]["linux"]["deb"] = json!({
        "depends": depends,
        "recommends": ["pkexec | policykit-1"],
        "section": "utils",
    });
    Ok(settings)
}
