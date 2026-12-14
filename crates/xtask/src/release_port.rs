//! Release builder cases: verified immutable files before feed metadata,
//! the dirty-tree guard, desktop packaging, the CI verdict and shipped
//! license notices.

use super::{release, Result};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("updates-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `nativeReleaseFixture`: the launcher contract fixture as `bin/minarbot-server`.
fn native(directory: &Path, version: &str) -> Result<()> {
    fs::create_dir_all(directory.join("bin"))?;
    let binary = directory.join("bin/minarbot-server");
    let status = Command::new("rustc")
        .arg(repository().join("crates/minarbot-launcher/tests/fixtures/contract.rs"))
        .args(["-O", "-o"])
        .arg(&binary)
        .env("MINARBOT_FIXTURE_VERSION", version)
        .env("MINARBOT_FIXTURE_MODE", "healthy")
        .status()?;
    if !status.success() {
        return Err("rustc contract fixture failed".into());
    }
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Minimal release source for `version`: a built client page, the version
/// manifest and native binaries.
fn fixture(source: &Path, version: &str) -> Result<()> {
    fs::create_dir_all(source.join("dist/_leptos"))?;
    fs::write(
        source.join("dist/_leptos/app.html"),
        "<title>Minarbot fixture</title>",
    )?;
    fs::write(
        source.join("package.json"),
        json!({"name": "fixture", "version": version}).to_string(),
    )?;
    native(source, version)
}

fn git(directory: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("git")
        .current_dir(directory)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        return Err(format!("git {args:?} failed").into());
    }
    Ok(())
}

fn commit_repository(directory: &Path) -> Result<()> {
    git(directory, &["init"])?;
    git(
        directory,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "Fixture",
        ],
    )
}

fn build(options: Value) -> Result<release::Info> {
    release::fixture_build(&repository(), options)
}

fn latest(releases: &Path) -> Result<Option<String>> {
    let path = releases.join("feed/latest.json");
    if !path.is_file() {
        return Ok(None);
    }
    let value = release::fixture_parse(serde_json::from_slice(&fs::read(path)?)?)?;
    Ok(Some(value.id))
}

fn err_text<T>(result: Result<T>) -> Result<String> {
    match result {
        Ok(_) => Err("expected an error".into()),
        Err(error) => Ok(error.to_string()),
    }
}

