//! `cargo xtask android`: build the Minarbot phone app (`mobile/tauri`) as a
//! debug APK, or as a signed, verified arm64 release APK with `--release`.
//! See mobile/README.md and docs/releasing.md for the SDK and signing setup.

use super::*;
use nix::libc::{O_NOFOLLOW, O_NONBLOCK};
use serde_json::json;
use std::{ffi::OsString, fs::OpenOptions, io, os::unix::fs::OpenOptionsExt};

#[cfg(test)]
mod tests;
mod verify;

pub use verify::{append_android_notes, SIGNER_CERT_SHA256};

const USAGE: &str = "cargo xtask android [--target aarch64|armv7|i686|x86_64] | \
                     cargo xtask android --release [--version <x.y.z>] [--out <dir>] [--keystore <path>] [--keystore-pass <path>]";

pub const PACKAGE_NAME: &str = "com.minarbot.mobile";
const ABI: &str = "arm64-v8a";
const COMPILE_SDK_PLATFORM: &str = "android-36";
pub const KEYSTORE_ENV: &str = "MINARBOT_ANDROID_KEYSTORE";
pub const KEYSTORE_PASS_ENV: &str = "MINARBOT_ANDROID_KEYSTORE_PASS";
pub const DEFAULT_KEYSTORE_REL: &str = ".config/minarbot-release/android/minarbot.p12";
pub const DEFAULT_KEYSTORE_PASS_REL: &str = ".config/minarbot-release/android/keystore.pass";
const TAURI_SIGNING_ENV: [&str; 3] = [
    "TAURI_SIGNING_PRIVATE_KEY",
    "TAURI_SIGNING_PRIVATE_KEY_PATH",
    "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
];

pub(super) fn abi() -> &'static str {
    ABI
}

/// The published filename of the signed ARM64 Android APK for `version`.
pub fn apk_name(version: &str) -> String {
    format!("Minarbot-{version}-android-arm64.apk")
}

/// The published filename of the SHA-256 checksum file for `version`'s APK.
pub fn sha256_name(version: &str) -> String {
    format!("{}.sha256", apk_name(version))
}

/// Both GitHub release asset names for `version`'s Android APK.
pub fn release_names(version: &str) -> [String; 2] {
    [apk_name(version), sha256_name(version)]
}

/// Resolved Android keystore and password file paths, with where each came from
/// for diagnostic messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigningConfig {
    pub keystore: PathBuf,
    pub keystore_source: String,
    pub password_file: PathBuf,
    pub password_source: String,
}

impl SigningConfig {
    /// Resolves keystore and password file paths using CLI flag > env var >
    /// default under `~/.config/minarbot-release/android/`.
    pub fn resolve(
        keystore_flag: Option<(&str, &str)>,
        password_flag: Option<(&str, &str)>,
    ) -> Result<Self> {
        let config =
            Self::resolve_with_env(keystore_flag, password_flag, &HostEnv::from_process())?;
        Ok(Self {
            keystore: files::absolute(&config.keystore)?,
            keystore_source: config.keystore_source,
            password_file: files::absolute(&config.password_file)?,
            password_source: config.password_source,
        })
    }

    fn resolve_with_env(
        keystore_flag: Option<(&str, &str)>,
        password_flag: Option<(&str, &str)>,
        host: &HostEnv,
    ) -> Result<Self> {
        let home = || -> Result<PathBuf> {
            host.home.clone().ok_or_else(|| {
                "HOME is not set; cannot locate default Android signing files.".into()
            })
        };
        let (keystore, keystore_source) = if let Some((flag, value)) = keystore_flag {
            (PathBuf::from(value), format!("from {flag}"))
        } else if let Some(path) = non_empty_path(&host.keystore) {
            (path, format!("from {KEYSTORE_ENV}"))
        } else {
            (
                home()?.join(DEFAULT_KEYSTORE_REL),
                format!("default ~/{DEFAULT_KEYSTORE_REL}"),
            )
        };
        let (password_file, password_source) = if let Some((flag, value)) = password_flag {
            (PathBuf::from(value), format!("from {flag}"))
        } else if let Some(path) = non_empty_path(&host.keystore_pass) {
            (path, format!("from {KEYSTORE_PASS_ENV}"))
        } else {
            (
                home()?.join(DEFAULT_KEYSTORE_PASS_REL),
                format!("default ~/{DEFAULT_KEYSTORE_PASS_REL}"),
            )
        };
        Ok(Self {
            keystore,
            keystore_source,
            password_file,
            password_source,
        })
    }
}

