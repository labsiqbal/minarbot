//! The license notices of the third-party crates compiled into what a release
//! ships. The server, the launcher, the desktop app and the web client's wasm
//! statically link hundreds of crates.io packages whose MIT, Apache-2.0, BSD
//! and similar licenses ask that their notice travel with the binary.
//!
//! `cargo metadata` names the packages each artifact links on the platforms
//! the release builds it for. Each package's notice is the license files it
//! publishes, read from its source in the Cargo registry. A package that
//! publishes none gets the canonical SPDX text of the license its Cargo.toml
//! declares, marked as such. A package that declares no license and publishes
//! no license file stops the release, as does any text that cannot be read.
//!
//! A package that builds or links native code (a `links` key) also carries
//! the notice of the library it bundles, as [`native`] records it; a package
//! [`native`] does not know stops the release.

mod native;

use super::*;
use native::{native, Native};
use std::collections::{BTreeMap, BTreeSet};

/// The file a release writes inside `notices/`.
pub const NOTICE: &str = "third-party-crates.txt";

/// A Rust artifact a release ships.
struct Artifact {
    /// The package whose binary or wasm ships, by its Cargo.toml.
    manifest: &'static str,
    package: &'static str,
    /// The features the release build turns on.
    features: &'static str,
    /// The platforms the release builds it for.
    targets: &'static [&'static str],
}

/// The platforms of the runtime archives, as `github::TARGETS` names them.
const RUNTIME: &[&str] = &[
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
];

/// The runtime platforms plus the Windows installer's.
const DESKTOP: &[&str] = &[
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
];

/// Every Rust artifact a release ships. The runtime archive carries the server,
/// the launcher and the web client, and every desktop installer bundles that
/// archive beside the desktop app, so one notice covers them all.
const ARTIFACTS: [Artifact; 4] = [
    Artifact {
        manifest: "crates/minarbot-server/Cargo.toml",
        package: "minarbot-server",
        features: "minarbot-server/codegraph-all-languages",
        targets: RUNTIME,
    },
    Artifact {
        manifest: "crates/minarbot-launcher/Cargo.toml",
        package: "minarbot-launcher",
        features: "minarbot-server/codegraph-all-languages",
        targets: RUNTIME,
    },
    Artifact {
        manifest: "crates/web/Cargo.toml",
        package: "minarbot-web",
        features: "workspace,hub",
        targets: &["wasm32-unknown-unknown"],
    },
    Artifact {
        manifest: "desktop/tauri/Cargo.toml",
        package: "minarbot-desktop-tauri",
        features: "tauri/custom-protocol",
        targets: DESKTOP,
    },
];

/// Package files that hold a license notice, by the lowercase start of their
/// name. A directory with such a name (REUSE's `LICENSES/`) holds notices too.
const NOTICE_NAMES: [&str; 6] = [
    "copying",
    "copyright",
    "licence",
    "license",
    "notice",
    "unlicense",
];

const CRATES_IO: [&str; 2] = [
    "registry+https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io/",
];

/// A third-party package an artifact links.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Package {
    name: String,
    version: String,
    source: String,
    license: Option<String>,
    license_file: Option<String>,
    /// The native library the package declares with `links`.
    links: Option<String>,
    /// The copyright holders a canonical license text stands in for.
    authors: Vec<String>,
    /// The package's source directory, which holds its Cargo.toml.
    directory: PathBuf,
}

/// The packages one artifact links, as [`linked`] finds them.
struct Linked {
    package: String,
    targets: Vec<String>,
    packages: Vec<Package>,
}

/// Writes the notice of every artifact this repository has into `directory`.
/// A repository without any of them, such as a release test's, gets none.
pub fn stage(root: &Path, directory: &Path) -> Result<()> {
    if let Some(text) = notice(root)? {
        let path = directory.join(NOTICE);
        fs::create_dir_all(directory)?;
        fs::write(path, text)?;
    }
    Ok(())
}

/// The notice for every artifact this repository has, or `None` without any.
fn notice(root: &Path) -> Result<Option<String>> {
    let linked_by = linked_by(root)?;
    if linked_by.is_empty() {
        return Ok(None);
    }
    render(&linked_by).map(Some)
}

/// The packages each artifact this repository has links.
fn linked_by(root: &Path) -> Result<Vec<Linked>> {
    let mut linked_by = Vec::new();
    for artifact in &ARTIFACTS {
        let manifest = root.join(artifact.manifest);
        if !manifest.is_file() {
            continue;
        }
        let mut command = Command::new("cargo");
        command
            .current_dir(root)
            .args(["metadata", "--format-version", "1", "--locked"])
            .arg("--manifest-path")
            .arg(&manifest)
            .args(["--features", artifact.features]);
        for target in artifact.targets {
            command.args(["--filter-platform", target]);
        }
        let metadata: Value = serde_json::from_str(&output(&mut command)?)?;
        linked_by.push(Linked {
            package: artifact.package.to_owned(),
            targets: artifact.targets.iter().map(|&t| t.to_owned()).collect(),
            packages: linked(&metadata, artifact.package)?,
        });
    }
    Ok(linked_by)
}

