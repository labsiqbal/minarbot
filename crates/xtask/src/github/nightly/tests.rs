use super::*;
use crate::github::fixtures::executable;
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::signature::{self, Ed25519KeyPair, KeyPair};

const VERSION: &str = "0.33.3-nightly.20261212.74";

struct Fixture {
    root: tempfile::TempDir,
    directory: tempfile::TempDir,
    info: Identity,
    public: Vec<u8>,
    signer: Signer,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = scratch("nightly-git-")?;
        let directory = scratch("nightly-build-")?;
        let repo = root.path();
        fs::create_dir(repo.join("app"))?;
        fs::write(repo.join("app/package.json"), br#"{"version":"0.33.3"}"#)?;
        git(repo, &["init", "-q"])?;
        git(repo, &["add", "app/package.json"])?;
        git(
            repo,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "Test",
            ],
        )?;
        let info = release::ci_identity(
            repo,
            VERSION.into(),
            git(repo, &["rev-parse", "HEAD"])?,
            "Try Nightly.".into(),
        )?;
        let key = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .map_err(|_| "Cannot generate test key.")?;
        let public = Ed25519KeyPair::from_pkcs8(key.as_ref())
            .map_err(|_| "Invalid test key.")?
            .public_key()
            .as_ref()
            .to_vec();
        let path = repo.join("test.pem");
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(key.as_ref())
        );
        durable(&path, pem.as_bytes(), 0o600)?;
        let signer = Signer::read(&path, &public)?;
        let fixture = Self {
            root,
            directory,
            info,
            public,
            signer,
        };
        for target in platforms().0 {
            fixture.package(target, &fixture.info, false)?;
        }
        Ok(fixture)
    }

    fn path(&self, target: &str) -> PathBuf {
        self.directory
            .path()
            .join(format!("minarbot-{VERSION}-{target}.tar.gz"))
    }

    fn package(&self, target: &str, info: &Identity, corrupt: bool) -> Result<()> {
        let scratch = scratch("nightly-runtime-")?;
        let stage = scratch.path();
        fs::create_dir(stage.join("bin"))?;
        let header = executable(target, "GLIBC_2.17")?;
        for binary in ["minarbot-server", "minarbot-launcher"] {
            durable(&stage.join("bin").join(binary), &header, 0o755)?;
        }
        fs::write(
            stage.join("package.json"),
            json!({"version":info.version}).to_string(),
        )?;
        let release = release::ci_metadata(info.clone(), files::manifest(stage)?)?;
        fs::write(stage.join("release.json"), serde_json::to_vec(&release)?)?;
        if corrupt {
            fs::write(
                stage.join("package.json"),
                json!({"version":info.version,"extra":true}).to_string(),
            )?;
        }
        archive(stage, &self.path(target))
    }

    fn build(&self, stage: &Path) -> Result<Build> {
        prepare(
            self.root.path(),
            self.directory.path(),
            stage,
            &self.info.commit,
            &self.signer,
            desktop::fixture_sign,
        )
    }
}

#[test]
fn signs_a_complete_nightly_with_the_installers_primary_archive_and_platform_digests() -> Result<()>
{
    let fixture = Fixture::new()?;
    let stage = scratch("nightly-sign-")?;
    let build = fixture.build(stage.path())?;
    let bytes = fs::read(stage.path().join(FEED[0]))?;
    let signature = STANDARD.decode(fs::read(stage.path().join(FEED[1]))?)?;
    signature::UnparsedPublicKey::new(&signature::ED25519, &fixture.public)
        .verify(&bytes, &signature)
        .map_err(|_| "Invalid Nightly signature.")?;
    let manifest: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(manifest["version"], VERSION);
    assert_eq!(manifest["commit"], fixture.info.commit);
    assert_eq!(manifest["id"], fixture.info.id);
    assert_eq!(manifest["created"], fixture.info.created);
    assert_eq!(manifest["notes"], fixture.info.notes);
    assert_eq!(
        manifest["archive"],
        format!("minarbot-{VERSION}-linux-x86_64.tar.gz")
    );
    assert_eq!(manifest["sha256"], build.archives[0].hash);
    assert_eq!(
        manifest["size"],
        fs::metadata(&build.archives[0].path)?.len()
    );
    assert_eq!(build.archives.len(), 3);
    assert_eq!(build.feeds.len(), 2);
    let assets = manifest["assets"].as_object().ok_or("Missing assets.")?;
    assert_eq!(assets.len(), 3);
    assert!(!assets
        .keys()
        .any(|name| name.ends_with("-macos-x86_64.tar.gz")));
    for asset in &build.archives {
        assert_eq!(manifest["assets"][&asset.name]["sha256"], asset.hash);
        assert_eq!(
            manifest["assets"][&asset.name]["size"],
            fs::metadata(&asset.path)?.len()
        );
    }
    assert!(!fixture.directory.path().join(FEED[0]).exists());
    assert!(!stage.path().join("latest.json").exists());
    Ok(())
}