/// Process environment inputs used to discover Android build tools and keys.
#[derive(Clone, Debug, Default)]
struct HostEnv {
    home: Option<PathBuf>,
    android_home: Option<PathBuf>,
    ndk_home: Option<PathBuf>,
    java_home: Option<PathBuf>,
    path: Option<OsString>,
    keystore: Option<PathBuf>,
    keystore_pass: Option<PathBuf>,
}

impl HostEnv {
    fn from_process() -> Self {
        let path_var = |name: &str| {
            env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: path_var("HOME"),
            android_home: path_var("ANDROID_HOME"),
            ndk_home: path_var("NDK_HOME"),
            java_home: path_var("JAVA_HOME"),
            path: env::var_os("PATH"),
            keystore: path_var(KEYSTORE_ENV),
            keystore_pass: path_var(KEYSTORE_PASS_ENV),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BuildTools {
    zipalign: PathBuf,
    apksigner: PathBuf,
    aapt2: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReleaseToolchain {
    sdk: PathBuf,
    ndk: PathBuf,
    build_tools: BuildTools,
}

pub fn command(root: &Path, args: &[String]) -> Result<()> {
    let flags = options(
        args,
        &["--release"],
        &[
            "--target",
            "--version",
            "--out",
            "--keystore",
            "--keystore-pass",
        ],
    )
    .map_err(|error| format!("{error}. Usage: {USAGE}"))?;
    if flags.contains_key("--release") {
        if let Some(target) = flags.get("--target") {
            if target != "aarch64" {
                return Err(format!(
                    "Release Android builds only support --target aarch64 (got {target})."
                )
                .into());
            }
        }
        let version = match flags.get("--version") {
            Some(value) => value.clone(),
            None => release::version(&root.join("app"))?,
        };
        let out_dir = match flags.get("--out") {
            Some(path) => files::absolute(Path::new(path))?,
            None => root.join("target/android-release"),
        };
        let config = SigningConfig::resolve(
            flags.get("--keystore").map(|v| ("--keystore", v.as_str())),
            flags
                .get("--keystore-pass")
                .map(|v| ("--keystore-pass", v.as_str())),
        )?;
        build_and_sign_release(root, &out_dir, &version, &config)?;
        return Ok(());
    }
    for release_only in ["--version", "--out", "--keystore", "--keystore-pass"] {
        if flags.contains_key(release_only) {
            return Err(format!("{release_only} requires --release. Usage: {USAGE}").into());
        }
    }
    let target = flags.get("--target").map_or("aarch64", String::as_str);
    if !matches!(target, "aarch64" | "armv7" | "i686" | "x86_64") {
        return Err(format!("Unknown Android target {target}. Usage: {USAGE}").into());
    }
    let host = HostEnv::from_process();
    let (sdk, ndk) = resolve_sdk_and_ndk(&host)?;
    check_java(&host)?;
    check_rust_target(&host, rust_target(target))?;
    let cli = desktop::install_cli(root)?;
    let path = tool_path(&cli, &host)?;
    run_tauri_android(
        root,
        &cli,
        &path,
        &sdk,
        &ndk,
        &[
            "android", "build", "--debug", "--apk", "--ci", "--target", target,
        ],
    )?;
    let apk = root.join(
        "mobile/tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk",
    );
    if !apk.is_file() {
        return Err(format!("The build left no APK at {}.", apk.display()).into());
    }
    println!("APK: {}", apk.display());
    println!("Install: adb install -r {}", apk.display());
    Ok(())
}

/// Checks every prerequisite required to build, sign and verify a release APK
/// on this host, before any build or GitHub write starts.
pub fn check_release_prerequisites(config: &SigningConfig) -> Result<()> {
    resolve_release_toolchain(&HostEnv::from_process(), config)?;
    Ok(())
}

/// Builds, zipaligns, signs and verifies the ARM64 release APK for `version`,
/// writing `Minarbot-<version>-android-arm64.apk` and its `.sha256` into
/// `out_dir` only after every check succeeds.
pub fn build_and_sign_release(
    root: &Path,
    out_dir: &Path,
    version: &str,
    config: &SigningConfig,
) -> Result<[String; 2]> {
    if version.starts_with('v') {
        return Err(
            format!("Pass Android release version without a leading v (got {version}).").into(),
        );
    }
    if !release::valid_version(version) || version.contains('-') {
        return Err(format!("{version} is not a release version.").into());
    }
    let host = HostEnv::from_process();
    let toolchain = resolve_release_toolchain(&host, config)?;
    let firebase = root.join("mobile/tauri/gen/android/app/google-services.json");
    if firebase.is_file() {
        println!("Android Firebase config: present ({})", firebase.display());
    } else {
        println!(
            "Note: {} not found; building Android APK without push notifications.",
            firebase.display()
        );
    }
    let cli = desktop::install_cli(root)?;
    let path = tool_path(&cli, &host)?;
    let unsigned_candidates = unsigned_release_apks(root);
    for candidate in &unsigned_candidates {
        if candidate.is_file() {
            fs::remove_file(candidate)?;
        }
    }
    let version_config = json!({ "version": version }).to_string();
    run_tauri_android(
        root,
        &cli,
        &path,
        &toolchain.sdk,
        &toolchain.ndk,
        &[
            "android",
            "build",
            "--apk",
            "--ci",
            "--target",
            "aarch64",
            "--config",
            &version_config,
        ],
    )?;
    let unsigned = unsigned_candidates
        .iter()
        .find(|path| path.is_file())
        .ok_or_else(|| {
            format!(
                "The release build left no unsigned APK (checked {}).",
                unsigned_candidates
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    let [apk_file, sha_file] = release_names(version);
    let stage = scratch("minarbot-android-release-")?;
    let aligned = stage.path().join("aligned.apk");
    let signed = stage.path().join(&apk_file);
    let mut zipalign = Command::new(&toolchain.build_tools.zipalign);
    zipalign.args(["-f", "-p", "4"]).arg(unsigned).arg(&aligned);
    output(&mut zipalign).map_err(|error| format!("zipalign failed: {error}"))?;

    // Pass the password only via file:<path>, never on the command line or in logs.
    let mut ks_pass = OsString::from("file:");
    ks_pass.push(&config.password_file);
    let mut apksigner = Command::new(&toolchain.build_tools.apksigner);
    apksigner
        .env("PATH", &path)
        .args(["sign", "--ks"])
        .arg(&config.keystore)
        .args(["--ks-type", "PKCS12", "--ks-pass"])
        .arg(&ks_pass)
        .arg("--out")
        .arg(&signed)
        .arg(&aligned);
    output(&mut apksigner).map_err(|error| format!("apksigner sign failed: {error}"))?;

    let verified = verify::verify_signed_apk(
        &toolchain.build_tools.apksigner,
        &toolchain.build_tools.aapt2,
        &signed,
        version,
        SIGNER_CERT_SHA256,
    )?;
    let digest = sha256(&signed)?;
    let size = fs::metadata(&signed)?.len();
    let checksum_line = format!("{digest}  {apk_file}\n");

    files::mkdir(out_dir)?;
    persist_copied_file(&signed, &out_dir.join(&apk_file), 0o644)?;
    durable(&out_dir.join(&sha_file), checksum_line.as_bytes(), 0o644)?;

    println!("APK: {} ({size} bytes)", out_dir.join(&apk_file).display());
    println!("SHA-256: {} ({digest})", out_dir.join(&sha_file).display());
    println!(
        "Verified: package={} versionName={} versionCode={} abi={} cert={}",
        verified.package,
        verified.version_name,
        verified.version_code,
        verified.abis.join(","),
        verified.cert_sha256
    );
    Ok([apk_file, sha_file])
}

fn unsigned_release_apks(root: &Path) -> [PathBuf; 2] {
    let base = root.join("mobile/tauri/gen/android/app/build/outputs/apk");
    [
        base.join("universal/release/app-universal-release-unsigned.apk"),
        base.join("arm64/release/app-arm64-release-unsigned.apk"),
    ]
}

fn persist_copied_file(source: &Path, destination: &Path, mode: u32) -> Result<()> {
    let parent = destination.parent().ok_or("Missing output directory")?;
    let mut stage = tempfile::NamedTempFile::new_in(parent)?;
    let mut input = File::open(source)?;
    io::copy(&mut input, stage.as_file_mut())?;
    stage
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    stage.as_file().sync_all()?;
    stage.persist(destination).map_err(|error| error.error)?;
    files::sync_dir(parent)
}

fn tool_path(cli: &Path, host: &HostEnv) -> Result<OsString> {
    // Gradle's Rust step runs `cargo tauri`, so the pinned CLI goes first on PATH.
    let mut path = vec![cli.parent().ok_or("tauri-cli has no directory")?.to_owned()];
    if let Some(java_home) = &host.java_home {
        path.push(java_home.join("bin"));
    }
    if let Some(existing) = &host.path {
        path.extend(env::split_paths(existing));
    }
    Ok(env::join_paths(path)?)
}

fn run_tauri_android(
    root: &Path,
    cli: &Path,
    path: &OsString,
    sdk: &Path,
    ndk: &Path,
    args: &[&str],
) -> Result<()> {
    let mut command = Command::new(cli);
    command
        .current_dir(root.join("mobile/tauri"))
        .env("PATH", path)
        .env("ANDROID_HOME", sdk)
        .env("NDK_HOME", ndk)
        .args(args);
    for key in TAURI_SIGNING_ENV {
        command.env_remove(key);
    }
    run(&mut command)
}

fn resolve_release_toolchain(host: &HostEnv, config: &SigningConfig) -> Result<ReleaseToolchain> {
    check_signing_file(
        "Android signing keystore",
        &config.keystore,
        &config.keystore_source,
        false,
    )?;
    check_signing_file(
        "Android keystore password file",
        &config.password_file,
        &config.password_source,
        true,
    )?;
    let (sdk, ndk) = resolve_sdk_and_ndk(host)?;
    let build_tools = newest_build_tools(&sdk)?;
    check_java(host)?;
    check_rust_target(host, "aarch64-linux-android")?;
    Ok(ReleaseToolchain {
        sdk,
        ndk,
        build_tools,
    })
}

fn resolve_sdk_and_ndk(host: &HostEnv) -> Result<(PathBuf, PathBuf)> {
    let (sdk, sdk_source) = if let Some(sdk) = non_empty_path(&host.android_home) {
        (sdk, "ANDROID_HOME")
    } else {
        let home = host
            .home
            .as_ref()
            .ok_or("HOME is not set and ANDROID_HOME is not set.")?;
        (home.join("Android/Sdk"), "default ~/Android/Sdk")
    };
    if !sdk.is_dir() {
        return Err(format!(
            "Android SDK not found at {} ({sdk_source}). Install the Android SDK or set ANDROID_HOME.",
            sdk.display()
        )
        .into());
    }
    let platform = sdk.join("platforms").join(COMPILE_SDK_PLATFORM);
    if !platform.is_dir() {
        return Err(format!(
            "Android SDK platform {COMPILE_SDK_PLATFORM} not found at {}. Install {COMPILE_SDK_PLATFORM} in ANDROID_HOME.",
            platform.display()
        )
        .into());
    }
    let ndk = match non_empty_path(&host.ndk_home) {
        Some(ndk) => {
            if !ndk.join("source.properties").is_file() {
                return Err(format!(
                    "Android NDK not found at {} (from NDK_HOME; missing source.properties). Install the NDK or update NDK_HOME.",
                    ndk.display()
                )
                .into());
            }
            ndk
        }
        None => newest_ndk(&sdk)?,
    };
    Ok((sdk, ndk))
}

/// The newest NDK under the SDK, by version-numbered directory name.
fn newest_ndk(sdk: &Path) -> Result<PathBuf> {
    let directory = sdk.join("ndk");
    let mut versions = fs::read_dir(&directory)
        .map_err(|error| {
            format!(
                "Android NDK not found in {} ({error}). Install an NDK under ANDROID_HOME or set NDK_HOME.",
                directory.display()
            )
        })?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("source.properties").is_file())
        .collect::<Vec<_>>();
    versions.sort_by_key(|path| numeric_version(path));
    versions.pop().ok_or_else(|| {
        format!(
            "Android NDK not found in {}. Install an NDK under ANDROID_HOME or set NDK_HOME.",
            directory.display()
        )
        .into()
    })
}

/// The newest build-tools directory under the SDK that provides `zipalign`,
/// `apksigner`, and `aapt2`.
fn newest_build_tools(sdk: &Path) -> Result<BuildTools> {
    let directory = sdk.join("build-tools");
    let mut versions = fs::read_dir(&directory)
        .map_err(|error| {
            format!(
                "Android SDK build-tools not found in {} ({error}). Install build-tools under ANDROID_HOME.",
                directory.display()
            )
        })?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    versions.sort_by_key(|path| numeric_version(path));
    if versions.is_empty() {
        return Err(format!(
            "Android SDK build-tools not found in {}. Install build-tools under ANDROID_HOME.",
            directory.display()
        )
        .into());
    }
    let mut last_missing = None;
    for candidate in versions.into_iter().rev() {
        let zipalign = candidate.join("zipalign");
        let apksigner = candidate.join("apksigner");
        let aapt2 = candidate.join("aapt2");
        let missing: Vec<&str> = [
            ("zipalign", &zipalign),
            ("apksigner", &apksigner),
            ("aapt2", &aapt2),
        ]
        .into_iter()
        .filter_map(|(name, path)| (!is_executable(path)).then_some(name))
        .collect();
        if missing.is_empty() {
            return Ok(BuildTools {
                zipalign,
                apksigner,
                aapt2,
            });
        }
        if last_missing.is_none() {
            last_missing = Some((candidate, missing));
        }
    }
    let (candidate, missing) = last_missing.ok_or("No Android build-tools directory found.")?;
    Err(format!(
        "Android SDK build-tools in {} is missing {}. Install complete Android SDK build-tools.",
        candidate.display(),
        missing.join(", ")
    )
    .into())
}

fn check_java(host: &HostEnv) -> Result<PathBuf> {
    if let Some(java_home) = non_empty_path(&host.java_home) {
        let java = java_home.join("bin/java");
        if is_executable(&java) {
            return Ok(java);
        }
        return Err(format!(
            "JDK (java) not found at {} (from JAVA_HOME). Install JDK 17 or update JAVA_HOME.",
            java.display()
        )
        .into());
    }
    if let Some(java) = find_on_path(host.path.as_ref(), "java") {
        return Ok(java);
    }
    Err(
        "JDK (java) not found (checked JAVA_HOME and PATH). Install JDK 17 to build and sign the Android APK."
            .into(),
    )
}

fn check_rust_target(host: &HostEnv, target: &str) -> Result<()> {
    let rustup = find_on_path(host.path.as_ref(), "rustup").ok_or_else(|| {
        format!(
            "rustup not found on PATH; cannot verify Rust target {target}. Install rustup and run: rustup target add {target}"
        )
    })?;
    let installed = output(Command::new(&rustup).args(["target", "list", "--installed"]))
        .map_err(|error| format!("Failed to check installed Rust targets via rustup: {error}"))?;
    if !installed.lines().any(|line| line.trim() == target) {
        return Err(format!(
            "Rust target {target} is not installed (checked via {}). Run: rustup target add {target}",
            rustup.display()
        )
        .into());
    }
    Ok(())
}

fn check_signing_file(
    label: &str,
    path: &Path,
    source: &str,
    require_non_empty: bool,
) -> Result<()> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(format!(
                "{label} not found at {} ({source}). Provide the file, override it with {KEYSTORE_ENV}/{KEYSTORE_PASS_ENV}, or pass --skip-android when releasing without Android.",
                path.display()
            )
            .into());
        }
        Err(error) => {
            return Err(format!(
                "Cannot open {label} at {} ({source}): {error}.",
                path.display()
            )
            .into());
        }
    };
    let stat = file.metadata()?;
    if !stat.is_file() {
        return Err(format!(
            "{label} at {} ({source}) must be a regular file.",
            path.display()
        )
        .into());
    }
    if stat.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{label} at {} ({source}) must not be accessible to group or others (run chmod 600).",
            path.display()
        )
        .into());
    }
    if require_non_empty && stat.len() == 0 {
        return Err(format!("{label} at {} ({source}) is empty.", path.display()).into());
    }
    Ok(())
}

fn find_on_path(path: Option<&OsString>, program: &str) -> Option<PathBuf> {
    let path = path?;
    for directory in env::split_paths(path) {
        let candidate = directory.join(program);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn non_empty_path(path: &Option<PathBuf>) -> Option<PathBuf> {
    path.as_ref()
        .filter(|path| !path.as_os_str().is_empty())
        .cloned()
}

fn rust_target(android_target: &str) -> &'static str {
    match android_target {
        "aarch64" => "aarch64-linux-android",
        "armv7" => "armv7-linux-androideabi",
        "i686" => "i686-linux-android",
        "x86_64" => "x86_64-linux-android",
        _ => "aarch64-linux-android",
    }
}

fn numeric_version(path: &Path) -> Vec<u64> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| {
            name.split('.')
                .filter_map(|part| part.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}
