use super::*;

pub fn ci_identity(
    root: &Path,
    version: String,
    commit: String,
    notes: String,
) -> Result<Identity> {
    if !valid_version(&version)
        || !hex(&commit, 40)
        || notes.trim().is_empty()
        || notes.encode_utf16().count() > 16000
    {
        return Err("Invalid CI release version, commit or notes.".into());
    }
    let time = git(root, &["show", "-s", "--format=%cI", &commit])?;
    let created = DateTime::parse_from_rfc3339(&time)?
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    Ok(Identity {
        id: format!("{version}-{}", &commit[..8]),
        version,
        commit,
        notes,
        created,
    })
}

pub fn pack_ci(root: &Path, binaries: &Path, directory: &Path, notes: String) -> Result<()> {
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("macos", "x86_64") => "macos-x86_64",
        ("macos", "aarch64") => "macos-aarch64",
        _ => return Err("Unsupported native CI packaging target.".into()),
    }
    .to_owned();
    if !github::TARGETS.contains(&target.as_str()) {
        return Err("Unsupported native CI packaging target.".into());
    }
    let source = root.join("app");
    let identity = ci_identity(
        root,
        version(&source)?,
        git(root, &["rev-parse", "HEAD"])?,
        notes,
    )?;
    leptos::require_build(&source)?;
    let stage = scratch("minarbot-package-")?;
    stage_runtime(&source, stage.path())?;
    native_runtime(root, binaries, stage.path())?;
    machine(root, stage.path(), true)?;
    if target.starts_with("linux-") {
        for name in ["minarbot-server", "minarbot-launcher"] {
            super::libraries::check(&stage.path().join("bin").join(name))?;
        }
        // Nothing that needs a newer GLIBC than the oldest supported Linux is packed.
        let count = crate::glibc::check_path(stage.path())?;
        println!(
            "{count} ELF files need at most GLIBC {}.{}.",
            crate::glibc::NEWEST[0],
            crate::glibc::NEWEST[1]
        );
    }
    let value = ci_metadata(identity, files::manifest(stage.path())?)?;
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    durable(&stage.path().join("release.json"), &bytes, 0o644)?;
    fs::create_dir_all(directory)?;
    let name = format!(
        "minarbot-{}-{target}.tar.gz",
        value["version"].as_str().ok_or("Missing version")?
    );
    let temporary = private_stage(".package-", directory)?;
    archive(stage.path(), &temporary.path().join(&name))?;
    fs::rename(temporary.path().join(&name), directory.join(&name))?;
    println!("{}", directory.join(name).display());
    Ok(())
}

/// The `release.json` of a CI archive: identity fields, then the file manifest.
pub(crate) fn ci_metadata(identity: Identity, files: BTreeMap<String, String>) -> Result<Value> {
    let mut value = serde_json::to_value(identity)?;
    value["files"] = serde_json::to_value(files)?;
    validate(&serde_json::from_value(value.clone())?)?;
    Ok(value)
}
