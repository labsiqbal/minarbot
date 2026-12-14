//! Sign one complete Nightly build with the same key the installer trusts.
//! Both the release workflow and maintainers with an offline key use this path.
use super::*;

mod publish;
#[cfg(test)]
mod tests;

const CHANNEL: &str = "nightly";
const FEED: [&str; 2] = ["nightly.json", "nightly.json.sig"];
/// The Intel Mac runtime and desktop app, which only Stable builds.
const STABLE_ONLY: [&str; 2] = ["macos-x86_64", "darwin-x86_64"];

/// The runtime targets and desktop platforms a Nightly build covers.
fn platforms() -> (Vec<&'static str>, Vec<&'static str>) {
    let nightly = |names: &[&'static str]| {
        names
            .iter()
            .copied()
            .filter(|name| !STABLE_ONLY.contains(name))
            .collect()
    };
    (nightly(&TARGETS), nightly(&desktop::PLATFORMS))
}

fn main_commit(root: &Path) -> Result<String> {
    let reference: Reference = serde_json::from_str(&gh(
        root,
        &["api", &format!("repos/{REPOSITORY}/git/ref/heads/main")],
    )?)?;
    if reference.name != "refs/heads/main"
        || reference.object.kind != "commit"
        || !release::hex(&reference.object.sha, 40)
    {
        return Err("Invalid GitHub main reference.".into());
    }
    Ok(reference.object.sha)
}

fn version_from_name(name: &str) -> Option<&str> {
    let version = name
        .strip_prefix("minarbot-")?
        .strip_suffix("-linux-x86_64.tar.gz")?;
    let parsed = semver::Version::parse(version).ok()?;
    let stamp = parsed.pre.as_str().strip_prefix("nightly.")?;
    let (date, run) = stamp.split_once('.')?;
    if date.len() != 8
        || chrono::NaiveDate::parse_from_str(date, "%Y%m%d").is_err()
        || !run.parse::<u64>().is_ok_and(|n| n > 0)
        || !parsed.build.is_empty()
    {
        return None;
    }
    Some(version)
}

struct Build {
    info: Identity,
    archives: Vec<Asset>,
    feeds: Vec<Asset>,
}

// Actions merges files in CI. Locally, gh run download puts each artifact
// in its own directory. Reject duplicate names instead of overwriting them.
fn artifacts(directory: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut assets = BTreeMap::new();
    let mut add = |entry: fs::DirEntry| -> Result<()> {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "Invalid asset name.")?;
        if !entry.file_type()?.is_file() || assets.insert(name, entry.path()).is_some() {
            return Err("Invalid or duplicate Nightly artifact.".into());
        }
        Ok(())
    };
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let artifact_dir = name
            .to_str()
            .is_some_and(|name| name.starts_with("runtime-") || name.starts_with("desktop-"));
        if entry.file_type()?.is_dir() && artifact_dir {
            for file in fs::read_dir(entry.path())? {
                add(file?)?;
            }
        } else {
            add(entry)?;
        }
    }
    Ok(assets)
}

fn prepare(
    root: &Path,
    directory: &Path,
    stage: &Path,
    commit: &str,
    signer: &Signer,
    sign_desktop: DesktopSigner,
) -> Result<Build> {
    let entries = artifacts(directory)?;
    let version = entries
        .keys()
        .find_map(|name| version_from_name(name))
        .ok_or("Expected a Nightly build with the Linux x86_64 runtime.")?;
    let package: Value = serde_json::from_str(&git(
        root,
        &["show", &format!("{commit}:app/package.json")],
    )?)?;
    if version.split_once('-').map(|(base, _)| base) != package["version"].as_str() {
        return Err("Nightly version does not match app/package.json on main.".into());
    }
    let (targets, platforms) = platforms();
    // CI builds the desktop bundles unsigned; this machine signs them.
    let mut names = runtime_names(version, &targets);
    let desktop = entries.len() > targets.len();
    if desktop {
        names.extend(bundle_names(version, &platforms));
    }
    if entries.len() != names.len() || !names.iter().all(|name| entries.contains_key(name)) {
        return Err(format!(
            "Expected the {} Nightly runtimes and, if present, the complete desktop build from one run. Only Stable builds the Intel Mac.",
            targets.join(", ")
        )
        .into());
    }
    // Use the same private copies for validation, signing and upload.
    for name in &names {
        let source = &entries[name];
        let stat = fs::symlink_metadata(source)?;
        if !stat.is_file() || !(1..=(1 << 30)).contains(&stat.len()) {
            return Err(format!("Invalid Nightly artifact {name}.").into());
        }
        fs::copy(source, stage.join(name))?;
    }
    let mut info = None;
    for (target, name) in targets.iter().zip(&names) {
        let identity = runtime::verify(&stage.join(name), target)?;
        let expected = match &info {
            Some(expected) => expected,
            None => info.insert(release::ci_identity(
                root,
                version.into(),
                commit.into(),
                identity.notes.clone(),
            )?),
        };
        if &identity != expected {
            return Err(format!("{name} does not match the Nightly build on main.").into());
        }
    }
    let info = info.ok_or("Missing runtime metadata.")?;
    for name in names.iter().filter(|name| name.ends_with(".deb")) {
        crate::glibc::check_deb(&stage.join(name))?;
    }
    if desktop {
        sign_desktop(root, stage, version, &platforms)?;
        verify_ci_tauri(stage, version, &platforms)?;
        names = ci_names(version, &targets, &platforms);
    }
    let (assets, summary) = ci_assets(stage, &names)?;
    let manifest = ci_manifest(&info, &names[0], summary)?;
    signed_pair(stage, FEED, &manifest, signer, false)?;
    let (archives, mut feeds): (Vec<_>, Vec<_>) = assets
        .into_iter()
        .partition(|asset| !asset.name.starts_with("tauri-latest-"));
    for name in FEED {
        feeds.push(Asset::read(stage.join(name))?);
    }
    Ok(Build {
        info,
        archives,
        feeds,
    })
}

pub fn sign_nightly(
    root: &Path,
    directory: &Path,
    key: &Path,
    public_key: &[u8],
    dry_run: bool,
    sign_desktop: DesktopSigner,
) -> Result<()> {
    let commit = main_commit(root)?;
    git(root, &["merge-base", "--is-ancestor", &commit, "HEAD"])?;
    let signer = Signer::read(key, public_key)?;
    let stage = scratch("minarbot-nightly-")?;
    let build = prepare(
        root,
        directory,
        stage.path(),
        &commit,
        &signer,
        sign_desktop,
    )?;
    println!(
        "Verified and signed {} at {}.\n{}",
        build.info.version, commit, build.info.notes
    );
    publish::run(root, stage.path(), &build, dry_run)?;
    if dry_run {
        println!("Dry run complete. The public Nightly release is unchanged.");
    } else {
        println!("Published {} to {REPOSITORY}.", build.info.version);
    }
    Ok(())
}