#[test]
fn release_builder_publishes_verified_immutable_files_before_feed_metadata_and_refuses_dirty_trees(
) -> Result<()> {
    let dir = Scratch::new()?;
    let source = dir.0.join("source");
    let releases = dir.0.join("releases");
    fixture(&source, "1.0.0")?;
    fs::write(source.join(".env"), "NEVER_COPY_SECRET")?;
    let options = |extra: Value| {
        let mut base = json!({"source": source, "releases": releases, "build": false,
            "install": false, "allowDirty": true, "notes": "Native check"});
        if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
            base.retain(|_, value| !value.is_null());
        }
        base
    };
    let info = build(options(json!({})))?;
    if release::verify(&releases, &info.id)?.version != "1.0.0" {
        return Err("verified version".into());
    }
    if latest(&releases)?.as_deref() != Some(info.id.as_str()) {
        return Err("feed does not point at the new release".into());
    }
    if releases.join(&info.id).join(".env").exists() {
        return Err(".env was copied into the release".into());
    }
    if !info.files.contains_key("bin/minarbot-server") {
        return Err("native server missing from the manifest".into());
    }
    if info.files.contains_key("release.json") {
        return Err("release.json is listed in its own manifest".into());
    }
    let written = [
        releases.join(&info.id).join("release.json"),
        releases.join("feed/latest.json"),
    ];
    for path in &written {
        let value: Value = serde_json::from_slice(&fs::read(path)?)?;
        if value.get("node").is_some() {
            return Err(format!("{} still names a Node runtime", path.display()).into());
        }
    }
    // Releases built before Rust replaced Node carry "node"; they still verify.
    let mut legacy: Value = serde_json::from_slice(&fs::read(&written[0])?)?;
    legacy["node"] = json!("rust");
    fs::write(&written[0], legacy.to_string())?;
    if release::verify(&releases, &info.id)?.id != info.id {
        return Err("a release written with \"node\" no longer verifies".into());
    }
    let repository = dir.0.join("dirty-repository");
    fs::create_dir_all(&repository)?;
    commit_repository(&repository)?;
    fs::write(repository.join("dirty"), "fixture")?;
    let dirty = err_text(build(options(
        json!({"repository": repository, "allowDirty": null, "notes": null}),
    )))?;
    if !dirty.contains("dirty") {
        return Err(format!("dirty tree error: {dirty}").into());
    }
    let again = err_text(build(options(json!({"notes": null}))))?;
    if !again.contains("already exists") {
        return Err(format!("duplicate release error: {again}").into());
    }
    if latest(&releases)?.as_deref() != Some(info.id.as_str()) {
        return Err("refused builds moved the feed".into());
    }
    fixture(&source, "1.0.1")?;
    symlink("index.html", source.join("dist/unsafe"))?;
    let unsafe_file = err_text(build(options(json!({"notes": null}))))?;
    if !unsafe_file.to_lowercase().contains("unsupported") {
        return Err(format!("symlink error: {unsafe_file}").into());
    }
    if latest(&releases)?.as_deref() != Some(info.id.as_str()) {
        return Err("unsupported file moved the feed".into());
    }
    // Tutorial videos play from the site: only their posters ship.
    fs::remove_file(source.join("dist/unsafe"))?;
    fs::create_dir_all(source.join("dist/videos"))?;
    fs::write(source.join("dist/videos/tour.jpg"), "poster")?;
    fs::write(source.join("dist/videos/tour.mp4"), "video")?;
    let video = err_text(build(options(json!({"notes": null}))))?;
    if !video.contains("tour.mp4") {
        return Err(format!("video error: {video}").into());
    }
    for entry in fs::read_dir(&releases)? {
        if entry?
            .file_name()
            .to_string_lossy()
            .starts_with(".staging-")
        {
            return Err("staging directory left behind".into());
        }
    }
    fs::write(
        releases.join(&info.id).join("bin/minarbot-server"),
        "tampered",
    )?;
    let tampered = err_text(release::verify(&releases, &info.id))?;
    if !tampered.contains("SHA-256") {
        return Err(format!("tampered release error: {tampered}").into());
    }
    Ok(())
}

#[test]
fn desktop_build_follows_dirty_guard_and_packages_release_version_without_changing_tracked_desktop_version(
) -> Result<()> {
    let dir = Scratch::new()?;
    let root = &dir.0.join("repo");
    for folder in ["app", "scripts", "desktop/tauri"] {
        fs::create_dir_all(root.join(folder))?;
    }
    for name in ["install-machine.sh", "uninstall-machine.sh"] {
        fs::copy(
            repository().join("scripts").join(name),
            root.join("scripts").join(name),
        )?;
    }
    let config = "desktop/tauri/tauri.conf.json";
    let mut desktop: Value = serde_json::from_slice(&fs::read(repository().join(config))?)?;
    let app = json!({"name": "release-fixture", "version": "1.0.1"});
    fs::write(root.join("app/package.json"), app.to_string())?;
    native(&root.join("app"), "1.0.1")?;
    fs::create_dir_all(root.join("app/dist/_leptos"))?;
    fs::write(root.join("app/dist/_leptos/app.html"), "fixture")?;
    desktop["version"] = json!("1.0.0");
    fs::write(root.join(config), desktop.to_string())?;
    git(root, &["init"])?;
    git(root, &["add", "."])?;
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-m",
            "Fixture",
        ],
    )?;
    let releases = dir.0.join("releases");
    let args: Vec<String> = [
        "--desktop",
        "--no-github",
        "--notes",
        "Fixture",
        "--signing-key",
        "unused.pem",
        "--releases",
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .chain([releases.to_string_lossy().into_owned()])
    .collect();
    fs::write(root.join("dirty"), "uncommitted")?;
    let dirty = err_text(release::command_with_desktop(
        root,
        &args,
        &minarbot_launcher::RELEASE_PUBLIC_KEY,
        desktop_fixture,
    ))?;
    if !dirty.contains("dirty worktree") {
        return Err(format!("dirty desktop release: {dirty}").into());
    }
    if releases.exists() {
        return Err("dirty desktop release wrote releases".into());
    }
    fs::remove_file(root.join("dirty"))?;
    release::command_with_desktop(
        root,
        &args,
        &minarbot_launcher::RELEASE_PUBLIC_KEY,
        desktop_fixture,
    )?;
    let id = latest(&releases)?.ok_or("no latest release")?;
    let info = release::verify(&releases, &id)?;
    if info.version != "1.0.1" {
        return Err(format!("release version {}", info.version).into());
    }
    let directory = releases.join(".github").join(&info.id);
    let ready: release::Ready = serde_json::from_slice(&fs::read(directory.join("ready.json"))?)?;
    let platform = format!("linux-{}", std::env::consts::ARCH);
    for target in super::desktop::bundle_platforms(&platform) {
        let [_, installer, _] = super::desktop::tauri_names("1.0.1", target);
        assert_eq!(fs::read_to_string(directory.join(installer))?, "1.0.1");
        super::desktop::verify_feed(&directory, "1.0.1", target)?;
    }
    assert_eq!(
        ready.release,
        super::sha256(&releases.join(&info.id).join("release.json"))?
    );
    let older = json!({
        "release": ready.release, "desktop": ["old-image", "old-feed"], "tauri": {}
    });
    assert!(serde_json::from_value::<release::Ready>(older).is_err());
    assert_eq!(
        ready
            .tauri
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        super::desktop::release_names("1.0.1", &platform)
            .into_iter()
            .collect()
    );
    for (name, hash) in ready.tauri {
        assert_eq!(hash, super::sha256(&directory.join(name))?);
    }
    let tracked: Value = serde_json::from_slice(&fs::read(root.join(config))?)?;
    if tracked["version"] != "1.0.0" {
        return Err(format!("tracked desktop version changed: {}", tracked["version"]).into());
    }
    Ok(())
}

