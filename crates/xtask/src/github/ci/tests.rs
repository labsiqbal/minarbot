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
        vec!["--dry-run", "--releases", &directory, "--skip-android"],
    ] {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        assert!(release::command(build.root.path(), &args, &[]).is_err());
    }
    Ok(())
}

/// Fixture for end-to-end `--sign-ci` tests using a local fake `gh` binary.
struct SignFixture {
    build: Build,
    state: tempfile::TempDir,
    gh: PathBuf,
    key_path: PathBuf,
    public_key: Vec<u8>,
}

impl SignFixture {
    fn new() -> Result<Self> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use ring::{
            rand::SystemRandom,
            signature::{Ed25519KeyPair, KeyPair},
        };

        let build = Build::new()?;
        let plan = Plan::parse(&TARGETS.join(","), "none")?;
        let (_, summary) = verify_build(build.directory.path(), &build.info, &plan)?;
        let checksums = Checksums {
            identity: build.info.clone(),
            assets: summary,
            plan,
            computer_image: None,
        };
        fs::write(build.path(CHECKSUMS), serde_json::to_vec(&checksums)?)?;

        let state = scratch("ci-sign-state-")?;
        let assets_dir = state.path().join("assets");
        fs::create_dir_all(&assets_dir)?;
        for entry in fs::read_dir(build.directory.path())? {
            let entry = entry?;
            fs::copy(entry.path(), assets_dir.join(entry.file_name()))?;
        }
        fs::write(state.path().join("commit"), &build.info.commit)?;
        fs::write(
            state.path().join("body.json"),
            serde_json::to_string(&build.info.notes)?,
        )?;

        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| "failed to generate fixture ed25519 key")?;
        let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
            .map_err(|_| "failed to parse fixture ed25519 key")?;
        let public_key = key_pair.public_key().as_ref().to_vec();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(pkcs8.as_ref())
        );
        let key_path = state.path().join("signing-ed25519.pem");
        durable(&key_path, pem.as_bytes(), 0o600)?;

        let gh = state.path().join("fake-gh");
        let script = format!(
            r#"#!/bin/sh
set -eu
STATE="{state}"
LOG="$STATE/gh.log"
echo "$*" >> "$LOG"
hash_file() {{
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}}
case "$1" in
  api)
    echo '[]'
    ;;
  release)
    sub="$2"
    shift 2
    case "$sub" in
      view)
        COMMIT=$(cat "$STATE/commit")
        BODY=$(cat "$STATE/body.json")
        printf '{{"isDraft":true,"targetCommitish":"%s","body":%s,"assets":[' "$COMMIT" "$BODY"
        first=1
        for f in "$STATE/assets/"*; do
          [ -f "$f" ] || continue
          name=$(basename "$f")
          digest=$(hash_file "$f")
          [ "$first" -eq 1 ] || printf ','
          first=0
          printf '{{"name":"%s","state":"uploaded","digest":"sha256:%s"}}' "$name" "$digest"
        done
        printf ']}}\n'
        ;;
      download)
        shift 3 # <tag> -R <repo>
        dir=""
        patterns=""
        while [ $# -gt 0 ]; do
          case "$1" in
            --dir) dir="$2"; shift 2 ;;
            --pattern) patterns="$patterns $2"; shift 2 ;;
            *) shift ;;
          esac
        done
        for p in $patterns; do
          cp -- "$STATE/assets/$p" "$dir/$p"
        done
        ;;
      upload)
        shift 3 # <tag> -R <repo>
        for f in "$@"; do
          cp -- "$f" "$STATE/assets/$(basename "$f")"
        done
        ;;
      delete-asset)
        shift 3 # <tag> -R <repo>
        rm -- "$STATE/assets/$1"
        ;;
      edit)
        while [ $# -gt 0 ]; do
          case "$1" in
            --notes-file) cp -- "$2" "$STATE/published-notes.md"; shift 2 ;;
            *) shift ;;
          esac
        done
        ;;
      *)
        echo "unexpected release subcommand: $sub" >&2
        exit 2
        ;;
    esac
    ;;
  *)
    echo "unexpected gh command: $1" >&2
    exit 2
    ;;
esac
"#,
            state = state.path().display()
        );
        durable(&gh, script.as_bytes(), 0o755)?;
        Ok(Self {
            build,
            state,
            gh,
            key_path,
            public_key,
        })
    }

    fn dummy_android_config(&self) -> android::SigningConfig {
        android::SigningConfig {
            keystore: self.state.path().join("minarbot.p12"),
            keystore_source: "fixture".into(),
            password_file: self.state.path().join("keystore.pass"),
            password_source: "fixture".into(),
        }
    }

    fn hooks(&self) -> SignHooks {
        SignHooks {
            gh: self.gh.clone(),
            sign_desktop: |_, _, _, _| Ok(()),
            check_android: |_| Ok(()),
            build_android: |_, out_dir, version, _| {
                let [apk, sha] = android::release_names(version);
                let bytes = b"fake-signed-arm64-apk";
                durable(&out_dir.join(&apk), bytes, 0o644)?;
                let hash = sha256(&out_dir.join(&apk))?;
                durable(
                    &out_dir.join(&sha),
                    format!("{hash}  {apk}\n").as_bytes(),
                    0o644,
                )?;
                Ok([apk, sha])
            },
        }
    }

    fn gh_log(&self) -> String {
        fs::read_to_string(self.state.path().join("gh.log")).unwrap_or_default()
    }

    fn commit_ahead(&self, filename: &str, message: &str) -> Result<String> {
        let root = self.build.root.path();
        fs::write(root.join(filename), message)?;
        git(root, &["add", filename])?;
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                message,
            ],
        )?;
        git(root, &["rev-parse", "HEAD"])
    }
}

