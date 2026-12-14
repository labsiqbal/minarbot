use super::*;
use serde_json::json;

const MIT: &str = "MIT License\r\n\r\nCopyright (c) Upstream\r\n";

/// A package record as `cargo metadata` writes it, with its source in `dir`.
fn record(dir: &Path, name: &str, source: Option<&str>, license: Option<&str>) -> Value {
    json!({
        "id": format!("{name} 1.0.0"),
        "name": name,
        "version": "1.0.0",
        "source": source,
        "license": license,
        "license_file": null,
        "authors": ["Upstream <upstream@example.invalid>"],
        "manifest_path": dir.join(name).join("Cargo.toml"),
    })
}

fn node(name: &str, deps: &[(&str, Value)]) -> Value {
    json!({
        "id": format!("{name} 1.0.0"),
        "deps": deps
            .iter()
            .map(|(dep, kind)| json!({
                "pkg": format!("{dep} 1.0.0"),
                "dep_kinds": [{"kind": kind, "target": null}],
            }))
            .collect::<Vec<_>>(),
    })
}

/// Writes `files` into the source directory of package `name`.
fn package_files(dir: &Path, name: &str, files: &[(&str, &str)]) -> Result<()> {
    fs::create_dir_all(dir.join(name))?;
    for (path, text) in files {
        let path = dir.join(name).join(path);
        fs::create_dir_all(path.parent().ok_or("package path")?)?;
        fs::write(path, text)?;
    }
    fs::write(dir.join(name).join("Cargo.toml"), "")?;
    Ok(())
}

fn names(packages: &[Package]) -> Vec<&str> {
    packages
        .iter()
        .map(|package| package.name.as_str())
        .collect()
}

const REGISTRY: Option<&str> = Some("registry+https://github.com/rust-lang/crates.io-index");

#[test]
fn linked_follows_normal_dependencies_through_path_packages_only() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    let metadata = json!({
        "packages": [
            record(dir, "app", None, None),
            record(dir, "local", None, None),
            record(dir, "linked", REGISTRY, Some("MIT")),
            record(dir, "through-local", REGISTRY, Some("MIT")),
            record(dir, "build-only", REGISTRY, Some("MIT")),
            record(dir, "dev-only", REGISTRY, Some("MIT")),
            record(dir, "under-build", REGISTRY, Some("MIT")),
        ],
        "resolve": {"nodes": [
            node("app", &[
                ("linked", Value::Null),
                ("local", Value::Null),
                ("build-only", json!("build")),
                ("dev-only", json!("dev")),
            ]),
            node("local", &[("through-local", Value::Null)]),
            node("linked", &[]),
            node("through-local", &[]),
            node("build-only", &[("under-build", Value::Null)]),
            node("dev-only", &[]),
            node("under-build", &[]),
        ]},
    });
    let packages = linked(&metadata, "app")?;
    assert_eq!(names(&packages), ["linked", "through-local"]);
    assert_eq!(packages[0].authors, ["Upstream <upstream@example.invalid>"]);
    assert_eq!(packages[0].directory, dir.join("linked"));
    if linked(&metadata, "missing").is_ok() {
        return Err("an artifact cargo metadata does not list was accepted".into());
    }
    Ok(())
}

fn package(dir: &Path, name: &str, license: Option<&str>) -> Package {
    Package {
        name: name.to_owned(),
        version: "1.0.0".to_owned(),
        source: "registry+https://github.com/rust-lang/crates.io-index".to_owned(),
        license: license.map(str::to_owned),
        license_file: None,
        links: None,
        authors: Vec::new(),
        directory: dir.join(name),
    }
}

fn artifact(name: &str, packages: Vec<Package>) -> Linked {
    Linked {
        package: name.to_owned(),
        targets: vec!["x86_64-unknown-linux-gnu".to_owned()],
        packages,
    }
}