/// The third-party packages `package` links: its normal dependencies,
/// followed transitively. Build scripts and dev-dependencies stay out of the
/// shipped binary. Workspace and path packages are Minarbot's own, and the
/// provenance records carry the notices of the code adapted into them.
fn linked(metadata: &Value, package: &str) -> Result<Vec<Package>> {
    let invalid = || format!("cargo metadata for {package} is not in the expected format");
    let packages: BTreeMap<&str, &Value> = metadata["packages"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter_map(|record| Some((record["id"].as_str()?, record)))
        .collect();
    let nodes: BTreeMap<&str, &Value> = metadata["resolve"]["nodes"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter_map(|node| Some((node["id"].as_str()?, node)))
        .collect();
    let root = packages
        .iter()
        .find(|(_, record)| record["name"] == package && record["source"].is_null())
        .map(|(&id, _)| id)
        .ok_or_else(|| format!("cargo metadata does not list the {package} package"))?;
    let mut seen = BTreeSet::from([root]);
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        let node = nodes.get(id).ok_or_else(invalid)?;
        for dependency in node["deps"].as_array().ok_or_else(invalid)? {
            let normal = dependency["dep_kinds"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .any(|kind| kind["kind"].is_null());
            let id = dependency["pkg"].as_str().ok_or_else(invalid)?;
            if normal && seen.insert(id) {
                pending.push(id);
            }
        }
    }
    let mut linked = Vec::new();
    for id in seen {
        let record = packages.get(id).ok_or_else(invalid)?;
        let Some(source) = record["source"].as_str() else {
            continue;
        };
        let text = |key: &str| record[key].as_str().map(str::to_owned);
        linked.push(Package {
            name: text("name").ok_or_else(invalid)?,
            version: text("version").ok_or_else(invalid)?,
            source: source.to_owned(),
            license: text("license"),
            license_file: text("license_file"),
            links: text("links"),
            authors: record["authors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|author| author.as_str().map(str::to_owned))
                .collect(),
            directory: Path::new(&text("manifest_path").ok_or_else(invalid)?)
                .parent()
                .ok_or_else(invalid)?
                .to_path_buf(),
        });
    }
    Ok(linked)
}

/// One license text and where it came from.
struct Text {
    origin: String,
    text: String,
}

/// The license texts `package` ships with, then those of the native library
/// it bundles, or why there are none.
fn texts(package: &Package) -> std::result::Result<Vec<Text>, String> {
    let mut texts = own_texts(package)?;
    let Some(links) = &package.links else {
        return Ok(texts);
    };
    match native(&package.name) {
        None => Err(format!(
            "it builds or links native code (links = {links:?}); record where that code's \
             notice is in crates/xtask/src/provenance/dependencies/native.rs"
        )),
        Some(Native::Notices(paths)) => {
            for path in *paths {
                let file = package.directory.join(path);
                let text = fs::read(&file)
                    .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
                texts.push(Text {
                    origin: (*path).to_owned(),
                    text: normalized(&String::from_utf8_lossy(&text)),
                });
            }
            Ok(texts)
        }
        Some(Native::Covered | Native::System) => Ok(texts),
    }
}

/// The license texts `package` publishes, or the canonical text of the
/// license it declares.
fn own_texts(package: &Package) -> std::result::Result<Vec<Text>, String> {
    let read = |path: &Path| {
        fs::read(path)
            .map(|bytes| normalized(&String::from_utf8_lossy(&bytes)))
            .map_err(|error| format!("cannot read {}: {error}", path.display()))
    };
    let mut files = BTreeSet::new();
    let entries = fs::read_dir(&package.directory)
        .map_err(|error| format!("cannot read {}: {error}", package.directory.display()))?;
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !NOTICE_NAMES.iter().any(|start| name.starts_with(start)) {
            continue;
        }
        if path.is_dir() {
            let inner = fs::read_dir(&path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            for entry in inner {
                let path = entry.map_err(|error| error.to_string())?.path();
                if path.is_file() {
                    files.insert(path);
                }
            }
        } else if path.is_file() {
            files.insert(path);
        }
    }
    if let Some(file) = &package.license_file {
        let path = package.directory.join(file);
        if !path.is_file() {
            return Err(format!("its license-file {file} does not exist"));
        }
        files.insert(path);
    }
    if !files.is_empty() {
        return files
            .iter()
            .map(|path| {
                Ok(Text {
                    origin: path
                        .strip_prefix(&package.directory)
                        .unwrap_or(path)
                        .display()
                        .to_string(),
                    text: read(path)?,
                })
            })
            .collect();
    }
    let license = package
        .license
        .as_deref()
        .ok_or("it declares no license and publishes no license file")?;
    let expression = spdx::Expression::parse_mode(license, spdx::ParseMode::LAX)
        .map_err(|error| format!("its license {license:?} does not parse: {error}"))?;
    // A canonical text leaves the copyright holder blank, so name the authors
    // the package's Cargo.toml gives.
    let by = if package.authors.is_empty() {
        String::new()
    } else {
        format!(", for its authors {}", package.authors.join(", "))
    };
    let mut texts = Vec::new();
    for requirement in expression.requirements() {
        let id = requirement.req.license.id().ok_or_else(|| {
            format!(
                "it publishes no license file and {license:?} names a license without SPDX text"
            )
        })?;
        texts.push(Text {
            origin: format!("canonical SPDX text of {}{by}", id.name),
            text: normalized(id.text()),
        });
        if let Some(addition) = &requirement.req.addition {
            let id = addition.id().ok_or_else(|| {
                format!("it publishes no license file and {license:?} names an exception without SPDX text")
            })?;
            texts.push(Text {
                origin: format!("canonical SPDX text of {}{by}", id.name),
                text: normalized(id.text()),
            });
        }
    }
    Ok(texts)
}

/// `text` with Unix line ends and one final newline, so identical notices
/// compare equal.
fn normalized(text: &str) -> String {
    let mut text = text.replace("\r\n", "\n").trim_end().to_owned();
    text.push('\n');
    text
}

/// The notice: which crates each artifact links, then every distinct license
/// text with the crates and files it came from. Sorted throughout, so the same
/// lockfiles and registry sources always give the same bytes.
/// Where the source of a crate under the MPL-2.0, which asks that recipients
/// of a binary learn where to get its source, can be downloaded.
fn source_address(package: &Package) -> Option<String> {
    let mpl = package.license.as_deref().is_some_and(|license| {
        license
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '/'))
            .any(|id| id == "MPL-2.0")
    });
    (mpl && CRATES_IO.contains(&package.source.as_str())).then(|| {
        format!(
            "https://crates.io/api/v1/crates/{}/{}/download",
            package.name, package.version
        )
    })
}

fn render(linked_by: &[Linked]) -> Result<String> {
    let mut users: BTreeMap<&Package, Vec<&str>> = BTreeMap::new();
    for linked in linked_by {
        for package in &linked.packages {
            let artifacts = users.entry(package).or_default();
            if !artifacts.contains(&linked.package.as_str()) {
                artifacts.push(&linked.package);
            }
        }
    }
    let mut out = String::from(
        "Third-party Rust crates in Minarbot\n\n\
         Minarbot's binaries and web client link the crates below statically.\n\
         Their license notices follow the list: the license files each crate\n\
         publishes or, for a crate that publishes none, the canonical SPDX text\n\
         of the license its Cargo.toml declares.\n\n\
         Minarbot ships the crates under the Mozilla Public License 2.0\n\
         unmodified. Their source is available from crates.io at the address\n\
         listed with each of them.\n\nArtifacts\n\n",
    );
    for linked in linked_by {
        out.push_str(&format!(
            "  {}: {} crates, built for {}\n",
            linked.package,
            linked.packages.len(),
            linked.targets.join(", ")
        ));
    }
    out.push_str("\nCrates\n\n");
    let mut texts_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut order = Vec::new();
    let mut problems = Vec::new();
    for (package, artifacts) in &users {
        let source = if CRATES_IO.contains(&package.source.as_str()) {
            String::new()
        } else {
            format!(" from {}", package.source)
        };
        out.push_str(&format!(
            "  {} {} ({}){source}: {}\n",
            package.name,
            package.version,
            package.license.as_deref().unwrap_or("no declared license"),
            artifacts.join(", ")
        ));
        if let Some(address) = source_address(package) {
            out.push_str(&format!("    source: {address}\n"));
        }
        match texts(package) {
            Ok(texts) => {
                for Text { origin, text } in texts {
                    let origins = texts_of.entry(text.clone()).or_insert_with(|| {
                        order.push(text);
                        Vec::new()
                    });
                    origins.push(format!("{} {}: {origin}", package.name, package.version));
                }
            }
            Err(problem) => {
                problems.push(format!("{} {}: {problem}", package.name, package.version))
            }
        }
    }
    if !problems.is_empty() {
        return Err(format!(
            "Cannot find the license text of {} crates a release ships:\n{}",
            problems.len(),
            problems.join("\n")
        )
        .into());
    }
    out.push_str("\nLicense notices\n");
    for text in order {
        out.push_str(&format!("\n{}\n", "=".repeat(80)));
        for origin in &texts_of[&text] {
            out.push_str(origin);
            out.push('\n');
        }
        out.push_str(&format!("{}\n\n{text}", "-".repeat(80)));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