#[test]
fn sign_ci_dry_run_shows_android_apk_and_skip_flag_without_uploading() -> Result<()> {
    let fixture = SignFixture::new()?;
    let lines = sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: Some(fixture.dummy_android_config()),
            dry_run: true,
        },
        fixture.hooks(),
    )?;
    let output = lines.join("\n");
    assert!(
        output.contains("Minarbot-1.2.0-android-arm64.apk"),
        "{output}"
    );
    assert!(
        output.contains("Minarbot-1.2.0-android-arm64.apk.sha256"),
        "{output}"
    );
    assert!(output.contains("would append ## Android"), "{output}");
    let log = fixture.gh_log();
    assert!(!log.contains("release upload"), "{log}");
    assert!(!log.contains("release edit"), "{log}");

    let skipped = sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: None,
            dry_run: true,
        },
        fixture.hooks(),
    )?;
    let skipped_out = skipped.join("\n");
    assert!(
        skipped_out.contains("Android APK: skipped (--skip-android)"),
        "{skipped_out}"
    );
    assert!(
        !skipped_out.contains("Minarbot-1.2.0-android-arm64.apk"),
        "{skipped_out}"
    );
    let log = fixture.gh_log();
    assert!(!log.contains("release upload"), "{log}");
    assert!(!log.contains("release edit"), "{log}");
    Ok(())
}

#[test]
fn sign_ci_uploads_apk_updates_notes_once_and_keeps_latest_json_unchanged() -> Result<()> {
    let fixture = SignFixture::new()?;
    sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: Some(fixture.dummy_android_config()),
            dry_run: false,
        },
        fixture.hooks(),
    )?;
    let assets = fixture.state.path().join("assets");
    assert!(assets.join("Minarbot-1.2.0-android-arm64.apk").is_file());
    assert!(assets
        .join("Minarbot-1.2.0-android-arm64.apk.sha256")
        .is_file());
    let latest: Value = serde_json::from_slice(&fs::read(assets.join("latest.json"))?)?;
    assert!(
        latest["assets"]
            .get("Minarbot-1.2.0-android-arm64.apk")
            .is_none(),
        "APK must not enter latest.json: {latest}"
    );
    let notes = fs::read_to_string(fixture.state.path().join("published-notes.md"))?;
    assert_eq!(notes.matches("## Android").count(), 1, "{notes}");
    assert!(
        notes.contains("https://github.com/labsiqbal/minarbot/releases/download/v1.2.0/Minarbot-1.2.0-android-arm64.apk"),
        "{notes}"
    );

    // Rerunning on a draft that already has the uploaded APK and .sha256
    // succeeds and keeps ## Android written once.
    sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: Some(fixture.dummy_android_config()),
            dry_run: false,
        },
        fixture.hooks(),
    )?;
    let notes_after_rerun = fs::read_to_string(fixture.state.path().join("published-notes.md"))?;
    assert_eq!(
        notes_after_rerun.matches("## Android").count(),
        1,
        "{notes_after_rerun}"
    );
    Ok(())
}

#[test]
fn sign_ci_fails_before_touching_github_when_android_keystore_is_missing() -> Result<()> {
    let fixture = SignFixture::new()?;
    let missing = android::SigningConfig {
        keystore: fixture.state.path().join("missing-minarbot.p12"),
        keystore_source: "from --android-keystore".into(),
        password_file: fixture.state.path().join("missing-keystore.pass"),
        password_source: "from --android-keystore-pass".into(),
    };
    let mut hooks = fixture.hooks();
    hooks.check_android = android::check_release_prerequisites;
    let error = sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: Some(missing),
            dry_run: false,
        },
        hooks,
    )
    .err()
    .ok_or("expected missing keystore error")?
    .to_string();
    assert!(
        error.contains("Android signing keystore not found"),
        "{error}"
    );
    assert!(error.contains("missing-minarbot.p12"), "{error}");
    assert!(
        fixture.gh_log().is_empty(),
        "gh must not be called when Android prerequisites fail: {}",
        fixture.gh_log()
    );
    Ok(())
}