fn desktop_fixture(
    _: &Path,
    runtime: &Path,
    output: &Path,
    version: &str,
    dry: bool,
) -> Result<Vec<String>> {
    assert!(!dry);
    assert!(fs::metadata(runtime)?.len() > 0);
    let platform = format!("linux-{}", std::env::consts::ARCH);
    for platform in super::desktop::bundle_platforms(&platform) {
        let [signature, artifact, feed] = super::desktop::tauri_names(version, platform);
        fs::write(output.join(signature), "fixture signature")?;
        fs::write(output.join(&artifact), version)?;
        fs::write(
            output.join(feed),
            json!({
                "version": version,
                "url": format!("https://github.com/labsiqbal/minarbot/releases/download/v{version}/{artifact}"),
                "signature": "fixture signature",
            })
            .to_string(),
        )?;
    }
    Ok(super::desktop::release_names(version, &platform))
}

#[test]
fn ci_release_metadata_lists_identity_and_files_without_a_node_runtime() -> Result<()> {
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let identity = release::Identity {
        version: "1.0.0".into(),
        id: "1.0.0-01234567".into(),
        commit: commit.into(),
        notes: "CI fixture".into(),
        created: "2026-12-01T09:00:00.000Z".into(),
    };
    let files = [("bin/minarbot-server".to_owned(), "a".repeat(64))].into();
    let value = release::ci_metadata(identity, files)?;
    let keys = value
        .as_object()
        .ok_or("CI metadata is not an object")?
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    if keys != ["version", "id", "commit", "notes", "created", "files"] {
        return Err(format!("CI metadata keys: {keys:?}").into());
    }
    Ok(())
}

#[test]
fn ci_verdict_trusts_only_a_finished_green_ci_job() -> Result<()> {
    let commit = "c".repeat(40);
    let check = |name: &str, status: &str, conclusion: Value| json!({"name": name, "status": status, "conclusion": conclusion});
    let verdict = |runs: Vec<Value>| release::ci_verdict(&json!({"check_runs": runs}), &commit);
    verdict(vec![
        check("linux", "completed", json!("success")),
        check("Dependabot", "completed", json!("skipped")),
    ])?;
    for (runs, expected) in [
        (vec![], "has not passed"),
        (
            vec![check("other", "completed", json!("success"))],
            "has not passed",
        ),
        (
            vec![check("linux", "completed", json!("failure"))],
            "ended failure",
        ),
        (
            vec![check("linux", "in_progress", Value::Null)],
            "still running",
        ),
        (
            vec![
                check("linux", "completed", json!("success")),
                check("release", "completed", json!("cancelled")),
            ],
            "ended cancelled",
        ),
    ] {
        let error = err_text(verdict(runs))?;
        if !error.contains(expected) || !error.contains("--local-gates") {
            return Err(format!("expected {expected}: {error}").into());
        }
    }
    Ok(())
}

