use super::*;
use crate::release::{self, Identity, Info};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{ffi::OsStr, process::Stdio};

mod ci;
pub use ci::{draft_ci, sign_ci, DesktopSigner, Plan};
#[cfg(test)]
mod fixtures;
mod nightly;
pub use nightly::sign_nightly;
mod runtime;
mod signing;
use signing::{signed_pair, Signer};

/// The runtime platforms, the Linux x86_64 archive first: it is the primary
/// archive every signed feed names.
pub const TARGETS: [&str; 4] = [
    "linux-x86_64",
    "linux-aarch64",
    "macos-x86_64",
    "macos-aarch64",
];
const SIGNED: [&str; 2] = ["latest.json", "latest.json.sig"];
const IMAGE_SIGNED: [&str; 2] = ["computer-image.json", "computer-image.json.sig"];

pub struct ImageCredentials {
    user: String,
    token: String,
}
impl ImageCredentials {
    pub fn read() -> Result<Self> {
        let user = env::var("MINARBOT_GHCR_USER").unwrap_or_default();
        let token = env::var("MINARBOT_GHCR_TOKEN").unwrap_or_default();
        if user.is_empty() || token.is_empty() {
            return Err(
                "Set MINARBOT_GHCR_USER and MINARBOT_GHCR_TOKEN to publish the CI Computer image."
                    .into(),
            );
        }
        Ok(Self { user, token })
    }
}

