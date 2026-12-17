//! Stable releases: the release workflow compiles every shipped file from a
//! `v*` tag and uploads it to a draft; the owner's machine checks the draft,
//! signs it and publishes it. No shipped file is compiled anywhere else, and
//! no signing key reaches CI.
use super::*;
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

const CHECKSUMS: &str = "ci-checksums.json";

/// Signs the desktop bundles of `platforms` in a directory and writes their
/// update feeds: repository root, directory, version, platforms.
pub type DesktopSigner = fn(&Path, &Path, &str, &[&str]) -> Result<()>;

/// Builds, signs and verifies the release Android APK and its `.sha256` into
/// `directory`: repository root, output directory, version, signing config.
pub type AndroidBuilder = fn(&Path, &Path, &str, &android::SigningConfig) -> Result<[String; 2]>;

/// Local signing and GitHub CLI hooks for `--sign-ci`.
pub struct SignHooks {
    pub gh: PathBuf,
    pub sign_desktop: DesktopSigner,
    pub check_android: fn(&android::SigningConfig) -> Result<()>,
    pub build_android: AndroidBuilder,
}

impl SignHooks {
    pub fn production() -> Self {
        Self {
            gh: PathBuf::from("gh"),
            sign_desktop: desktop::sign_bundles,
            check_android: android::check_release_prerequisites,
            build_android: android::build_and_sign_release,
        }
    }
}

/// Inputs for `--sign-ci`.
pub struct SignCiOptions<'a> {
    pub version: &'a str,
    pub issues: &'a [u64],
    pub key: &'a Path,
    pub public_key: &'a [u8],
    pub android: Option<android::SigningConfig>,
    pub dry_run: bool,
}

/// What one Stable run was asked to build, as the release workflow passes it.
/// Stable needs every runtime; desktop bundles come only from runs that were
/// given the updater public key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    runtimes: Vec<String>,
    desktops: Vec<String>,
}

impl Plan {
    /// Reads `--runtimes` and `--desktops`: comma-separated platforms, with
    /// `none` for a run that built no desktop bundle.
    pub fn parse(runtimes: &str, desktops: &str) -> Result<Self> {
        let list = |value: &str| -> Vec<String> {
            if value == "none" {
                Vec::new()
            } else {
                value
                    .split(',')
                    .map(|item| item.trim().to_owned())
                    .collect()
            }
        };
        Self {
            runtimes: list(runtimes),
            desktops: list(desktops),
        }
        .checked()
    }

    fn checked(self) -> Result<Self> {
        let unique = |list: &[String]| list.iter().collect::<BTreeSet<_>>().len() == list.len();
        if !unique(&self.runtimes) || !unique(&self.desktops) {
            return Err("A CI build plan lists a platform twice.".into());
        }
        if self.runtimes.len() != TARGETS.len()
            || !TARGETS
                .iter()
                .all(|target| self.runtimes.iter().any(|r| r == target))
        {
            return Err(format!(
                "A Stable build needs the runtimes of {}, so every platform can install and update. This run built {}.",
                TARGETS.join(", "),
                self.runtimes.join(", ")
            )
            .into());
        }
        if let Some(unknown) = self
            .desktops
            .iter()
            .find(|platform| !desktop::PLATFORMS.contains(&platform.as_str()))
        {
            return Err(format!("Unknown desktop platform {unknown}.").into());
        }
        let has = |platform: &str| self.desktops.iter().any(|d| d == platform);
        if has("linux-x86_64") != has(desktop::DEB) {
            return Err(
                "The Linux x86_64 desktop build makes both the AppImage and the Debian package."
                    .into(),
            );
        }
        // One order everywhere: the Linux x86_64 archive is the primary one.
        Ok(Self {
            runtimes: TARGETS.iter().map(|target| (*target).to_owned()).collect(),
            desktops: desktop::PLATFORMS
                .iter()
                .filter(|platform| has(platform))
                .map(|platform| (*platform).to_owned())
                .collect(),
        })
    }

    fn targets(&self) -> Vec<&str> {
        self.runtimes.iter().map(String::as_str).collect()
    }