#[test]
fn refuses_missing_mixed_relabelled_and_corrupt_runtimes_before_signing() -> Result<()> {
    let fixture = Fixture::new()?;
    let fails = |message: &str| -> Result<()> {
        let stage = scratch("nightly-invalid-")?;
        let error = fixture
            .build(stage.path())
            .err()
            .ok_or("Unexpected signature.")?
            .to_string();
        assert!(error.contains(message), "{error}");
        assert!(!stage.path().join(FEED[0]).exists());
        assert!(!stage.path().join(FEED[1]).exists());
        Ok(())
    };
    let (targets, _) = platforms();
    let target = targets[2];
    assert_eq!(target, "macos-aarch64");
    let path = fixture.path(target);
    fs::remove_file(&path)?;
    fails("linux-x86_64, linux-aarch64, macos-aarch64 Nightly runtimes")?;
    fs::copy(fixture.path(targets[1]), &path)?;
    fails("Wrong executable")?;
    fixture.package(target, &fixture.info, true)?;
    fails("file manifest")?;
    let mut different = fixture.info.clone();
    different.commit = "a".repeat(40);
    different.id = format!("{VERSION}-aaaaaaaa");
    fixture.package(target, &different, false)?;
    fails("does not match")?;
    fixture.package(target, &fixture.info, false)?;
    fixture.package("macos-x86_64", &fixture.info, false)?;
    fails("Only Stable builds the Intel Mac")?;
    fs::remove_file(fixture.path("macos-x86_64"))?;
    fs::write(
        fixture
            .directory
            .path()
            .join("tauri-latest-linux-x86_64.json"),
        b"{}",
    )?;
    fails("complete desktop")?;
    Ok(())
}

#[test]
fn accepts_only_dated_nightly_runtime_names() -> Result<()> {
    let name = |version: &str| format!("minarbot-{version}-linux-x86_64.tar.gz");
    assert_eq!(version_from_name(&name(VERSION)), Some(VERSION));
    for invalid in [
        "0.33.3",
        "0.33.3-nightly.20260230.2",
        "0.33.3-nightly.20261212.0",
        "0.33.3-nightly.20261212.3.rc1",
        "0.33.3-rc.3-nightly.20261212.2",
    ] {
        assert_eq!(version_from_name(&name(invalid)), None);
    }
    Ok(())
}

#[test]
fn rejects_nightly_flags_that_could_skip_checks_or_publish_stable() -> Result<()> {
    for flag in ["--no-github", "--allow-dirty", "--desktop", "--local-gates"] {
        let args = ["--sign-nightly".to_owned(), ".".to_owned(), flag.to_owned()];
        assert!(release::command(Path::new("."), &args, &[])
            .is_err_and(|err| err.to_string().contains("Incompatible CI release options")));
    }
    Ok(())
}

#[test]
fn failed_feed_replacement_restores_both_previous_files() -> Result<()> {
    let old = scratch("nightly-old-")?;
    let new = scratch("nightly-new-")?;
    let pair = |dir: &Path, contents: &str| -> Result<Vec<Asset>> {
        FEED.iter()
            .map(|name| {
                let path = dir.join(name);
                fs::write(&path, format!("{contents}-{name}"))?;
                Asset::read(path)
            })
            .collect()
    };
    let previous = pair(old.path(), "old")?;
    let next = pair(new.path(), "new")?;
    let mut remote = BTreeMap::new();
    let mut attempts = 0;
    let result = publish::switch_feeds(&next, &previous, old, |files| {
        attempts += 1;
        for file in files {
            remote.insert(file.name.clone(), fs::read_to_string(&file.path)?);
            if attempts == 1 {
                return Err("Interrupted upload.".into());
            }
        }
        Ok(())
    });
    let error = result.err().ok_or("Partial upload was accepted.")?;
    assert_eq!(error.to_string(), "Interrupted upload.");
    assert_eq!(attempts, 2);
    assert_eq!(remote[FEED[0]], "old-nightly.json");
    assert_eq!(remote[FEED[1]], "old-nightly.json.sig");
    let recovery = private_stage("recovery-", new.path())?;
    let saved = pair(recovery.path(), "recover")?;
    let result = publish::switch_feeds(&next, &saved, recovery, |_| Err("Offline.".into()));
    assert!(result.is_err_and(|e| e.to_string().contains("Could not restore")));
    for file in saved {
        assert!(file.path.is_file());
    }
    Ok(())
}