/// A repository whose release ships fixture binaries and adapted code: a
/// manifest naming notices beside it and from the root, and a ported crate
/// that keeps its upstream license without a manifest.
fn notice_repository(root: &Path) -> Result<()> {
    let files = [
        ("Cargo.toml", "[workspace]\n".to_owned()),
        ("app/package.json", json!({"version": "1.0.0"}).to_string()),
        (
            "app/adapted.provenance.json",
            json!({
                "license": "MIT; notice in adapted.LICENSE",
                "entries": [{"notice": "app/third-party/NOTICE: upstream LICENSE"}],
            })
            .to_string(),
        ),
        ("app/adapted.LICENSE", "Adapted MIT notice\n".to_owned()),
        ("app/third-party/NOTICE", "Upstream MIT notice\n".to_owned()),
        (
            "crates/ported/LICENSE-upstream",
            "Ported crate notice\n".to_owned(),
        ),
    ];
    for (path, text) in files {
        fs::create_dir_all(root.join(path).parent().ok_or("fixture path")?)?;
        fs::write(root.join(path), text)?;
    }
    let binaries = root.join("target/release");
    native(&binaries, "1.0.0")?;
    for name in ["minarbot-server", "minarbot-launcher"] {
        fs::copy(binaries.join("bin/minarbot-server"), binaries.join(name))?;
    }
    git(root, &["init"])?;
    git(root, &["add", "Cargo.toml", "app", "crates"])?;
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-m",
            "Fixture",
        ],
    )
}

#[test]
fn release_ships_the_notice_of_every_provenance_record_beside_the_binaries() -> Result<()> {
    let dir = Scratch::new()?;
    let root = dir.0.join("repo");
    notice_repository(&root)?;
    let build_into = |releases: &str| {
        build(json!({"repository": root, "releases": dir.0.join(releases),
            "build": false, "allowDirty": true, "notes": "Notices"}))
    };
    let info = build_into("releases")?;
    let release = dir.0.join("releases").join(&info.id);
    for path in [
        "app/adapted.provenance.json",
        "app/adapted.LICENSE",
        "app/third-party/NOTICE",
        "crates/ported/LICENSE-upstream",
    ] {
        let shipped = format!("notices/{path}");
        if fs::read(release.join(&shipped)).ok() != Some(fs::read(root.join(path))?) {
            return Err(format!("release lacks {path} as {shipped}").into());
        }
        if !info.files.contains_key(&shipped) {
            return Err(format!("release.json does not list {shipped}").into());
        }
    }
    fs::remove_file(root.join("app/adapted.LICENSE"))?;
    let missing = err_text(build_into("without-notice"))?;
    if !missing.contains("app/adapted.provenance.json: notice adapted.LICENSE does not exist") {
        return Err(format!("release without its notice: {missing}").into());
    }
    if dir.0.join("without-notice").join(&info.id).exists() {
        return Err("release without its notice was published".into());
    }
    Ok(())
}

