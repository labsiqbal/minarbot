//! JavaScript libraries vendored for the Leptos client. Each
//! `crates/web/vendor/<name>-<version>` directory holds a library's
//! published files, unchanged, with its license and `provenance.json`. The
//! build checks the files against the recorded digest and ships the
//! directory as `_leptos/<name>-<version>/`, beside a gzip copy of each
//! module for the server.

use super::{copy, gzip, sha256, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

/// Every file below `path`, as paths relative to `base`.
fn files(base: &Path, path: &Path, out: &mut Vec<String>) -> Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        for entry in fs::read_dir(path)? {
            files(base, &entry?.path(), out)?;
        }
    } else {
        let relative = path.strip_prefix(base)?.to_str().ok_or("Non-UTF-8 path")?;
        out.push(relative.to_owned());
    }
    Ok(())
}

/// The digest `provenance.json` records: SHA-256 over `sha256sum` lines
/// of the listed files in byte order.
fn digest(library: &Path, listed: &[String]) -> Result<String> {
    let mut paths = Vec::new();
    for entry in listed {
        files(
            library,
            &library.join(entry.trim_end_matches('/')),
            &mut paths,
        )?;
    }
    paths.sort();
    let mut digest = Sha256::new();
    for path in paths {
        digest.update(format!("{}  {path}\n", sha256(&library.join(&path))?));
    }
    Ok(format!("{:x}", digest.finalize()))
}

/// Check one library against its provenance.
fn verify(library: &Path) -> Result<()> {
    let provenance: Value = serde_json::from_slice(&fs::read(library.join("provenance.json"))?)?;
    let listed = provenance["files"]
        .as_array()
        .ok_or("provenance.json lists no files")?
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .map(str::to_owned)
                .ok_or("Invalid file entry")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let actual = digest(library, &listed)?;
    if provenance["filesSha256"].as_str() != Some(actual.as_str()) {
        return Err(format!(
            "{} no longer matches its provenance.json (files digest {actual}).",
            library.display()
        )
        .into());
    }
    Ok(())
}

/// Copy every verified library into `stage` and gzip its modules. Returns
/// each library's raw and gzip module bytes for the build receipt.
pub fn stage(web: &Path, stage: &Path) -> Result<BTreeMap<String, Value>> {
    let mut sizes = BTreeMap::new();
    for entry in fs::read_dir(web.join("vendor"))? {
        let library = entry?.path();
        verify(&library)?;
        let name = library
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("Invalid vendored library name")?
            .to_owned();
        let destination = stage.join(&name);
        copy(&library, &destination)?;
        let mut modules = Vec::new();
        files(&destination, &destination, &mut modules)?;
        let (mut raw, mut compressed) = (0, 0);
        for module in modules.iter().filter(|path| path.ends_with(".js")) {
            let path = destination.join(module);
            raw += fs::metadata(&path)?.len();
            compressed += gzip(&path, &destination.join(format!("{module}.gz")))?;
        }
        sizes.insert(name, json!({ "raw": raw, "gzip": compressed }));
    }
    Ok(sizes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendored_libraries_match_their_provenance() -> Result<()> {
        let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/vendor");
        let mut checked = 0;
        for entry in fs::read_dir(vendor)? {
            verify(&entry?.path())?;
            checked += 1;
        }
        if checked == 0 {
            return Err("No vendored libraries".into());
        }
        Ok(())
    }
}
