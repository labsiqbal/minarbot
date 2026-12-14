//! Keeps the third-party license records honest and ships them. Every tracked
//! `provenance.json` and `*.provenance.json` must name local files, notices,
//! compatibility checks and other manifests that exist, so a reader can always
//! find the code an upstream source was adapted into and the license that
//! covers it. `via` and `minarbotSources`, the Minarbot files a Rust
//! translation came from, must exist too, and every revision must name a full
//! commit or a release tag. Upstream paths describe other trees and are not
//! checked.
//!
//! A release carries the same records under `notices/`, so the binaries and
//! web client it ships keep the license notices of the code adapted into them,
//! along with the notices of the third-party crates they link
//! ([`dependencies`]).

mod dependencies;

use super::*;
use serde_json::Value;
use std::collections::BTreeSet;

/// Keys whose string values name repository files.
const PATH_KEYS: [&str; 8] = [
    "localPath",
    "localPaths",
    "manifest",
    "manifests",
    "notice",
    "compatibilityCheck",
    "via",
    "minarbotSources",
];

/// Whether `value` names a revision a reader can find: a full commit or a
/// release tag.
#[cfg(test)]
fn revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || value.strip_prefix('v').is_some_and(|tag| {
            tag.split('.').count() == 3 && tag.split('.').all(|n| n.parse::<u32>().is_ok())
        })
}

/// Tracked provenance manifests, as repository paths.
fn manifests(root: &Path) -> Result<Vec<String>> {
    Ok(git(root, &["ls-files", "*provenance*.json"])?
        .lines()
        .map(str::to_owned)
        .collect())
}

/// The notices `manifest` names, as it writes them.
fn notices(root: &Path, manifest: &str) -> Result<Vec<String>> {
    let record: Value = serde_json::from_slice(&fs::read(root.join(manifest))?)?;
    let mut notices = Vec::new();
    walk(&record, "", &mut |key, value| {
        if matches!(key, "notice" | "license") {
            let text = value.as_str().unwrap_or_default();
            notices.extend(paths(key, text).into_iter().map(str::to_owned));
        }
    });
    Ok(notices)
}

/// The repository path of `path` as `manifest` names it: from the repository
/// root, or else from the manifest's own directory.
fn resolve(root: &Path, manifest: &str, path: &str) -> Option<String> {
    if root.join(path).is_file() {
        return Some(path.to_owned());
    }
    let beside = Path::new(manifest).parent()?.join(path);
    root.join(&beside)
        .is_file()
        .then(|| beside.to_str().map(str::to_owned))
        .flatten()
}

/// The repository files a release carries under `notices/`: every tracked
/// provenance manifest, every notice those manifests name, and every tracked
/// notice or license file under `crates/`, which holds the code the server,
/// the launcher and the web client compile from. The last rule also covers
/// ported crates whose upstream record lives in their README. A named notice
/// that does not exist stops the release.
pub fn shipped(root: &Path) -> Result<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    let mut missing = Vec::new();
    for manifest in manifests(root)? {
        for path in notices(root, &manifest)? {
            match resolve(root, &manifest, &path) {
                Some(path) => {
                    files.insert(path);
                }
                None => missing.push(format!("{manifest}: notice {path} does not exist")),
            }
        }
        files.insert(manifest);
    }
    if !missing.is_empty() {
        return Err(missing.join("\n").into());
    }
    files.extend(
        git(
            root,
            &[
                "ls-files",
                "--",
                ":(glob)crates/**/NOTICE*",
                ":(glob)crates/**/LICENSE*",
                ":(glob)crates/**/*.LICENSE",
            ],
        )?
        .lines()
        .map(str::to_owned),
    );
    Ok(files)
}

/// Copies every [`shipped`] file into `directory` at its repository path, and
/// writes the notice of the third-party crates the release links.
pub fn stage(root: &Path, directory: &Path) -> Result<()> {
    for path in shipped(root)? {
        copy(&root.join(&path), &directory.join(&path))?;
    }
    dependencies::stage(root, directory)
}

