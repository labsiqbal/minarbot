//! Writes one route group's JavaScript modules as hashed assets.
//!
//! The server serves only flat `/_leptos/assets/<name>.<16 hex>.<ext>`
//! files, so every module the start script reaches is copied there under a
//! flat name. wasm-bindgen's glue and the wasm-split chunk loader import each
//! other, so a hash of each file's own rewritten text would depend on itself.
//! Instead one hash covers the group's whole module set, and every file name
//! carries it: changing any module renames them all.
//!
//! Modules are not minified. Comments shrink away and each run of
//! whitespace becomes one newline or space, which drops indentation.

mod scan;
#[cfg(test)]
mod tests;

use super::{Result, NAMESPACE};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    ops::Range,
    path::Path,
};

/// The URLs of one route group's modules.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Bundle {
    /// The start script the group's document loads.
    pub entry: String,
    /// Every module the start script reaches, the entry included.
    pub files: Vec<String>,
}

struct Module {
    source: String,
    /// Each relative import's specifier range and the module it names.
    imports: Vec<(Range<usize>, String)>,
    trivia: Vec<Range<usize>>,
}

/// Collects the modules `entry` reaches inside `directory` and writes them
/// to `assets`. Relative specifiers are rewritten to the flat names;
/// absolute ones, such as a vendored library's `/_leptos/...` path, stay.
pub fn bundle(directory: &Path, entry: &str, assets: &Path) -> Result<Bundle> {
    let mut modules = BTreeMap::new();
    let mut pending = VecDeque::from([entry.to_owned()]);
    while let Some(path) = pending.pop_front() {
        if modules.contains_key(&path) {
            continue;
        }
        let source = fs::read_to_string(directory.join(&path))
            .map_err(|error| format!("Read module {path}: {error}"))?;
        let scan = scan::scan(&source).map_err(|error| format!("{path}: {error}"))?;
        let mut imports = Vec::new();
        for import in scan.imports {
            if import.specifier.starts_with('/') || import.specifier.contains("://") {
                continue;
            }
            let target = resolve(&path, &import.specifier)?;
            if !directory.join(&target).is_file() {
                return Err(format!("{path} imports missing module {}.", import.specifier).into());
            }
            pending.push_back(target.clone());
            imports.push((import.range, target));
        }
        modules.insert(
            path,
            Module {
                source,
                imports,
                trivia: scan.trivia,
            },
        );
    }
    let mut digest = Sha256::new();
    for (path, module) in &modules {
        for part in [path.as_bytes(), module.source.as_bytes()] {
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part);
        }
    }
    let hash = format!("{:x}", digest.finalize());
    let mut names = BTreeMap::new();
    for path in modules.keys() {
        let name = format!("{}.{}.js", flat_name(path)?, &hash[..16]);
        if names.values().any(|existing| existing == &name) {
            return Err(format!("Two modules flatten to {name}.").into());
        }
        names.insert(path.as_str(), name);
    }
    let mut files = Vec::new();
    for (path, module) in &modules {
        let mut edits = module
            .imports
            .iter()
            .map(|(range, target)| (range.clone(), format!("./{}", names[target.as_str()])))
            .chain(module.trivia.iter().map(|range| {
                let line = module.source[range.clone()].contains('\n');
                (range.clone(), if line { "\n" } else { " " }.to_owned())
            }))
            .collect::<Vec<_>>();
        edits.sort_by_key(|(range, _)| range.start);
        let mut source = String::with_capacity(module.source.len());
        let mut copied = 0;
        for (range, text) in edits {
            source.push_str(&module.source[copied..range.start]);
            source.push_str(&text);
            copied = range.end;
        }
        source.push_str(&module.source[copied..]);
        let name = &names[path.as_str()];
        fs::write(assets.join(name), source)?;
        files.push(format!("{NAMESPACE}assets/{name}"));
    }
    Ok(Bundle {
        entry: format!("{NAMESPACE}assets/{}", names[entry]),
        files,
    })
}

/// Resolves `specifier` against the module at `from`, both relative to the
/// group's directory, refusing paths that leave it.
fn resolve(from: &str, specifier: &str) -> Result<String> {
    if !(specifier.starts_with("./") || specifier.starts_with("../")) {
        return Err(format!("{from} imports {specifier:?}, which no browser can resolve.").into());
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for part in specifier.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts
                    .pop()
                    .ok_or_else(|| format!("{from} imports {specifier}, outside the bundle."))?;
            }
            part => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

/// The asset name for a module path: `snippets/web-1a2b/inline0.js` becomes
/// `snippets-web-1a2b-inline0`, with any byte the server's asset route does
/// not accept replaced by `_`.
fn flat_name(path: &str) -> Result<String> {
    let stem = path
        .strip_suffix(".js")
        .or_else(|| path.strip_suffix(".mjs"))
        .ok_or_else(|| format!("Module {path} is not a .js file."))?;
    Ok(stem
        .chars()
        .map(|char| match char {
            '/' => '-',
            char if char.is_ascii_alphanumeric() || matches!(char, '-' | '_') => char,
            _ => '_',
        })
        .collect())
}