    fn platforms(&self) -> Vec<&str> {
        self.desktops.iter().map(String::as_str).collect()
    }

    fn describe(&self) -> String {
        let desktops = if self.desktops.is_empty() {
            "no desktop bundle".to_owned()
        } else {
            format!("desktop bundles for {}", self.desktops.join(", "))
        };
        format!("runtimes for {} and {desktops}", self.runtimes.join(", "))
    }

    /// The files CI uploads: every runtime archive, then each unsigned
    /// desktop bundle.
    fn inputs(&self, version: &str) -> Vec<String> {
        let mut names = runtime_names(version, &self.targets());
        names.extend(bundle_names(version, &self.platforms()));
        names
    }

    /// The files signing adds: each bundle's signature and update feed, the
    /// signed release feed and the signed Computer image record.
    fn outputs(&self, version: &str) -> Vec<String> {
        let mut names = Vec::new();
        for platform in &self.desktops {
            let [signature, _, feed] = desktop::tauri_names(version, platform);
            names.extend([signature, feed]);
        }
        names.extend(SIGNED.iter().chain(&IMAGE_SIGNED).map(|n| (*n).to_owned()));
        names
    }
}

#[derive(Serialize, Deserialize)]
struct Checksums {
    #[serde(flatten)]
    identity: Identity,
    assets: Value,
    #[serde(flatten)]
    plan: Plan,
    #[serde(rename = "computerImage", skip_serializing_if = "Option::is_none")]
    computer_image: Option<String>,
}

/// The version a Stable build releases: `app/package.json` at the commit,
/// which the workflow has already matched against the tag.
fn stable_version(root: &Path) -> Result<String> {
    let version = files::json(&root.join("app/package.json"))?["version"]
        .as_str()
        .ok_or("Missing package version")?
        .to_owned();
    if let Ok(stamped) = env::var("MINARBOT_RELEASE_VERSION") {
        if !stamped.trim().is_empty() && stamped.trim() != version {
            return Err(format!(
                "MINARBOT_RELEASE_VERSION {} differs from app/package.json {version}.",
                stamped.trim()
            )
            .into());
        }
    }
    if !release::valid_version(&version) || version.contains('-') {
        return Err(format!("{version} is not a release version.").into());
    }
    Ok(version)
}

/// Checks a CI build directory against its plan before anything is uploaded
/// or signed: exactly the planned files, every runtime built from this commit
/// for its own platform, and no Linux binary that needs a newer GLIBC than
/// the oldest supported Linux. The AppImages were unpacked and checked by the
/// CI job that built them; their contents cannot be read here.
fn verify_build(directory: &Path, info: &Identity, plan: &Plan) -> Result<(Vec<Asset>, Value)> {
    let names = plan.inputs(&info.version);
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "Invalid CI file name.")?;
        if name == CHECKSUMS {
            continue;
        }
        if !names.contains(&name) || !entry.file_type()?.is_file() {
            return Err(format!(
                "Unexpected CI build output {name}. The run was asked for {}.",
                plan.describe()
            )
            .into());
        }
        found.insert(name);
    }
    let missing: Vec<&str> = names
        .iter()
        .filter(|name| !found.contains(*name))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "The CI build is missing {}. The run was asked for {}.",
            missing.join(", "),
            plan.describe()
        )
        .into());
    }
    for (target, name) in plan.runtimes.iter().zip(&names) {
        if &runtime::verify(&directory.join(name), target)? != info {
            return Err(format!(
                "{name} was not built from {} with these release notes.",
                info.commit
            )
            .into());
        }
    }
    for name in names.iter().filter(|name| name.ends_with(".deb")) {
        crate::glibc::check_deb(&directory.join(name))?;
    }
    ci_assets(directory, &names)
}