#[cfg(test)]
fn problems(root: &Path) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    for manifest in manifests(root)? {
        let manifest = manifest.as_str();
        let record: Value = serde_json::from_slice(&fs::read(root.join(manifest))?)?;
        let dir = root.join(manifest).parent().unwrap_or(root).to_path_buf();
        let exists = |path: &str| root.join(path).exists() || dir.join(path).exists();
        walk(&record, "", &mut |key, value| {
            if key == "localFiles" {
                for (path, digest) in value.as_object().into_iter().flatten() {
                    match fs::read(root.join(path)) {
                        Err(_) => problems.push(format!("{manifest}: {key} {path} does not exist")),
                        Ok(bytes)
                            if digest.as_str()
                                != Some(&format!("{:x}", Sha256::digest(&bytes))) =>
                        {
                            problems
                                .push(format!("{manifest}: {path} no longer matches its SHA-256"))
                        }
                        Ok(_) => {}
                    }
                }
            } else if key.to_ascii_lowercase().ends_with("revision")
                && !value.as_str().is_some_and(revision)
            {
                problems.push(format!("{manifest}: {key} {value} names no commit or tag"));
            } else if let Some(text) = value.as_str() {
                for path in paths(key, text) {
                    if !exists(path) {
                        problems.push(format!("{manifest}: {key} {path} does not exist"));
                    }
                }
            }
        });
    }
    Ok(problems)
}

/// Calls `visit` with every key and value in `value`, descending into objects
/// and arrays; array items are reported under the key that holds the array.
fn walk(value: &Value, key: &str, visit: &mut impl FnMut(&str, &Value)) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                visit(key, value);
                walk(value, key, visit);
            }
        }
        Value::Array(items) => {
            for item in items {
                if !item.is_object() {
                    visit(key, item);
                }
                walk(item, key, visit);
            }
        }
        _ => {}
    }
}

/// The repository paths a string under `key` names. Notices may carry a
/// description after a colon; licenses name their notice as `notice in <path>`;
/// compatibility checks mix test files with commands and test names.
fn paths<'a>(key: &str, text: &'a str) -> Vec<&'a str> {
    match key {
        "notice" => text.split(':').next().into_iter().collect(),
        "license" => text.split("notice in ").nth(1).into_iter().collect(),
        "compatibilityCheck" => text
            .split(|c: char| c.is_whitespace() || c == ';')
            .filter(|token| {
                token.contains('/')
                    && !token.contains("::")
                    && token
                        .rsplit('/')
                        .next()
                        .is_some_and(|name| name.contains('.'))
            })
            .collect(),
        key if PATH_KEYS.contains(&key) => text.split("; ").collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provenance_records_name_files_that_exist() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let problems = problems(&root)?;
        if problems.is_empty() {
            return Ok(());
        }
        eprintln!("{}", problems.join("\n"));
        Err(format!("{} stale provenance records", problems.len()).into())
    }

    #[test]
    fn release_notices_carry_every_notice_a_manifest_names() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let staged = tempfile::tempdir()?;
        stage(&root, staged.path())?;
        let mut named = Vec::new();
        for manifest in manifests(&root)? {
            for path in notices(&root, &manifest)? {
                named.push(resolve(&root, &manifest, &path).ok_or(path));
            }
            named.push(Ok(manifest));
        }
        // Notices of code compiled into the server binary that the provenance
        // audit found missing from the release, the ported crates', and the
        // desktop app's, whose installer bundles this runtime.
        named.extend(
            [
                "desktop/tauri/NOTICE",
                "app/agent-desktop.LICENSE",
                "app/third-party/NOTICE.relay",
                "crates/minarbot-server/provider-instances.LICENSE",
                "crates/web/assets/ui/NOTICE",
                "crates/minarbot-codegraph/LICENSE-codegraph",
                "crates/minarbot-memory/LICENSE-hindsight",
            ]
            .map(|path| Ok(path.to_owned())),
        );
        let mut missing = BTreeSet::new();
        for path in named {
            let path = path.map_err(|path| format!("{path} names no repository file"))?;
            if fs::read(staged.path().join(&path)).ok() != Some(fs::read(root.join(&path))?) {
                missing.insert(path);
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        Err(format!("release notices miss {missing:?}").into())
    }

    #[test]
    fn paths_skip_descriptions_commands_and_test_names() -> Result<()> {
        assert_eq!(
            paths("notice", "vendor/LICENSE: the package's LICENSE.txt"),
            ["vendor/LICENSE"]
        );
        assert_eq!(
            paths("license", "MIT; notice in agent-desktop.LICENSE"),
            ["agent-desktop.LICENSE"]
        );
        assert_eq!(
            paths(
                "compatibilityCheck",
                "cargo test -p minarbot-e2e -- pr_updates::; crates/e2e/fx.rs"
            ),
            ["crates/e2e/fx.rs"]
        );
        assert_eq!(paths("localPath", "a.rs; b/c.rs"), ["a.rs", "b/c.rs"]);
        assert_eq!(paths("via", "app/machines.ts"), ["app/machines.ts"]);
        assert!(revision("0af2d21647416e3092347d4be82af6cfa6fa6b2d") && revision("v1.7.0"));
        assert!(!revision("9a78457c") && !revision("local-node-frozen"));
        assert!(paths("sourcePath", "apps/server/a.ts").is_empty());
        Ok(())
    }
}
