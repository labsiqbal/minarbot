//! Keeps the README's platform table in step with what the release workflow
//! builds, so a platform or desktop bundle is never shipped unlisted.

use std::path::Path;

/// The comma-separated value the workflow assigns to `name="..."`, from
/// every assignment and `+=` in the file.
fn assigned(workflow: &str, name: &str) -> Vec<String> {
    let mut values = Vec::new();
    for line in workflow.lines().map(str::trim) {
        let value = line
            .strip_prefix(&format!("{name}=\""))
            .or_else(|| line.strip_prefix(&format!("{name}+=\"")))
            .and_then(|rest| rest.strip_suffix('"'));
        if let Some(value) = value {
            values.extend(
                value
                    .split(',')
                    .filter(|platform| !platform.is_empty() && *platform != "none")
                    .map(str::to_owned),
            );
        }
    }
    values
}

/// The README row heading for a release platform, and the file the desktop
/// build for it produces.
fn row_and_bundle(platform: &str) -> Option<(&'static str, &'static str)> {
    Some(match platform {
        "linux-x86_64" => ("**Linux `x86_64`**", "`.AppImage`"),
        "linux-x86_64-deb" => ("**Linux `x86_64`**", "`.deb`"),
        "linux-aarch64" => ("**Linux `aarch64`**", "`.AppImage`"),
        "macos-aarch64" | "darwin-aarch64" => ("**macOS `arm64`**", "`.dmg`"),
        "macos-x86_64" | "darwin-x86_64" => ("**macOS `x86_64`**", "`.dmg`"),
        "windows-x86_64" => ("**Windows 11 `x64`**", "`.exe`"),
        _ => return None,
    })
}

fn row<'a>(readme: &'a str, heading: &str) -> Option<&'a str> {
    readme
        .lines()
        .find(|line| line.starts_with(&format!("| {heading} |")))
}

#[test]
fn readme_lists_every_platform_and_desktop_bundle_the_release_builds() -> crate::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let workflow = std::fs::read_to_string(root.join(".github/workflows/release.yml"))?;
    let readme = std::fs::read_to_string(root.join("README.md"))?;
    let runtimes = assigned(&workflow, "runtime_platforms");
    let desktops = assigned(&workflow, "desktops");
    assert!(
        runtimes.contains(&"macos-x86_64".to_owned()),
        "{runtimes:?}"
    );
    assert!(
        desktops.contains(&"windows-x86_64".to_owned()),
        "{desktops:?}"
    );

    let mut missing = Vec::new();
    for platform in &runtimes {
        match row_and_bundle(platform).and_then(|(heading, _)| row(&readme, heading)) {
            Some(line) if line.contains("`install.sh`") => {}
            _ => missing.push(format!("{platform}: server via install.sh")),
        }
    }
    for platform in &desktops {
        let listed = row_and_bundle(platform).is_some_and(|(heading, bundle)| {
            row(&readme, heading).is_some_and(|line| line.contains(bundle))
        });
        if !listed {
            missing.push(format!("{platform}: desktop bundle"));
        }
    }
    assert_eq!(missing, Vec::<String>::new(), "README.md platform table");
    Ok(())
}
