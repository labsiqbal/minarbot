//! Keeps the third-party license records honest. Every tracked
//! `provenance.json` and `*.provenance.json` must name local files, notices,
//! compatibility checks and other manifests that exist, so a reader can always
//! find the code an upstream source was adapted into and the license that
//! covers it. Upstream paths, and `via` and `minarbotSources` (the Minarbot
//! files a Rust translation came from), describe other trees and are not
//! checked.

use super::*;
use serde_json::Value;

/// Keys whose string values name repository files.
const PATH_KEYS: [&str; 6] = [
    "localPath",
    "localPaths",
    "manifest",
    "manifests",
    "notice",
    "compatibilityCheck",
];

fn problems(root: &Path) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    for manifest in git(root, &["ls-files", "*provenance*.json"])?.lines() {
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
        assert!(paths("sourcePath", "apps/server/a.ts").is_empty());
        Ok(())
    }
}