#[test]
fn refuses_downgrades_and_conflicts_but_accepts_identical_retries() -> Result<()> {
    let fixture = Fixture::new()?;
    let stage = scratch("nightly-check-")?;
    let build = fixture.build(stage.path())?;
    let mut release: Release = serde_json::from_value(json!({
        "assets":[{"name":build.archives[0].name,"digest":format!("sha256:{}",build.archives[0].hash),"state":"uploaded"}],
        "isDraft":false,"isPrerelease":true,"targetCommitish":build.info.commit,"body":""
    }))?;
    publish::check_release(&release, &build)?;
    release.is_prerelease = false;
    assert!(publish::check_release(&release, &build).is_err());
    release.is_prerelease = true;
    release.assets[0].digest = None;
    assert!(publish::check_release(&release, &build).is_err());
    release.assets[0].name = "minarbot-0.33.3-nightly.20261212.100-linux-x86_64.tar.gz".into();
    assert!(publish::check_release(&release, &build).is_err());
    release.assets[0].name = "minarbot-0.33.3-nightly.20261212.9-linux-x86_64.tar.gz".into();
    publish::check_release(&release, &build)?;
    Ok(())
}

#[test]
fn accepts_direct_workflow_downloads_without_merging_duplicate_filenames() -> Result<()> {
    let fixture = Fixture::new()?;
    let dir = fixture.directory.path();
    for target in platforms().0 {
        let part = dir.join(format!("runtime-{target}"));
        fs::create_dir(&part)?;
        let source = fixture.path(target);
        fs::rename(
            &source,
            part.join(source.file_name().ok_or("Missing filename.")?),
        )?;
    }
    let stage = scratch("nightly-gh-")?;
    let build = fixture.build(stage.path())?;
    assert_eq!(build.archives.len(), 3);
    fs::copy(&build.archives[0].path, fixture.path("linux-x86_64"))?;
    assert!(artifacts(dir).is_err_and(|e| e.to_string().contains("duplicate")));
    Ok(())
}

#[test]
fn signs_ci_desktop_bundles_here_and_keeps_their_feeds_separate() -> Result<()> {
    let fixture = Fixture::new()?;
    let dir = fixture.directory.path();
    let bundle = |platform: &str| -> Result<()> {
        let bytes = if platform == desktop::DEB {
            let binary = executable("linux-x86_64", "GLIBC_2.35")?;
            crate::glibc::tests::deb(&[("./usr/bin/minarbot-desktop", &binary)])?
        } else {
            b"installer".to_vec()
        };
        fs::write(dir.join(desktop::bundle_name(VERSION, platform)), bytes)?;
        Ok(())
    };
    let (targets, platforms) = platforms();
    assert!(!platforms.contains(&"darwin-x86_64"));
    for platform in &platforms {
        bundle(platform)?;
    }
    let stage = scratch("nightly-desktop-")?;
    let build = fixture.build(stage.path())?;
    assert_eq!(build.archives.len(), targets.len() + platforms.len() * 2);
    assert_eq!(build.feeds.len(), FEED.len() + platforms.len());
    assert!(build.archives.iter().all(|a| a.name.contains(VERSION)));
    for platform in &platforms {
        desktop::verify_feed(stage.path(), VERSION, platform)?;
    }
    bundle("darwin-x86_64")?;
    let intel = scratch("intel-desktop-")?;
    assert!(fixture.build(intel.path()).is_err());
    fs::remove_file(dir.join(desktop::bundle_name(VERSION, "darwin-x86_64")))?;
    // A feed from CI means the bundle was not built for local signing.
    let [_, _, feed] = desktop::tauri_names(VERSION, platforms[0]);
    fs::write(dir.join(feed), "{}")?;
    let bad = scratch("invalid-desktop-")?;
    assert!(fixture.build(bad.path()).is_err());
    assert!(!bad.path().join(FEED[0]).exists());
    Ok(())
}

#[test]
fn refuses_a_linux_runtime_built_on_a_newer_glibc() -> Result<()> {
    let fixture = Fixture::new()?;
    let scratch_dir = scratch("nightly-glibc-")?;
    let stage = scratch_dir.path();
    fs::create_dir(stage.join("bin"))?;
    for binary in ["minarbot-server", "minarbot-launcher"] {
        durable(
            &stage.join("bin").join(binary),
            &executable("linux-aarch64", "GLIBC_2.39")?,
            0o755,
        )?;
    }
    fs::write(
        stage.join("package.json"),
        json!({"version": VERSION}).to_string(),
    )?;
    let release = release::ci_metadata(fixture.info.clone(), files::manifest(stage)?)?;
    fs::write(stage.join("release.json"), serde_json::to_vec(&release)?)?;
    archive(stage, &fixture.path("linux-aarch64"))?;
    let signed = scratch("nightly-glibc-sign-")?;
    let error = fixture
        .build(signed.path())
        .err()
        .ok_or("A runtime needing GLIBC 2.39 was signed.")?
        .to_string();
    assert!(error.contains("GLIBC_2.39"), "{error}");
    assert!(!signed.path().join(FEED[0]).exists());
    Ok(())
}
