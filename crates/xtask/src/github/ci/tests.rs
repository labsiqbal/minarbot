//! The Stable draft check: what `--draft-ci --dry-run` accepts and refuses,
//! through the same command the release workflow runs.
use super::*;
use crate::github::fixtures;

const VERSION: &str = "1.2.0";
const NOTES: &str = "Stable notes.";
const ALL_DESKTOPS: &str =
    "linux-x86_64,linux-x86_64-deb,linux-aarch64,darwin-x86_64,darwin-aarch64,windows-x86_64";

struct Build {
    root: tempfile::TempDir,
    directory: tempfile::TempDir,
    info: Identity,
}

impl Build {
    /// The four runtimes of one Stable run, every Linux binary within GLIBC 2.35.
    fn new() -> Result<Self> {
        let root = fixtures::repository(VERSION)?;
        let info = release::ci_identity(
            root.path(),
            VERSION.into(),
            git(root.path(), &["rev-parse", "HEAD"])?,
            NOTES.into(),
        )?;
        let build = Self {
            root,
            directory: scratch("ci-build-")?,
            info,
        };
        for target in TARGETS {
            build.runtime(target, "GLIBC_2.35")?;
        }
        Ok(build)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn runtime(&self, target: &str, glibc: &str) -> Result<()> {
        let name = format!("minarbot-{VERSION}-{target}.tar.gz");
        fixtures::runtime(&self.path(&name), target, &self.info, glibc)
    }

    /// The unsigned bundles of `platforms`, as the desktop jobs upload them.
    fn desktops(&self, platforms: &[&str], glibc: &str) -> Result<()> {
        for platform in platforms {
            let name = desktop::bundle_name(VERSION, platform);
            let bytes = if *platform == desktop::DEB {
                let binary = fixtures::executable("linux-x86_64", glibc)?;
                crate::glibc::tests::deb(&[("./usr/bin/minarbot-desktop", &binary)])?
            } else {
                b"installer".to_vec()
            };
            fs::write(self.path(&name), bytes)?;
        }
        Ok(())
    }

    /// Runs `cargo xtask release --draft-ci <build> --dry-run` for a run that
    /// built every runtime and `desktops`.
    fn check(&self, desktops: &str) -> Result<()> {
        let args: Vec<String> = [
            "--draft-ci",
            &self.directory.path().display().to_string(),
            "--notes",
            NOTES,
            "--runtimes",
            &TARGETS.join(","),
            "--desktops",
            desktops,
            "--dry-run",
        ]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
        release::command(self.root.path(), &args, &[])
    }

    fn refused(&self, desktops: &str, message: &str) -> Result<()> {
        let error = self
            .check(desktops)
            .err()
            .ok_or_else(|| format!("Accepted a build that should fail with {message}."))?
            .to_string();
        assert!(error.contains(message), "{error}");
        Ok(())
    }
}

#[test]
fn accepts_four_runtimes_without_desktop_bundles() -> Result<()> {
    let build = Build::new()?;
    build.check("none")?;
    // The check writes nothing, not even the checksums it would upload.
    assert!(!build.path(CHECKSUMS).exists());
    Ok(())
}

#[test]
fn accepts_four_runtimes_with_every_desktop_bundle() -> Result<()> {
    let build = Build::new()?;
    let platforms: Vec<&str> = ALL_DESKTOPS.split(',').collect();
    build.desktops(&platforms, "GLIBC_2.31")?;
    build.check(ALL_DESKTOPS)?;
    // Bundles that the run was not asked for are not accepted silently.
    build.refused("none", "Unexpected CI build output")?;
    Ok(())
}

#[test]
fn refuses_a_missing_runtime() -> Result<()> {
    let build = Build::new()?;
    fs::remove_file(build.path(&format!("minarbot-{VERSION}-macos-x86_64.tar.gz")))?;
    build.refused("none", "missing minarbot-1.2.0-macos-x86_64.tar.gz")?;
    Ok(())
}

#[test]
fn refuses_an_unexpected_file() -> Result<()> {
    let build = Build::new()?;
    fs::write(build.path("notes.txt"), "stray")?;
    build.refused("none", "Unexpected CI build output notes.txt")?;
    Ok(())
}

#[test]
fn refuses_desktop_output_that_does_not_match_the_run() -> Result<()> {
    let build = Build::new()?;
    // Asked for the Linux x86_64 desktop, but its Debian package is missing.
    build.desktops(&["linux-x86_64"], "GLIBC_2.35")?;
    build.refused(
        "linux-x86_64,linux-x86_64-deb",
        "missing Minarbot-Tauri-1.2.0-linux-x86_64.deb",
    )?;
    // A feed made in CI: the bundle was signed somewhere it should not be.
    build.desktops(&[desktop::DEB], "GLIBC_2.35")?;
    let [_, _, feed] = desktop::tauri_names(VERSION, "linux-x86_64");
    fs::write(build.path(&feed), "{}")?;
    build.refused(
        "linux-x86_64,linux-x86_64-deb",
        "Unexpected CI build output tauri-latest-linux-x86_64.json",
    )?;
    fs::remove_file(build.path(&feed))?;
    build.check("linux-x86_64,linux-x86_64-deb")?;
    // The two Linux x86_64 bundles come from one build.
    build.refused("linux-x86_64", "both the AppImage and the Debian package")?;
    Ok(())
}

#[test]
fn refuses_linux_binaries_that_need_a_newer_glibc() -> Result<()> {
    let build = Build::new()?;
    build.runtime("linux-aarch64", "GLIBC_2.39")?;
    build.refused("none", "GLIBC_2.39")?;
    build.runtime("linux-aarch64", "GLIBC_2.35")?;
    build.desktops(&["linux-x86_64", desktop::DEB], "GLIBC_2.38")?;
    build.refused("linux-x86_64,linux-x86_64-deb", "GLIBC_2.38")?;
    Ok(())
}

#[test]
fn refuses_runtimes_from_another_commit_or_a_mismatched_version() -> Result<()> {
    let build = Build::new()?;
    let mut other = build.info.clone();
    other.commit = "a".repeat(40);
    other.id = format!("{VERSION}-aaaaaaaa");
    fixtures::runtime(
        &build.path(&format!("minarbot-{VERSION}-macos-aarch64.tar.gz")),
        "macos-aarch64",
        &other,
        "GLIBC_2.35",
    )?;
    build.refused("none", "was not built from")?;
    let relabelled = Build::new()?;
    fs::copy(
        relabelled.path(&format!("minarbot-{VERSION}-linux-aarch64.tar.gz")),
        relabelled.path(&format!("minarbot-{VERSION}-linux-x86_64.tar.gz")),
    )?;
    relabelled.refused("none", "Wrong executable for linux-x86_64")?;
    Ok(())
}

#[test]
fn a_stable_plan_names_every_runtime_and_whole_desktop_builds() -> Result<()> {
    let plan = Plan::parse(
        "macos-aarch64,linux-aarch64,macos-x86_64,linux-x86_64",
        "windows-x86_64,linux-x86_64-deb,linux-x86_64",
    )?;
    assert_eq!(
        plan.inputs(VERSION),
        [
            "minarbot-1.2.0-linux-x86_64.tar.gz",
            "minarbot-1.2.0-linux-aarch64.tar.gz",
            "minarbot-1.2.0-macos-x86_64.tar.gz",
            "minarbot-1.2.0-macos-aarch64.tar.gz",
            "Minarbot-Tauri-1.2.0-linux-x86_64.AppImage",
            "Minarbot-Tauri-1.2.0-linux-x86_64.deb",
            "Minarbot-Tauri-1.2.0-windows-x86_64.exe",
        ]
    );
    // Missing a runtime target is not a complete release build.
    assert!(Plan::parse("linux-x86_64,linux-aarch64,macos-aarch64", "none").is_err());
    assert!(Plan::parse(&TARGETS.join(","), "linux-x86_64,linux-x86_64").is_err());
    assert!(Plan::parse(&TARGETS.join(","), "android").is_err());
    assert!(Plan::parse(&format!("{},linux-x86_64", TARGETS.join(",")), "none").is_err());
    Ok(())
}

#[test]
fn checksums_record_the_plan_that_signing_reads_back() -> Result<()> {
    let build = Build::new()?;
    let plan = Plan::parse(&TARGETS.join(","), "none")?;
    let (_, summary) = verify_build(build.directory.path(), &build.info, &plan)?;
    let checksums = Checksums {
        identity: build.info.clone(),
        assets: summary,
        plan: plan.clone(),
        computer_image: Some(format!("sha256:{}", "b".repeat(64))),
    };
    let bytes = serde_json::to_vec(&checksums)?;
    let read: Checksums = serde_json::from_slice(&bytes)?;
    assert_eq!(read.plan.clone().checked()?, plan);
    assert!(read.identity == build.info);
    assert_eq!(serde_json::to_vec(&read)?, bytes);
    let value: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(value["runtimes"].as_array().map(Vec::len), Some(4));
    assert_eq!(value["desktops"], json!([]));
    Ok(())
}

#[test]
fn draft_options_are_explicit() -> Result<()> {
    let build = Build::new()?;
    let directory = build.directory.path().display().to_string();
    for args in [
        vec!["--draft-ci", &directory, "--notes", NOTES, "--dry-run"],
        vec![
            "--draft-ci",
            &directory,
            "--runtimes",
            "linux-x86_64",
            "--desktops",
            "none",
            "--no-github",
        ],
    ] {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        assert!(release::command(build.root.path(), &args, &[]).is_err());
    }
    Ok(())
}