#[test]
fn notice_carries_every_published_license_file_once_per_text() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    package_files(dir, "alpha", &[("LICENSE-MIT", MIT), ("src/lib.rs", "")])?;
    package_files(
        dir,
        "beta",
        &[("license.md", "MIT License\n\nCopyright (c) Upstream\n")],
    )?;
    package_files(
        dir,
        "gamma",
        &[
            ("LICENSES/Apache-2.0.txt", "Gamma Apache text\n"),
            ("COPYRIGHT", "Gamma copyright\n"),
            ("docs/LEGAL", "Gamma legal\n"),
        ],
    )?;
    let mut gamma = package(dir, "gamma", Some("Apache-2.0"));
    gamma.license_file = Some("docs/LEGAL".to_owned());
    gamma.source = "git+https://example.invalid/gamma#abc".to_owned();
    let linked_by = [
        artifact(
            "minarbot-server",
            vec![package(dir, "alpha", Some("MIT")), gamma.clone()],
        ),
        artifact(
            "minarbot-web",
            vec![package(dir, "beta", Some("MIT")), gamma],
        ),
    ];
    let notice = render(&linked_by)?;
    for expected in [
        "  minarbot-server: 2 crates, built for x86_64-unknown-linux-gnu\n",
        "  alpha 1.0.0 (MIT): minarbot-server\n",
        "  gamma 1.0.0 (Apache-2.0) from git+https://example.invalid/gamma#abc: minarbot-server, minarbot-web\n",
        "alpha 1.0.0: LICENSE-MIT\nbeta 1.0.0: license.md\n",
        "gamma 1.0.0: COPYRIGHT\n",
        "gamma 1.0.0: LICENSES/Apache-2.0.txt\n",
        "gamma 1.0.0: docs/LEGAL\n",
        "Gamma legal\n",
    ] {
        if !notice.contains(expected) {
            return Err(format!("notice lacks {expected:?}:\n{notice}").into());
        }
    }
    // Identical texts print once; Windows line ends compare equal.
    assert_eq!(notice.matches("Copyright (c) Upstream").count(), 1);
    assert!(!notice.contains('\r'));
    if notice.contains("src/lib.rs") {
        return Err("notice carries a file that is no license".into());
    }
    let reordered = [
        artifact(
            "minarbot-server",
            vec![
                linked_by[0].packages[1].clone(),
                linked_by[0].packages[0].clone(),
            ],
        ),
        artifact(
            "minarbot-web",
            vec![
                linked_by[1].packages[1].clone(),
                linked_by[1].packages[0].clone(),
            ],
        ),
    ];
    assert_eq!(render(&reordered)?, notice);
    Ok(())
}

#[test]
fn crate_without_license_files_gets_the_canonical_text_it_declares() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    package_files(dir, "bare", &[("README.md", "No license file here\n")])?;
    package_files(dir, "authored", &[])?;
    let mut authored = package(dir, "authored", Some("MIT"));
    authored.authors = vec!["Ada".to_owned(), "Grace".to_owned()];
    let notice = render(&[artifact(
        "minarbot-launcher",
        vec![
            package(dir, "bare", Some("MIT/Apache-2.0 WITH LLVM-exception")),
            authored,
        ],
    )])?;
    for expected in [
        "authored 1.0.0: canonical SPDX text of MIT, for its authors Ada, Grace\nbare 1.0.0: canonical SPDX text of MIT\n",
        "Permission is hereby granted, free of charge",
        "bare 1.0.0: canonical SPDX text of Apache-2.0\n",
        "TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION",
        "bare 1.0.0: canonical SPDX text of LLVM-exception\n",
    ] {
        if !notice.contains(expected) {
            return Err(format!("notice lacks {expected:?}").into());
        }
    }
    Ok(())
}

#[test]
fn crate_whose_license_text_cannot_be_found_stops_the_release() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    for name in ["undeclared", "custom", "unparsed", "missing-file", "fine"] {
        package_files(dir, name, &[])?;
    }
    fs::write(dir.join("fine/LICENSE"), "Fine\n")?;
    let mut missing_file = package(dir, "missing-file", Some("MIT"));
    missing_file.license_file = Some("LICENSE.txt".to_owned());
    let error = match render(&[artifact(
        "minarbot-server",
        vec![
            package(dir, "undeclared", None),
            package(dir, "custom", Some("LicenseRef-Custom")),
            package(dir, "unparsed", Some("Not A License")),
            missing_file,
            package(dir, "fine", Some("MIT")),
        ],
    )]) {
        Ok(_) => return Err("a crate without license text passed".into()),
        Err(error) => error.to_string(),
    };
    for expected in [
        "Cannot find the license text of 4 crates",
        "undeclared 1.0.0: it declares no license and publishes no license file",
        "custom 1.0.0: it publishes no license file and \"LicenseRef-Custom\" names a license without SPDX text",
        "unparsed 1.0.0: its license \"Not A License\" does not parse",
        "missing-file 1.0.0: its license-file LICENSE.txt does not exist",
    ] {
        if !error.contains(expected) {
            return Err(format!("error lacks {expected:?}: {error}").into());
        }
    }
    if error.contains("fine 1.0.0") {
        return Err(format!("error names a crate with a license: {error}").into());
    }
    Ok(())
}