pub fn publish_image(
    root: &Path,
    commit: &str,
    binary: &Path,
    credentials: ImageCredentials,
) -> Result<String> {
    let stage = scratch("minarbot-computer-")?;
    let context = stage.path().join("context");
    fs::create_dir(&context)?;
    for (source, name) in [
        ("computer/image/Containerfile", "Containerfile"),
        ("app/LICENSE", "LICENSE"),
    ] {
        copy(&root.join(source), &context.join(name))?;
    }
    crate::provenance::stage(root, &context.join("notices"))?;
    copy(binary, &context.join("minarbot-server"))?;
    let command = |runtime: &str| {
        let mut command = Command::new(runtime);
        command
            .current_dir(root)
            .env("DOCKER_CONFIG", stage.path())
            .env_remove("GH_TOKEN")
            .env_remove("MINARBOT_GHCR_TOKEN");
        if runtime == "podman" {
            command.arg("--remote=false");
        }
        command
    };
    let podman =
        output(command("podman").args(["info", "--format", "{{.Host.Security.Rootless}}"]))
            .is_ok_and(|out| out.trim() == "true");
    let runtime = if podman { "podman" } else { "docker" };
    let auth_file = stage.path().join("auth.json");
    let mut login = command(runtime);
    login.arg("login");
    if podman {
        login.arg("--authfile").arg(&auth_file);
    }
    let mut login = login
        .args([
            "--username",
            &credentials.user,
            "--password-stdin",
            "ghcr.io",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = writeln!(
        login.stdin.take().ok_or("Missing container login stdin")?,
        "{}",
        credentials.token
    );
    if !login.wait()?.success() {
        return Err("GHCR login failed.".into());
    }
    written?;
    let tag = format!("ghcr.io/labsiqbal/minarbot-computer:{commit}");
    run(command(runtime)
        .args(["build", "--platform", "linux/amd64", "-f"])
        .arg(context.join("Containerfile"))
        .args(["-t", &tag])
        .arg(&context))?;
    let digest = if podman {
        let digest_file = stage.path().join("digest");
        run(command(runtime)
            .args(["push", "--authfile"])
            .arg(&auth_file)
            .arg("--digestfile")
            .arg(&digest_file)
            .arg(&tag))?;
        fs::read_to_string(digest_file)?.trim().to_owned()
    } else {
        let report = output(command(runtime).args(["push", &tag]))?;
        release::pattern(r"digest: (sha256:[a-f0-9]{64}) size: [0-9]+")
            .captures(&report)
            .map(|capture| capture.extract::<1>().1[0].to_owned())
            .unwrap_or_default()
    };
    if !release::image_digest(&digest) {
        return Err("GHCR push did not return a Computer image digest.".into());
    }
    Ok(digest)
}

fn gh(directory: &Path, args: &[&str]) -> Result<String> {
    output(Command::new("gh").current_dir(directory).args(args))
}

#[derive(Deserialize)]
struct Target {
    #[serde(rename = "type")]
    kind: String,
    sha: String,
}

#[derive(Deserialize)]
struct Reference {
    #[serde(rename = "ref")]
    name: String,
    object: Target,
}

fn tag_target(root: &Path, tag: &str) -> Result<Option<Target>> {
    let endpoint = format!("repos/{REPOSITORY}/git");
    let refs: Vec<Reference> = serde_json::from_str(&gh(
        root,
        &["api", &format!("{endpoint}/matching-refs/tags/{tag}")],
    )?)?;
    let Some(reference) = refs
        .into_iter()
        .find(|reference| reference.name == format!("refs/tags/{tag}"))
    else {
        return Ok(None);
    };
    let mut target = reference.object;
    while target.kind == "tag" {
        target = serde_json::from_str(&gh(
            root,
            &[
                "api",
                &format!("{endpoint}/tags/{}", target.sha),
                "--jq",
                ".object",
            ],
        )?)?;
    }
    Ok(Some(target))
}

#[derive(Deserialize)]
struct RemoteAsset {
    name: String,
    state: String,
    digest: Option<String>,
}
impl RemoteAsset {
    fn matches(&self, hash: &str) -> bool {
        self.state == "uploaded" && self.digest.as_deref() == Some(&format!("sha256:{hash}"))
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    #[serde(default)]
    assets: Vec<RemoteAsset>,
    body: String,
    is_draft: bool,
    #[serde(default)]
    is_prerelease: bool,
    target_commitish: String,
}

fn remote(root: &Path, tag: &str, ci: bool) -> Result<Option<Release>> {
    let fields = if ci {
        "assets,body,isDraft,targetCommitish"
    } else {
        "assets,body,isDraft,isPrerelease,targetCommitish"
    };
    let result = Command::new("gh")
        .current_dir(root)
        .args(["release", "view", tag, "-R", REPOSITORY, "--json", fields])
        .env_remove("MINARBOT_GHCR_TOKEN")
        .output()?;
    if result.status.success() {
        return Ok(Some(serde_json::from_slice(&result.stdout)?));
    }
    let error = String::from_utf8_lossy(&result.stderr);
    if result.status.code() == Some(1) && error.trim() == "release not found" {
        return Ok(None);
    }
    Err(format!(
        "gh release view failed: {} ({})",
        error.trim(),
        result.status
    )
    .into())
}

struct Asset {
    path: PathBuf,
    name: String,
    hash: String,
}
impl Asset {
    fn read(path: PathBuf) -> Result<Self> {
        Ok(Self {
            name: path
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or("Invalid asset name")?
                .to_owned(),
            hash: sha256(&path)?,
            path,
        })
    }
}

fn check_assets<'a>(
    tag: &str,
    release: &Release,
    assets: &'a [Asset],
    ci: bool,
) -> Result<Vec<(&'a Asset, bool)>> {
    if release
        .assets
        .iter()
        .any(|remote| !assets.iter().any(|asset| asset.name == remote.name))
    {
        return Err(format!(
            "{} {tag} has unexpected assets.",
            if ci { "Draft" } else { "GitHub release" }
        )
        .into());
    }
    let mut pending = Vec::new();
    for asset in assets {
        let remote = release
            .assets
            .iter()
            .find(|remote| remote.name == asset.name);
        if remote.is_some_and(|remote| remote.matches(&asset.hash)) {
            continue;
        }
        if !release.is_draft || remote.is_some_and(|remote| remote.state != "starter") {
            return Err(if ci {
                format!("Draft {tag} has a different {}.", asset.name)
            } else {
                format!(
                    "GitHub release {tag} has a missing or different asset: {}.",
                    asset.name
                )
            }
            .into());
        }
        pending.push((asset, remote.is_some()));
    }
    Ok(pending)
}

fn upload_pending(
    root: &Path,
    tag: &str,
    directory: &Path,
    pending: Vec<(&Asset, bool)>,
) -> Result<()> {
    for (asset, starter) in &pending {
        if *starter {
            gh(
                root,
                &[
                    "release",
                    "delete-asset",
                    tag,
                    "-R",
                    REPOSITORY,
                    &asset.name,
                    "--yes",
                ],
            )?;
        }
    }
    if !pending.is_empty() {
        let mut command = Command::new("gh");
        command
            .current_dir(directory)
            .args(["release", "upload", tag, "-R", REPOSITORY]);
        for (asset, _) in pending {
            command.arg(asset.path.strip_prefix(directory)?);
        }
        output(&mut command)?;
    }
    Ok(())
}

fn runtime_manifest(info: &Info, archive: &Asset) -> Result<Value> {
    Ok(json!({
        "version": info.version, "id": info.id, "commit": info.commit, "archive": archive.name,
        "sha256": archive.hash, "size": fs::metadata(&archive.path)?.len(), "notes": info.notes, "created": info.created,
    }))
}

pub fn preview(releases: &Path, directory: &Path, info: &Info) -> Result<()> {
    files::mkdir(directory)?;
    let path = directory.join(format!("minarbot-{}-linux-x86_64.tar.gz", info.version));
    archive(&releases.join(&info.id), &path)?;
    let asset = Asset::read(path)?;
    let value = runtime_manifest(info, &asset)?;
    files::durable(&directory.join(SIGNED[0]), &serde_json::to_vec(&value)?)?;
    let mut names = vec![asset.name, SIGNED[0].into(), SIGNED[1].into()];
    let tauri = desktop::release_names(&info.version, &format!("linux-{}", env::consts::ARCH));
    if tauri.iter().all(|name| directory.join(name).is_file()) {
        names.extend(tauri);
    }
    println!("Dry run staged unsigned assets in {}", directory.display());
    println!("Planned GitHub assets: {}", names.join(", "));
    Ok(())
}

/// The runtime archive of each target.
fn runtime_names(version: &str, targets: &[&str]) -> Vec<String> {
    targets
        .iter()
        .map(|target| format!("minarbot-{version}-{target}.tar.gz"))
        .collect()
}

/// The unsigned desktop bundle of each platform, as CI builds it.
fn bundle_names(version: &str, platforms: &[&str]) -> Vec<String> {
    platforms
        .iter()
        .map(|platform| desktop::bundle_name(version, platform))
        .collect()
}

/// The runtime archives, then the desktop installers, signatures and feeds of
/// one signed build. Stable passes every platform; Nightly skips the Intel Mac.
fn ci_names(version: &str, targets: &[&str], platforms: &[&str]) -> Vec<String> {
    runtime_names(version, targets)
        .into_iter()
        .chain(
            platforms
                .iter()
                .flat_map(|platform| desktop::tauri_names(version, platform)),
        )
        .collect()
}

fn verify_ci_tauri(directory: &Path, version: &str, platforms: &[&str]) -> Result<()> {
    for platform in platforms {
        desktop::verify_feed(directory, version, platform)?;
    }
    Ok(())
}

fn ci_assets(directory: &Path, names: &[String]) -> Result<(Vec<Asset>, Value)> {
    let mut assets = Vec::new();
    let mut summary = json!({});
    for name in names {
        let path = directory.join(name);
        let size = fs::metadata(&path)?.len();
        if !(1..=(1 << 30)).contains(&size) {
            return Err(format!("Invalid CI asset size: {name}").into());
        }
        let asset = Asset::read(path)?;
        summary[name] = json!({"size": size, "sha256": asset.hash});
        assets.push(asset);
    }
    Ok((assets, summary))
}

/// The signed feed: the build identity, the primary archive, and the size and
/// digest of every asset, so each platform's installer and updater find their
/// own archive.
fn ci_manifest(info: &Identity, primary: &str, summary: Value) -> Result<Value> {
    let mut manifest = serde_json::to_value(info)?;
    manifest["archive"] = json!(primary);
    manifest["size"] = summary[primary]["size"].clone();
    manifest["sha256"] = summary[primary]["sha256"].clone();
    manifest["assets"] = summary;
    Ok(manifest)
}
