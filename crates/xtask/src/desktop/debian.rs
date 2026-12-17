use super::{gstreamer, Result};
use serde_json::{json, Value};

pub(super) fn bundle_settings(base: &Value) -> Result<Value> {
    let mut settings = base.clone();
    // Tauri derives the package and desktop entry from the product name, and
    // the executable, icon and StartupWMClass from the main binary name.
    settings["productName"] = json!("Minarbot");
    settings["mainBinaryName"] = json!("minarbot");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_debian_names() -> Result<()> {
        let base = json!({"productName": "Minarbot Tauri"});
        let settings = bundle_settings(&base)?;
        assert_eq!(settings["productName"], "Minarbot");
        assert_eq!(settings["mainBinaryName"], "minarbot");
        Ok(())
    }
}
