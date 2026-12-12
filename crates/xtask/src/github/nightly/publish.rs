use super::*;

fn uploaded(release: &Release, asset: &Asset) -> bool {
    release
        .assets
        .iter()
        .any(|remote| remote.name == asset.name && remote.matches(&asset.hash))
}

pub(super) fn check_release(release: &Release, build: &Build) -> Result<()> {
    if release.is_draft || !release.is_prerelease {
        return Err("Expected the public Nightly prerelease.".into());
    }
    let version = semver::Version::parse(&build.info.version)?;
    for remote in &release.assets {
        if let Some(previous) = version_from_name(&remote.name) {
            if semver::Version::parse(previous)? > version {
                return Err(format!("A newer Nightly {previous} already exists.").into());
            }
        }
        if let Some(asset) = build.archives.iter().find(|a| a.name == remote.name) {
            if !remote.matches(&asset.hash) && remote.state != "starter" {
                return Err(format!("Nightly already has a different {}.", asset.name).into());
            }
        }
    }
    Ok(())
}

fn refresh(root: &Path, build: &Build) -> Result<Release> {
    let release = remote(root, CHANNEL, false)?.ok_or("Nightly release disappeared.")?;
    check_release(&release, build)?;
    if !build.archives.iter().all(|asset| uploaded(&release, asset)) {
        return Err("GitHub has not verified every Nightly archive digest.".into());
    }
    Ok(release)
}

fn replace(root: &Path, assets: &[Asset]) -> Result<()> {
    if !assets.is_empty() {
        let mut command = Command::new("gh");
        command
            .current_dir(root)
            .args(["release", "upload", CHANNEL, "-R", REPOSITORY, "--clobber"])
            .args(assets.iter().map(|asset| &asset.path));
        output(&mut command)?;
    }
    Ok(())
}

// Only the small feed files have mutable names. Preserve their previous bytes
// so a failed replacement can be rolled back without touching any archives.
fn update_feeds(root: &Path, release: &Release, build: &Build) -> Result<()> {
    if build.feeds.iter().all(|asset| uploaded(release, asset)) {
        return Ok(());
    }
    let backup = scratch("minarbot-previous-feed-")?;
    let mut saved = Vec::new();
    for asset in &build.feeds {
        let Some(previous) = release
            .assets
            .iter()
            .find(|old| old.name == asset.name && old.state == "uploaded")
        else {
            continue;
        };
        output(
            Command::new("gh")
                .current_dir(root)
                .args([
                    "release",
                    "download",
                    CHANNEL,
                    "-R",
                    REPOSITORY,
                    "--pattern",
                    &asset.name,
                    "--dir",
                ])
                .arg(backup.path()),
        )?;
        let old = Asset::read(backup.path().join(&asset.name))?;
        if !previous.matches(&old.hash) {
            return Err("Nightly feed changed while preparing its replacement.".into());
        }
        saved.push(old);
    }
    if main_commit(root)? != build.info.commit {
        return Err("main changed during publication. Build a new Nightly.".into());
    }
    switch_feeds(&build.feeds, &saved, backup, |assets| {
        replace(root, assets)?;
        let published = refresh(root, build)?;
        if !assets.iter().all(|asset| uploaded(&published, asset)) {
            return Err("Nightly feed digest mismatch after upload.".into());
        }
        Ok(())
    })
}

pub(super) fn switch_feeds(
    next: &[Asset],
    previous: &[Asset],
    backup: tempfile::TempDir,
    mut upload_and_verify: impl FnMut(&[Asset]) -> Result<()>,
) -> Result<()> {
    let Err(error) = upload_and_verify(next) else {
        return Ok(());
    };
    if !previous.is_empty() {
        if let Err(rollback) = upload_and_verify(previous) {
            let directory = backup.keep();
            return Err(format!(
                "Nightly publication failed ({error}). Could not restore the previous feed ({rollback}). Saved a copy in {}.",
                directory.display()
            ).into());
        }
    }
    Err(error)
}

pub(super) fn run(root: &Path, stage: &Path, build: &Build, dry_run: bool) -> Result<()> {
    let current = remote(root, CHANNEL, false)?;
    if let Some(release) = &current {
        check_release(release, build)?;
    }
    let info = &build.info;
    let tag = tag_target(root, CHANNEL)?;
    if let Some(target) = &tag {
        if target.kind != "commit" || !release::hex(&target.sha, 40) {
            return Err("Invalid Nightly tag.".into());
        }
        git(
            root,
            &["merge-base", "--is-ancestor", &target.sha, &info.commit],
        )?;
    } else if current.is_some() {
        return Err("Nightly release has no matching tag.".into());
    }
    if dry_run {
        return Ok(());
    }
    check_clean(root)?;
    if main_commit(root)? != info.commit {
        return Err("main changed while signing. Build a new Nightly.".into());
    }
    let title = format!("Minarbot Nightly ({})", info.version);
    let flags = [
        "-R",
        REPOSITORY,
        "--prerelease",
        "--latest=false",
        "--target",
        &info.commit,
        "--title",
        &title,
        "--notes",
        &info.notes,
    ];
    if let Some(current) = current {
        let pending = build
            .archives
            .iter()
            .filter(|asset| !uploaded(&current, asset))
            .map(|asset| {
                (
                    asset,
                    current.assets.iter().any(|old| old.name == asset.name),
                )
            })
            .collect();
        upload_pending(root, CHANNEL, stage, pending)?;
        let ready = refresh(root, build)?;
        update_feeds(root, &ready, build)?;
        output(
            Command::new("gh")
                .current_dir(root)
                .args(["release", "edit", CHANNEL])
                .args(flags),
        )?;
    } else {
        output(
            Command::new("gh")
                .current_dir(root)
                .args(["release", "create", CHANNEL])
                .args(flags)
                .args(
                    build
                        .archives
                        .iter()
                        .chain(&build.feeds)
                        .map(|asset| &asset.path),
                ),
        )?;
    }
    if tag.is_some_and(|tag| tag.sha != info.commit) {
        gh(
            root,
            &[
                "api",
                "--method",
                "PATCH",
                &format!("repos/{REPOSITORY}/git/refs/tags/nightly"),
                "-f",
                &format!("sha={}", info.commit),
            ],
        )?;
    }
    let published = refresh(root, build)?;
    if !build.feeds.iter().all(|asset| uploaded(&published, asset))
        || tag_target(root, CHANNEL)?.is_none_or(|target| target.sha != info.commit)
    {
        return Err("Nightly feed or tag verification failed.".into());
    }
    Ok(())
}