#[test]
fn native_code_carries_its_notice_or_stops_the_release() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    package_files(
        dir,
        "whisper-rs-sys",
        &[(
            "whisper.cpp/LICENSE",
            "MIT License\n\nCopyright (c) The ggml authors\n",
        )],
    )?;
    package_files(dir, "new-sys", &[("LICENSE", MIT)])?;
    let mut bundling = package(dir, "whisper-rs-sys", Some("Unlicense"));
    bundling.links = Some("whisper".to_owned());
    let text = render(&[artifact("minarbot-server", vec![bundling.clone()])])?;
    for expected in [
        "whisper-rs-sys 1.0.0: canonical SPDX text of Unlicense",
        "whisper-rs-sys 1.0.0: whisper.cpp/LICENSE",
        "Copyright (c) The ggml authors",
    ] {
        if !text.contains(expected) {
            return Err(format!("notice lacks {expected:?}").into());
        }
    }
    let mut unknown = package(dir, "new-sys", Some("MIT"));
    unknown.links = Some("new".to_owned());
    let error = match render(&[artifact("minarbot-server", vec![bundling, unknown])]) {
        Ok(_) => return Err("native code without a recorded notice passed".into()),
        Err(error) => error.to_string(),
    };
    if !error.contains("new-sys 1.0.0: it builds or links native code (links = \"new\")") {
        return Err(format!("error does not name new-sys: {error}").into());
    }
    Ok(())
}

/// Every crate the release links that builds or links native code has an
/// entry in `native.rs`, and every entry is still linked.
#[test]
fn native_entries_match_what_the_release_links() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let linking: BTreeSet<String> = linked_by(&root)?
        .iter()
        .flat_map(|linked| &linked.packages)
        .filter(|package| package.links.is_some())
        .map(|package| package.name.clone())
        .collect();
    let recorded: BTreeSet<String> = native::NATIVE
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    let stale: Vec<_> = recorded.difference(&linking).collect();
    let missing: Vec<_> = linking.difference(&recorded).collect();
    if stale.is_empty() && missing.is_empty() {
        return Ok(());
    }
    Err(format!("native.rs records crates no release links: {stale:?}; misses: {missing:?}").into())
}

/// The real release: every Rust artifact it ships is in the notice, and every
/// crate they link has its license text.
#[test]
fn release_notice_covers_every_rust_artifact_the_release_ships() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let notice = notice(&root)?.ok_or("the repository has no Rust artifact")?;
    for artifact in &ARTIFACTS {
        let line = format!("\n  {}: ", artifact.package);
        if !notice.contains(&line) {
            return Err(format!("notice lacks {}", artifact.package).into());
        }
    }
    for (name, artifact) in [
        ("tokio", "minarbot-server"),
        ("leptos", "minarbot-web"),
        ("tauri", "minarbot-desktop-tauri"),
    ] {
        let listed = notice
            .lines()
            .any(|line| line.starts_with(&format!("  {name} ")) && line.contains(artifact));
        if !listed {
            return Err(format!("notice does not list {name} in {artifact}").into());
        }
    }
    if !notice.contains(": whisper.cpp/LICENSE\n") {
        return Err("notice lacks the speech engine's whisper.cpp/ggml license".into());
    }
    // The MPL-2.0 asks that a binary say where its source is available.
    let lines: Vec<_> = notice.lines().collect();
    let mpl: Vec<_> = lines
        .windows(2)
        .filter(|pair| pair[0].starts_with("  ") && pair[0].contains("(MPL-2.0)"))
        .collect();
    for name in ["cssparser", "dtoa-short"] {
        if !mpl
            .iter()
            .any(|pair| pair[0].starts_with(&format!("  {name} ")))
        {
            return Err(format!("notice does not list {name} under the MPL-2.0").into());
        }
    }
    if let Some(pair) = mpl
        .iter()
        .find(|pair| !pair[1].starts_with("    source: https://crates.io/api/v1/crates/"))
    {
        return Err(format!("{} says nowhere where its source is", pair[0]).into());
    }
    let staged = tempfile::tempdir()?;
    stage(&root, staged.path())?;
    assert_eq!(fs::read_to_string(staged.path().join(NOTICE))?, notice);
    Ok(())
}
