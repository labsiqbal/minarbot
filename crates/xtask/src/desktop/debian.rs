use super::{gstreamer, Result};
use serde_json::{json, Value};

pub(super) fn bundle_settings(base: &Value, nightly: bool) -> Result<Value> {
    let mut settings = base.clone();
    // Tauri derives the package and desktop entry from the product name, and
    // the executable, icon and StartupWMClass from the main binary name.
    let (product, binary) = if nightly {
        ("Minarbot Nightly", "minarbot-nightly")
    } else {
        ("Minarbot", "minarbot")
    };
    settings["productName"] = json!(product);
    settings["mainBinaryName"] = json!(binary);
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
    fn pins_stable_and_nightly_debian_names() -> Result<()> {
        for (nightly, base_product, product, package) in [
            (false, "Minarbot Tauri", "Minarbot", "minarbot"),
            (
                true,
                "Minarbot Nightly",
                "Minarbot Nightly",
                "minarbot-nightly",
            ),
        ] {
            let base = json!({"productName": base_product});
            let settings = bundle_settings(&base, nightly)?;
            assert_eq!(settings["productName"], product);
            assert_eq!(settings["mainBinaryName"], package);
        }
        Ok(())
    }
}