#[test]
fn sign_ci_refuses_android_build_when_head_is_ahead_of_release_commit() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUILD_CALLED: AtomicBool = AtomicBool::new(false);
    BUILD_CALLED.store(false, Ordering::SeqCst);

    let fixture = SignFixture::new()?;
    let release_commit = fixture.build.info.commit.clone();
    let ahead_commit = fixture.commit_ahead("later.txt", "Post-release commit")?;
    assert_ne!(ahead_commit, release_commit);

    let mut hooks = fixture.hooks();
    hooks.build_android = |_, _, _, _| {
        BUILD_CALLED.store(true, Ordering::SeqCst);
        Err("build_android must not run when HEAD differs from the release commit".into())
    };
    let error = sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: Some(fixture.dummy_android_config()),
            dry_run: false,
        },
        hooks,
    )
    .err()
    .ok_or("expected HEAD mismatch error")?
    .to_string();
    assert!(error.contains(&ahead_commit), "{error}");
    assert!(error.contains(&release_commit), "{error}");
    assert!(error.contains("v1.2.0"), "{error}");
    assert!(error.contains("--skip-android"), "{error}");
    assert!(
        !BUILD_CALLED.load(Ordering::SeqCst),
        "Android build hook must not run when HEAD differs from the release commit"
    );
    let log = fixture.gh_log();
    assert!(!log.contains("release download"), "{log}");
    assert!(!log.contains("release upload"), "{log}");
    assert!(!log.contains("release edit"), "{log}");

    // Checking out the release commit lets the Android build and upload succeed.
    git(
        fixture.build.root.path(),
        &["checkout", "-q", "--detach", &release_commit],
    )?;
    sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: Some(fixture.dummy_android_config()),
            dry_run: false,
        },
        fixture.hooks(),
    )?;
    assert!(fixture
        .state
        .path()
        .join("assets/Minarbot-1.2.0-android-arm64.apk")
        .is_file());
    Ok(())
}

#[test]
fn sign_ci_skip_android_allows_head_ahead_of_release_commit() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUILD_CALLED: AtomicBool = AtomicBool::new(false);
    BUILD_CALLED.store(false, Ordering::SeqCst);

    let fixture = SignFixture::new()?;
    let release_commit = fixture.build.info.commit.clone();
    let ahead_commit = fixture.commit_ahead("later.txt", "Post-release commit")?;
    assert_ne!(ahead_commit, release_commit);

    let mut hooks = fixture.hooks();
    hooks.build_android = |_, _, _, _| {
        BUILD_CALLED.store(true, Ordering::SeqCst);
        Err("build_android must not run with --skip-android".into())
    };
    sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: None,
            dry_run: false,
        },
        hooks,
    )?;
    assert!(
        !BUILD_CALLED.load(Ordering::SeqCst),
        "Android build hook must not run with --skip-android"
    );
    let assets = fixture.state.path().join("assets");
    assert!(assets.join("latest.json").is_file());
    assert!(!assets.join("Minarbot-1.2.0-android-arm64.apk").exists());
    Ok(())
}

#[test]
fn sign_ci_skip_android_refuses_draft_with_existing_android_assets() -> Result<()> {
    let fixture = SignFixture::new()?;
    // Simulate an earlier --sign-ci run that uploaded the APK assets to the
    // draft before being interrupted.
    sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: Some(fixture.dummy_android_config()),
            dry_run: false,
        },
        fixture.hooks(),
    )?;
    fs::remove_file(fixture.state.path().join("gh.log"))?;

    let error = sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: None,
            dry_run: false,
        },
        fixture.hooks(),
    )
    .err()
    .ok_or("expected error when skipping Android on a draft with APK assets")?
    .to_string();
    assert!(
        !error.contains("is missing CI assets or has unexpected assets"),
        "{error}"
    );
    assert!(
        error.contains("Draft v1.2.0 holds Android assets from an earlier run"),
        "{error}"
    );
    assert!(
        error.contains("Minarbot-1.2.0-android-arm64.apk"),
        "{error}"
    );
    assert!(
        error.contains("Minarbot-1.2.0-android-arm64.apk.sha256"),
        "{error}"
    );
    assert!(error.contains("Rerun without --skip-android"), "{error}");
    assert!(
        error.contains("delete those assets from the draft"),
        "{error}"
    );
    let log = fixture.gh_log();
    assert!(!log.contains("release upload"), "{log}");
    assert!(!log.contains("release edit"), "{log}");

    // Deleting those two assets from the draft lets --skip-android proceed.
    let assets = fixture.state.path().join("assets");
    fs::remove_file(assets.join("Minarbot-1.2.0-android-arm64.apk"))?;
    fs::remove_file(assets.join("Minarbot-1.2.0-android-arm64.apk.sha256"))?;
    sign_ci_report(
        fixture.build.root.path(),
        SignCiOptions {
            version: VERSION,
            issues: &[],
            key: &fixture.key_path,
            public_key: &fixture.public_key,
            android: None,
            dry_run: false,
        },
        fixture.hooks(),
    )?;
    Ok(())
}
