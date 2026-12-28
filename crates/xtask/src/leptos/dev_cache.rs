//! Keep only metadata in the dev cache. Cargo always checks the source.
//! If either route changed or another build replaced dist, package normally.
//! Styles, HTML, route settings and vendored assets always come from source.
use super::{bundle::Bundle, *};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Modules {
    pub starts: BTreeMap<String, Bundle>,
    pub bundles: BTreeMap<String, serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    key: String,
    assets: BTreeMap<String, String>,
    modules: Modules,
}

pub(super) struct Cache {
    path: PathBuf,
    key: String,
}

impl Cache {
    pub fn new(web: &Path, cli: &Path, inputs: &[PathBuf]) -> Result<Self> {
        let mut key = Sha256::new();
        for source in [
            include_str!("../leptos.rs"),
            include_str!("bundle.rs"),
            include_str!("bundle/scan.rs"),
            include_str!("dev_cache.rs"),
            include_str!("../../../../Cargo.lock"),
        ] {
            key.update(Sha256::digest(source.as_bytes()));
        }
        key.update(sha256(&web.join("start.js"))?);
        key.update(sha256(cli)?);
        for file in inputs {
            key.update(sha256(file)?);
        }
        Ok(Self {
            path: web.join("target/dev-modules.json"),
            key: format!("{:x}", key.finalize()),
        })
    }

    pub fn restore(&self, previous: &Path, stage: &Path) -> Result<Option<Modules>> {
        let Some(record) = fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
        else {
            return Ok(None);
        };
        if record.key != self.key
            || !ROUTE_GROUPS.iter().all(|(name, _, _)| {
                record.modules.starts.contains_key(*name)
                    && record.modules.bundles.contains_key(*name)
            })
            || record.assets.is_empty()
            || inventory(previous).ok().as_ref() != Some(&record.assets)
        {
            return Ok(None);
        }
        for name in record.assets.keys() {
            copy(&previous.join(name), &stage.join(name))?;
        }
        Ok(Some(record.modules))
    }

    pub fn remember(&self, assets: &Path, modules: &Modules) -> Result<()> {
        let record = json!({"key":self.key, "assets":inventory(assets)?, "modules":modules});
        crate::durable(&self.path, &serde_json::to_vec(&record)?, 0o600)
    }
}

fn inventory(root: &Path) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "Invalid asset filename")?;
        let raw = name.strip_suffix(".gz").unwrap_or(&name);
        if (raw.ends_with(".js") || raw.ends_with(".wasm")) && entry.file_type()?.is_file() {
            files.insert(name, sha256(&entry.path())?);
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_do_not_invalidate_modules_but_wasm_inputs_and_damaged_outputs_do() -> Result<()> {
        let root = tempfile::tempdir()?;
        let web = root.path();
        let assets = web.join("previous");
        let stage = web.join("stage");
        for path in [web.join("target"), assets.clone(), stage.clone()] {
            fs::create_dir(path)?;
        }
        let input = web.join("source.wasm");
        let cli = web.join("cli");
        for file in [&input, &cli, &web.join("start.js")] {
            fs::write(file, "test")?;
        }
        for file in ["app.wasm", "app.wasm.gz", "hub.js", "hub.js.gz", "app.css"] {
            fs::write(assets.join(file), file)?;
        }
        let make = || Cache::new(web, &cli, std::slice::from_ref(&input));
        let cache = make()?;
        let mut modules = Modules::default();
        for (name, _, _) in ROUTE_GROUPS {
            modules.starts.insert(
                name.into(),
                Bundle {
                    entry: name.into(),
                    files: Vec::new(),
                },
            );
            modules.bundles.insert(name.into(), json!({}));
        }
        cache.remember(&assets, &modules)?;
        fs::write(assets.join("app.css"), "new styles")?;
        assert!(make()?.restore(&assets, &stage)?.is_some());
        assert!(!stage.join("app.css").exists());
        assert_eq!(fs::read(stage.join("hub.js.gz"))?, b"hub.js.gz");
        fs::write(&input, "new wasm")?;
        assert!(make()?.restore(&assets, &stage)?.is_none());
        fs::write(assets.join("app.wasm.gz"), "damaged")?;
        assert!(cache.restore(&assets, &stage)?.is_none());
        fs::write(&cache.path, "interrupted")?;
        assert!(cache.restore(&assets, &stage)?.is_none());
        Ok(())
    }
}
