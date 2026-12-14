//! The client's public files in `dist`.

use super::{copy, Result};
use std::{fs, path::Path};

/// The folder of built bundles beside the public files; `build_profile` replaces it whole.
const BUILT: &str = "_leptos";

/// Makes `dist` hold the public files as they are now. A file the client stopped shipping must not
/// stay behind from an earlier build: a release and a preview refuse a file they do not know.
pub fn sync(public: &Path, dist: &Path) -> Result<()> {
    copy(public, dist)?;
    for entry in fs::read_dir(dist)? {
        let entry = entry?;
        if entry.file_name() != BUILT {
            prune(&public.join(entry.file_name()), &entry.path())?;
        }
    }
    Ok(())
}

fn prune(source: &Path, built: &Path) -> Result<()> {
    let folder = fs::symlink_metadata(built)?.is_dir();
    if fs::symlink_metadata(source).is_err() {
        if folder {
            fs::remove_dir_all(built)?;
        } else {
            fs::remove_file(built)?;
        }
    } else if folder {
        for entry in fs::read_dir(built)? {
            let entry = entry?;
            prune(&source.join(entry.file_name()), &entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_the_client_stopped_shipping_leaves_dist() -> Result<()> {
        let root = tempfile::tempdir()?;
        let public = root.path().join("public");
        let dist = root.path().join("dist");
        fs::create_dir_all(public.join("icons"))?;
        fs::write(public.join("icons/app.svg"), "now")?;
        fs::write(public.join("pair.css"), "now")?;
        for folder in ["videos", "icons", BUILT] {
            fs::create_dir_all(dist.join(folder))?;
        }
        for stale in ["videos/tour.mp4", "icons/old.svg", "old.css"] {
            fs::write(dist.join(stale), "before")?;
        }
        fs::write(dist.join("icons/app.svg"), "before")?;
        fs::write(dist.join(BUILT).join("ui.js"), "built")?;

        sync(&public, &dist)?;

        let mut left = Vec::new();
        let mut folders = vec![dist.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder)? {
                let path = entry?.path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let name = path
                        .strip_prefix(&dist)?
                        .to_string_lossy()
                        .replace('\\', "/");
                    left.push((name, fs::read_to_string(&path)?));
                }
            }
        }
        left.sort();
        let expected = [
            ("_leptos/ui.js", "built"),
            ("icons/app.svg", "now"),
            ("pair.css", "now"),
        ];
        assert_eq!(
            left,
            expected.map(|(name, text)| (name.to_owned(), text.to_owned()))
        );
        assert!(!dist.join("videos").exists());
        Ok(())
    }
}