fn check_draft(
    program: &Path,
    root: &Path,
    tag: &str,
    release: Option<Release>,
    info: &Identity,
) -> Result<Release> {
    let release = release
        .filter(|release| {
            release.is_draft
                && release.target_commitish == info.commit
                && release.body == info.notes
        })
        .ok_or_else(|| {
            format!(
                "Expected a draft {tag} for commit {} with matching notes.",
                info.commit
            )
        })?;
    if tag_target(program, root, tag)?
        .is_some_and(|target| target.kind != "commit" || target.sha != info.commit)
    {
        return Err(format!("GitHub tag {tag} points at a different commit.").into());
    }
    Ok(release)
}

/// `--draft-ci`: checks the run's build, then pushes the Computer image and
/// uploads the build to a draft. With `dry_run` it stops after the checks,
/// before its first write to GitHub or the container registry.
pub fn draft_ci(
    root: &Path,
    directory: &Path,
    notes: String,
    plan: Plan,
    dry_run: bool,
) -> Result<()> {
    let info = release::ci_identity(
        root,
        stable_version(root)?,
        git(root, &["rev-parse", "HEAD"])?,
        notes,
    )?;
    let tag = format!("v{}", info.version);
    let (mut assets, summary) = verify_build(directory, &info, &plan)?;
    if dry_run {
        println!(
            "Draft {tag} would hold {}. Every check passed; nothing was uploaded.",
            plan.describe()
        );
        return Ok(());
    }
    let credentials = ImageCredentials::read()?;
    let stage = scratch("minarbot-ci-image-")?;
    run(Command::new("tar")
        .arg("-xzf")
        .arg(&assets[0].path)
        .arg("-C")
        .arg(stage.path())
        .arg("./bin/minarbot-server"))?;
    let image = publish_image(
        root,
        &info.commit,
        &stage.path().join("bin/minarbot-server"),
        credentials,
    )?;
    let checksums = Checksums {
        identity: info.clone(),
        assets: summary,
        plan,
        computer_image: Some(image),
    };
    files::durable(&directory.join(CHECKSUMS), &serde_json::to_vec(&checksums)?)?;
    assets.push(Asset::read(directory.join(CHECKSUMS))?);
    let gh_bin = Path::new("gh");
    if remote(gh_bin, root, &tag)?.is_none() {
        gh(
            gh_bin,
            root,
            &[
                "release",
                "create",
                &tag,
                "-R",
                REPOSITORY,
                "--draft",
                "--target",
                &info.commit,
                "--title",
                &format!("Minarbot {}", info.version),
                "--notes",
                &info.notes,
            ],
        )?;
    }
    let draft = check_draft(gh_bin, root, &tag, remote(gh_bin, root, &tag)?, &info)?;
    upload_pending(
        gh_bin,
        root,
        &tag,
        directory,
        check_assets(&tag, &draft, &assets, true)?,
    )?;
    println!(
        "Draft {tag} is ready. Sign and publish with --sign-ci {}.",
        info.version
    );
    Ok(())
}

fn download(
    program: &Path,
    root: &Path,
    tag: &str,
    directory: &Path,
    names: &[&str],
) -> Result<()> {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .args(["release", "download", tag, "-R", REPOSITORY, "--dir"])
        .arg(directory);
    for name in names {
        command.args(["--pattern", name]);
    }
    output(&mut command)?;
    Ok(())
}

fn uploaded(release: &Release, asset: &Asset) -> bool {
    release
        .assets
        .iter()
        .any(|remote| remote.name == asset.name && remote.matches(&asset.hash))
}

/// `--sign-ci`: checks the CI draft of `version` against the plan its run
/// recorded, signs its desktop bundles and its feed on this machine, builds
/// and signs the Android release APK unless `--skip-android` was passed, and
/// publishes the release as the latest Stable release (or prints the planned
/// uploads and stops on `--dry-run`).
pub fn sign_ci(root: &Path, options: SignCiOptions<'_>, hooks: SignHooks) -> Result<()> {
    for line in sign_ci_report(root, options, hooks)? {
        println!("{line}");
    }
    Ok(())
}