/// The shell script of the release workflow step that starts with `marker`.
fn workflow_script(marker: &str) -> Result<String> {
    let workflow = fs::read_to_string(repository().join(".github/workflows/release.yml"))?;
    let (_, step) = workflow
        .split_once(marker)
        .ok_or_else(|| format!("Missing release workflow step {marker}"))?;
    let (_, script) = step.split_once("run: |\n").ok_or("Missing step command")?;
    Ok(script
        .lines()
        .map_while(|line| {
            if line.is_empty() {
                Some("")
            } else {
                line.strip_prefix("          ")
            }
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Exercise the real publication step with local stand-ins for GitHub and
/// Cargo. No workflow secrets or network access are needed.
fn publish_step(path: &Path, channel: &str, reference: &str, key: &str) -> Result<()> {
    let script = workflow_script("- name: Publish channel release or draft")?;

    fs::create_dir(path.join("artifacts"))?;
    super::durable(
        &path.join("gh"),
        b"#!/bin/sh\necho \"$@\" >> calls\n",
        0o700,
    )?;
    super::durable(
        &path.join("cargo"),
        br#"#!/bin/sh
set -eu
test "$1" = xtask
test "$2" = release
test "$4" = "$RUNNER_TEMP/artifacts"
if [ "$3" = --sign-nightly ]; then
    test -z "${MINARBOT_RELEASE_SIGNING_KEY_PEM:-}"
    test "$5" = --signing-key
    test "$(cat "$6")" = fixture
    echo "$6" > key-path
fi
echo "$3" >> calls
echo "$@" >> arguments
"#,
        0o700,
    )?;
    let run = Command::new("bash")
        .current_dir(path)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", path.display()))
        .env("HOME", path)
        .env("TMPDIR", path)
        .env("RUNNER_TEMP", path)
        .env("GITHUB_REF", reference)
        .env("GITHUB_RUN_ID", "123")
        .env("GITHUB_STEP_SUMMARY", path.join("summary"))
        .env("MINARBOT_CHANNEL", channel)
        .env("MINARBOT_RELEASE_VERSION", "1.0.0-nightly.20261212.7")
        .env("MINARBOT_RELEASE_SIGNING_KEY_PEM", key)
        .env("RELEASE_NOTES", "Nightly")
        .env(
            "RUNTIMES",
            "linux-x86_64,linux-aarch64,macos-aarch64,macos-x86_64",
        )
        .env("DESKTOPS", "none")
        .args(["-e", "-c", &script])
        .output()?;
    if !run.status.success() {
        return Err(String::from_utf8_lossy(&run.stderr).into_owned().into());
    }
    Ok(())
}

#[test]
fn unsigned_nightly_leaves_the_public_feed_alone() -> Result<()> {
    for (reference, key) in [
        ("refs/heads/main", ""),
        ("refs/heads/main", "  \n"),
        ("refs/heads/test", "fixture"),
    ] {
        let dir = tempfile::tempdir()?;
        publish_step(dir.path(), "nightly", reference, key)?;
        assert!(!dir.path().join("calls").exists());
        assert!(fs::read_to_string(dir.path().join("summary"))?.contains("123"));
    }
    Ok(())
}

#[test]
fn nightly_uses_the_local_signer_and_cleans_up_the_temporary_key() -> Result<()> {
    let dir = tempfile::tempdir()?;
    publish_step(dir.path(), "nightly", "refs/heads/main", "fixture")?;
    assert_eq!(
        fs::read_to_string(dir.path().join("calls"))?,
        "--sign-nightly\n"
    );
    let path = fs::read_to_string(dir.path().join("key-path"))?;
    assert!(!Path::new(path.trim()).exists());
    Ok(())
}

#[test]
fn a_stable_tag_drafts_exactly_what_the_run_built_even_with_a_signing_key() -> Result<()> {
    for key in ["", "fixture"] {
        let dir = tempfile::tempdir()?;
        publish_step(dir.path(), "stable", "refs/tags/v1.0.0", key)?;
        assert_eq!(
            fs::read_to_string(dir.path().join("calls"))?,
            "--draft-ci\n"
        );
        let arguments = fs::read_to_string(dir.path().join("arguments"))?;
        assert!(
            arguments.ends_with(
                " --runtimes linux-x86_64,linux-aarch64,macos-aarch64,macos-x86_64 --desktops none\n"
            ),
            "{arguments}"
        );
    }
    Ok(())
}

#[test]
fn a_stable_build_from_a_branch_never_drafts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    assert!(publish_step(dir.path(), "stable", "refs/heads/main", "").is_err());
    assert!(!dir.path().join("calls").exists());
    Ok(())
}

/// Runs the workflow's `prepare` step in a repository whose
/// `app/package.json` holds `version`. Returns its outputs, or its log when
/// it fails.
fn prepare_step(
    version: &str,
    env: &[(&str, &str)],
) -> Result<std::result::Result<String, String>> {
    let script = workflow_script("- id: meta")?;
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("app"))?;
    fs::write(
        dir.path().join("app/package.json"),
        json!({"version": version}).to_string(),
    )?;
    commit_repository(dir.path())?;
    let outputs = dir.path().join("outputs");
    let run = Command::new("bash")
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir.path())
        .env("GITHUB_OUTPUT", &outputs)
        .env("GITHUB_RUN_NUMBER", "7")
        .envs(env.iter().copied())
        .args(["-e", "-c", &script])
        .output()?;
    Ok(if run.status.success() {
        Ok(fs::read_to_string(outputs)?)
    } else {
        Err(String::from_utf8_lossy(&run.stdout).into_owned())
    })
}

#[test]
fn a_tag_must_name_the_version_in_app_package_json() -> Result<()> {
    let tag = |name| {
        [
            ("GITHUB_EVENT_NAME", "push"),
            ("GITHUB_REF_TYPE", "tag"),
            ("GITHUB_REF_NAME", name),
        ]
    };
    let outputs = prepare_step("1.2.0", &tag("v1.2.0"))??;
    for line in [
        "channel=stable",
        "release_version=1.2.0",
        "runtime_platforms=linux-x86_64,linux-aarch64,macos-aarch64,macos-x86_64",
        "desktops=none",
        "build_desktop=false",
    ] {
        assert!(outputs.lines().any(|output| output == line), "{outputs}");
    }
    for (version, name) in [("1.2.0", "v1.2.1"), ("1.2.0-rc.1", "v1.2.0")] {
        let log = prepare_step(version, &tag(name))?
            .err()
            .ok_or("A tag that differs from app/package.json passed.")?;
        assert!(log.contains("does not match version"), "{log}");
    }
    Ok(())
}

#[test]
fn pull_requests_build_stable_and_desktops_need_only_the_public_key() -> Result<()> {
    let outputs = prepare_step(
        "1.2.0",
        &[
            ("GITHUB_EVENT_NAME", "pull_request"),
            ("GITHUB_REF_TYPE", "branch"),
            ("GITHUB_REF_NAME", "12/merge"),
            ("TAURI_PUBKEY", "public key"),
        ],
    )??;
    for line in [
        "channel=stable",
        "release_version=1.2.0",
        "should_build=true",
        "build_desktop=true",
        "desktops=linux-x86_64,linux-x86_64-deb,linux-aarch64,darwin-aarch64,windows-x86_64,darwin-x86_64",
    ] {
        assert!(outputs.lines().any(|output| output == line), "{outputs}");
    }
    let nightly = prepare_step(
        "1.2.0",
        &[
            ("GITHUB_EVENT_NAME", "push"),
            ("GITHUB_REF_TYPE", "branch"),
            ("GITHUB_REF_NAME", "main"),
            ("TAURI_PUBKEY", "public key"),
        ],
    )??;
    assert!(
        nightly.lines().any(|line| line == "channel=nightly"),
        "{nightly}"
    );
    assert!(
        nightly.lines().any(|line| {
            line
            == "desktops=linux-x86_64,linux-x86_64-deb,linux-aarch64,darwin-aarch64,windows-x86_64"
        }),
        "{nightly}"
    );
    assert_eq!(
        desktop_builds(&outputs)?,
        [
            ("linux-x86_64", "linux-x86_64"),
            ("linux-aarch64", "linux-aarch64"),
            ("macos-aarch64", "macos-aarch64"),
            ("macos-x86_64", "macos-x86_64"),
            ("windows-x86_64", "linux-x86_64"),
        ]
        .map(|(platform, runtime)| (platform.to_owned(), runtime.to_owned()))
    );
    assert_eq!(
        desktop_builds(&nightly)?,
        [
            ("linux-x86_64", "linux-x86_64"),
            ("linux-aarch64", "linux-aarch64"),
            ("macos-aarch64", "macos-aarch64"),
            ("windows-x86_64", "linux-x86_64"),
        ]
        .map(|(platform, runtime)| (platform.to_owned(), runtime.to_owned()))
    );
    Ok(())
}

/// Each desktop build the `prepare` step plans, with the runtime it wraps.
fn desktop_builds(outputs: &str) -> Result<Vec<(String, String)>> {
    let list = outputs
        .lines()
        .find_map(|line| line.strip_prefix("desktop_builds="))
        .ok_or("Missing desktop_builds output")?;
    let builds: Vec<serde_json::Value> = serde_json::from_str(list)?;
    builds
        .iter()
        .map(|build| {
            let platform = build["platform"].as_str().ok_or("Missing platform")?;
            build["runner"].as_str().ok_or("Missing runner")?;
            let runtime = build["runtime"].as_str().unwrap_or(platform);
            Ok((platform.to_owned(), runtime.to_owned()))
        })
        .collect()
}