fn sign_ci_report(
    root: &Path,
    options: SignCiOptions<'_>,
    hooks: SignHooks,
) -> Result<Vec<String>> {
    let version = options.version;
    if !release::valid_version(version) {
        return Err("Pass --sign-ci the release version, without v.".into());
    }
    let mut report = Vec::new();
    if let Some(android_config) = &options.android {
        (hooks.check_android)(android_config)?;
    } else {
        let skipped = "Android APK: skipped (--skip-android).".to_owned();
        eprintln!("Warning: {skipped}");
        report.push(skipped);
    }
    let gh_bin = hooks.gh.as_path();
    let tag = format!("v{version}");
    let draft = remote(gh_bin, root, &tag)?
        .filter(|release| release.is_draft)
        .ok_or_else(|| format!("Expected a draft release for {tag}."))?;
    let info = release::ci_identity(
        root,
        version.into(),
        draft.target_commitish.clone(),
        draft.body.clone(),
    )?;
    if options.android.is_some() {
        let head = git(root, &["rev-parse", "HEAD"])?;
        if head != info.commit {
            return Err(format!(
                "Cannot build the Android APK for {tag} from HEAD {head}; the release commit is {}. Check out {tag} (`git checkout {tag}`) or pass --skip-android.",
                info.commit
            )
            .into());
        }
    } else {
        git(root, &["merge-base", "--is-ancestor", &info.commit, "HEAD"])?;
    }
    let package: Value = serde_json::from_str(&git(
        root,
        &["show", &format!("{}:app/package.json", info.commit)],
    )?)?;
    if package["version"] != version {
        return Err("Draft version does not match the release commit.".into());
    }
    let draft = check_draft(gh_bin, root, &tag, Some(draft), &info)?;
    release::shipped(root, options.issues, &info.commit)?;
    let signer = Signer::read(options.key, options.public_key)?;
    let stage = scratch("minarbot-ci-sign-")?;
    let directory = stage.path();
    download(gh_bin, root, &tag, directory, &[CHECKSUMS])?;
    let bytes = fs::read(directory.join(CHECKSUMS))?;
    let checksums: Checksums = serde_json::from_slice(&bytes)?;
    let plan = checksums.plan.clone().checked()?;
    let inputs = plan.inputs(version);
    let android_names = android::release_names(version);
    let mut outputs = plan.outputs(version);
    if options.android.is_some() {
        outputs.extend(android_names.iter().cloned());
    } else {
        let present_android: Vec<&str> = android_names
            .iter()
            .filter(|name| draft.assets.iter().any(|asset| &asset.name == *name))
            .map(String::as_str)
            .collect();
        if !present_android.is_empty() {
            return Err(format!(
                "Draft {tag} holds Android assets from an earlier run ({}); publishing with --skip-android would still ship them. Rerun without --skip-android, or delete those assets from the draft.",
                present_android.join(", ")
            )
            .into());
        }
    }
    // Every CI file must be there. Anything else must be what an earlier,
    // interrupted signing of this draft uploaded; signing replaces it.
    if draft.assets.iter().any(|asset| {
        asset.name != CHECKSUMS && !inputs.contains(&asset.name) && !outputs.contains(&asset.name)
    }) || inputs
        .iter()
        .map(String::as_str)
        .chain([CHECKSUMS])
        .any(|name| {
            !draft
                .assets
                .iter()
                .any(|asset| asset.name == name && asset.state == "uploaded")
        })
    {
        return Err(format!(
            "Draft {tag} is missing CI assets or has unexpected assets. Its run was asked for {}.",
            plan.describe()
        )
        .into());
    }
    download(
        gh_bin,
        root,
        &tag,
        directory,
        &inputs.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    let (mut built, summary) = verify_build(directory, &info, &plan)?;
    built.push(Asset::read(directory.join(CHECKSUMS))?);
    if let Some(asset) = built.iter().find(|asset| !uploaded(&draft, asset)) {
        return Err(format!("GitHub asset digest mismatch: {}", asset.name).into());
    }
    if checksums
        .computer_image
        .as_deref()
        .is_some_and(|image| !release::image_digest(image))
    {
        return Err("Invalid CI Computer image digest.".into());
    }
    let expected = Checksums {
        identity: info.clone(),
        assets: summary,
        plan: plan.clone(),
        computer_image: checksums.computer_image.clone(),
    };
    if bytes != serde_json::to_vec(&expected)? {
        return Err("CI checksums do not match the downloaded assets.".into());
    }
    let platforms = plan.platforms();
    if !platforms.is_empty() {
        (hooks.sign_desktop)(root, directory, version, &platforms)?;
        verify_ci_tauri(directory, version, &platforms)?;
    }
    // latest.json covers runtimes and desktop bundles only; the Android APK is
    // not part of the in-app update feed.
    let names = ci_names(version, &plan.targets(), &platforms);
    let (_, summary) = ci_assets(directory, &names)?;
    let mut manifest = ci_manifest(&info, &names[0], summary)?;
    signed_pair(directory, SIGNED, &manifest, &signer, false)?;
    let mut signed = Vec::new();
    for platform in &platforms {
        let [signature, _, feed] = desktop::tauri_names(version, platform);
        signed.extend([signature, feed]);
    }
    signed.extend(SIGNED.map(str::to_owned));
    if let Some(image) = checksums.computer_image {
        // Older updaters reject unknown fields in latest.json.
        manifest["computer_image"] = json!(image);
        signed_pair(directory, IMAGE_SIGNED, &manifest, &signer, false)?;
        signed.extend(IMAGE_SIGNED.map(str::to_owned));
    }
    let updated_notes = if let Some(android_config) = &options.android {
        check_head(root, &info.commit)?;
        let android_assets = (hooks.build_android)(root, directory, version, android_config)?;
        signed.extend(android_assets);
        Some(android::append_android_notes(&draft.body, version))
    } else {
        None
    };
    let signed = signed
        .into_iter()
        .map(|name| Asset::read(directory.join(name)))
        .collect::<Result<Vec<_>>>()?;
    if options.android.is_some() {
        check_head(root, &info.commit)?;
    } else {
        check_clean(root)?;
    }
    if options.dry_run {
        let upload_names: Vec<&str> = signed.iter().map(|asset| asset.name.as_str()).collect();
        report.push(format!(
            "Planned uploads for {tag}: {}",
            upload_names.join(", ")
        ));
        match &updated_notes {
            Some(notes) if notes != &draft.body => {
                report.push(format!(
                    "Release notes for {tag}: would append ## Android section."
                ));
            }
            Some(_) => {
                report.push(format!(
                    "Release notes for {tag}: already include ## Android section."
                ));
            }
            None => {
                report.push(format!(
                    "Release notes for {tag}: unchanged (Android skipped via --skip-android)."
                ));
            }
        }
        report.push(format!(
            "Dry run for {tag}: every check passed; nothing was uploaded or published."
        ));
        return Ok(report);
    }
    let latest = check_draft(gh_bin, root, &tag, remote(gh_bin, root, &tag)?, &info)?;
    if built.iter().any(|asset| !uploaded(&latest, asset)) {
        return Err("Draft changed during signing.".into());
    }
    let pending = signed
        .iter()
        .filter(|asset| !uploaded(&latest, asset))
        .map(|asset| {
            (
                asset,
                latest.assets.iter().any(|old| old.name == asset.name),
            )
        })
        .collect();
    upload_pending(gh_bin, root, &tag, directory, pending)?;
    let ready = check_draft(gh_bin, root, &tag, remote(gh_bin, root, &tag)?, &info)?;
    let all: Vec<Asset> = built.into_iter().chain(signed).collect();
    if !check_assets(&tag, &ready, &all, true)?.is_empty() {
        return Err("Draft changed during signing.".into());
    }
    let mut edit = Command::new(gh_bin);
    edit.current_dir(root).args([
        "release",
        "edit",
        &tag,
        "-R",
        REPOSITORY,
        "--draft=false",
        "--latest",
    ]);
    if let Some(notes) = updated_notes.filter(|notes| notes != &draft.body) {
        let notes_file = directory.join(".release-notes.md");
        files::durable(&notes_file, notes.as_bytes())?;
        edit.arg("--notes-file").arg(&notes_file);
    }
    output(&mut edit)?;
    report.push(format!("Signed and published {tag} to {REPOSITORY}"));
    Ok(report)
}
