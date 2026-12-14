use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(target_os = "linux")]
mod debian;
#[cfg(target_os = "linux")]
mod gstreamer;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const CLI_VERSION: &str = "2.12.6";
/// Cargo's own setting for the platform a build is for, when it is not the
/// build machine's: the Intel Mac release builds on Apple Silicon.
const BUILD_TARGET: &str = "CARGO_BUILD_TARGET";
const SIGNING_ENV: [&str; 3] = [
    "TAURI_SIGNING_PRIVATE_KEY",
    "TAURI_SIGNING_PRIVATE_KEY_PATH",
    "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
];
const GITHUB: &str = "https://github.com/labsiqbal/minarbot/releases";
pub const DEB: &str = "linux-x86_64-deb";
#[cfg(unix)]
pub const PLATFORMS: [&str; 6] = [
    "linux-x86_64",
    DEB,
    "linux-aarch64",
    "darwin-x86_64",
    "darwin-aarch64",
    "windows-x86_64",
];

struct Fixture {
    key: PathBuf,
    feed: url::Url,
    port: u16,
}

fn platform() -> Result<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok("linux-x86_64"),
        ("linux", "aarch64") => Ok("linux-aarch64"),
        ("macos", "x86_64") => Ok("darwin-x86_64"),
        ("macos", "aarch64") => Ok("darwin-aarch64"),
        ("windows", "x86_64") => Ok("windows-x86_64"),
        _ => Err("Unsupported Minarbot Desktop target.".into()),
    }
}

pub fn tauri_names(version: &str, platform: &str) -> [String; 3] {
    let extension = if platform == DEB {
        "deb"
    } else if platform.starts_with("linux-") {
        "AppImage"
    } else if platform.starts_with("darwin-") {
        "dmg"
    } else {
        "exe"
    };
    let target = platform.strip_suffix("-deb").unwrap_or(platform);
    let name = format!("Minarbot-Tauri-{version}-{target}.{extension}");
    [
        format!("{name}.sig"),
        name,
        format!("tauri-latest-{platform}.json"),
    ]
}

/// The installer or disk image of `platform`, without its signature and feed.
pub fn bundle_name(version: &str, platform: &str) -> String {
    let [_, bundle, _] = tauri_names(version, platform);
    bundle
}

/// Where a published bundle is downloaded from: the Nightly release, or the
/// Stable release tagged with its version.
fn release_url(version: &str, artifact: &str) -> String {
    if version.contains("-nightly.") {
        format!("{GITHUB}/download/nightly/{artifact}")
    } else {
        format!("{GITHUB}/download/v{version}/{artifact}")
    }
}

pub fn bundle_platforms(platform: &str) -> impl Iterator<Item = &str> {
    std::iter::once(platform).chain((platform == "linux-x86_64").then_some(DEB))
}

#[cfg(unix)]
pub fn release_names(version: &str, platform: &str) -> Vec<String> {
    bundle_platforms(platform)
        .flat_map(|platform| tauri_names(version, platform))
        .collect()
}

fn run(command: &mut Command) -> Result<()> {
    // Report program and exit status only. Signing credentials live in the environment.
    let status = command.env_remove("MINARBOT_GHCR_TOKEN").status()?;
    if !status.success() {
        return Err(format!("{:?} failed ({status}).", command.get_program()).into());
    }
    Ok(())
}

fn without_signing_env(command: &mut Command) -> &mut Command {
    for key in SIGNING_ENV {
        command.env_remove(key);
    }
    command
}

fn cargo() -> Command {
    Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

pub(crate) fn install_cli(root: &Path) -> Result<PathBuf> {
    let installation = root.join("target/tauri-cli");
    let binary = installation
        .join("bin")
        .join(format!("cargo-tauri{}", env::consts::EXE_SUFFIX));
    if !without_signing_env(&mut Command::new(&binary))
        .arg("--version")
        .output()
        .is_ok_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout)
                    .split_whitespace()
                    .last()
                    == Some(CLI_VERSION)
        })
    {
        // The CLI runs on the build machine, whatever target the build has.
        run(without_signing_env(&mut cargo())
            .current_dir(root)
            .env_remove(BUILD_TARGET)
            .args([
                "install",
                "--locked",
                "--force",
                "tauri-cli",
                "--version",
                CLI_VERSION,
                "--root",
            ])
            .arg(installation))?;
    }
    Ok(binary)
}

fn cli(root: &Path, binary: &Path) -> Command {
    let mut command = Command::new(binary);
    command.current_dir(root.join("desktop/tauri"));
    command
}

fn append_extension(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(extension);
    name.into()
}

fn find_bundle(directory: &Path, extension: &str, version: &str) -> Result<PathBuf> {
    let mut paths = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.retain(|path| {
        path.extension().is_some_and(|ext| ext == extension)
            && path.is_file()
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().contains(&format!("_{version}_")))
    });
    match paths.as_slice() {
        [file] => Ok(file.clone()),
        _ => Err(format!(
            "Expected one .{extension} bundle in {}.",
            directory.display()
        )
        .into()),
    }
}

fn decoded(text: &str) -> Result<String> {
    Ok(String::from_utf8(STANDARD.decode(text.trim())?)?)
}

fn assert_signature(public: &str, artifact: &Path, signature: &str, version: &str) -> Result<()> {
    let verifier = PublicKey::decode(&decoded(public)?)?;
    let signature = Signature::decode(&decoded(signature)?)?;
    if !signature
        .trusted_comment()
        .split('\t')
        .any(|field| field == format!("version:{version}"))
    {
        return Err("Missing signed desktop version.".into());
    }
    verifier.verify(&fs::read(artifact)?, &signature, false)?;
    Ok(())
}

fn build_binary(
    tauri: &Path,
    target: &Path,
    settings: &Value,
    runtime_sha256: &str,
    fixture: Option<&Fixture>,
    debug: bool,
) -> Result<()> {
    // The CLI's build command probes npm for JS packages. This desktop embeds static assets.
    let mut build = cargo();
    without_signing_env(&mut build)
        .current_dir(tauri)
        .env("CARGO_TARGET_DIR", target)
        .env("TAURI_CONFIG", settings.to_string())
        .env("MINARBOT_DESKTOP_RUNTIME_SHA256", runtime_sha256)
        .env_remove("MINARBOT_DESKTOP_FIXTURE_PORT")
        .args([
            "build",
            "--locked",
            "--bins",
            "--features",
            "tauri/custom-protocol",
        ]);
    if cfg!(target_os = "macos") {
        let base: Value = serde_json::from_slice(&fs::read(tauri.join("tauri.conf.json"))?)?;
        if let Some(minimum) = base["bundle"]["macOS"]["minimumSystemVersion"].as_str() {
            build.env("MACOSX_DEPLOYMENT_TARGET", minimum);
        }
    }
    if let Some(fixture) = fixture {
        build.env("MINARBOT_DESKTOP_FIXTURE_PORT", fixture.port.to_string());
    }
    if !debug {
        build.arg("--release");
    }
    run(&mut build)
}

/// The updater signing key: the key itself or a file holding it.
fn signing_key() -> Result<String> {
    let value =
        env::var("TAURI_SIGNING_PRIVATE_KEY").map_err(|_| "Set TAURI_SIGNING_PRIVATE_KEY.")?;
    if Path::new(&value).is_file() {
        Ok(fs::read_to_string(&value)?)
    } else {
        Ok(value)
    }
}

fn updater_public_key() -> Result<String> {
    Ok(env::var("MINARBOT_TAURI_UPDATER_PUBKEY")
        .map_err(|_| "Set MINARBOT_TAURI_UPDATER_PUBKEY.")?)
}

/// Signs one bundle in `directory` for the updater and writes its feed, which
/// announces `url` as the download.
#[allow(clippy::too_many_arguments)]
fn sign_bundle(
    root: &Path,
    binary: &Path,
    directory: &Path,
    version: &str,
    platform: &str,
    key: &str,
    public: &str,
    url: &str,
    fixture: bool,
) -> Result<()> {
    let [signature_name, artifact_name, feed_name] = tauri_names(version, platform);
    let artifact = directory.join(&artifact_name);
    let mut sign = cli(root, binary);
    sign.env("TAURI_SIGNING_PRIVATE_KEY", key.trim())
        .env_remove("TAURI_SIGNING_PRIVATE_KEY_PATH")
        .args(["signer", "sign", "--app-version", version])
        .arg(&artifact);
    if fixture {
        sign.env_remove("TAURI_SIGNING_PRIVATE_KEY_PASSWORD");
    }
    run(&mut sign)?;
    let signature = fs::read_to_string(directory.join(&signature_name))?;
    assert_signature(public, &artifact, &signature, version)?;
    fs::write(
        directory.join(&feed_name),
        serde_json::to_vec_pretty(&json!({
            "version": version, "url": url, "signature": signature.trim(),
        }))?,
    )?;
    Ok(())
}

/// Signs the CI-built bundles of `platforms` in `directory` with the owner's
/// updater key and writes each platform's update feed beside them.
#[cfg(unix)]
pub fn sign_bundles(
    root: &Path,
    directory: &Path,
    version: &str,
    platforms: &[&str],
) -> Result<()> {
    let binary = install_cli(root)?;
    let public = updater_public_key()?;
    let key = signing_key()?;
    for platform in platforms {
        let url = release_url(version, &bundle_name(version, platform));
        sign_bundle(
            root, &binary, directory, version, platform, &key, &public, &url, false,
        )?;
    }
    Ok(())
}

/// Builds the desktop bundles of this machine's platform. `unsigned` leaves
/// the updater signature and feed to `sign_bundles`, so the build needs only
/// the public key.
fn build_tauri(
    root: &Path,
    binary: &Path,
    runtime: &Path,
    output: &Path,
    version: &str,
    fixture: Option<&Fixture>,
    unsigned: bool,
) -> Result<Vec<String>> {
    let platform = platform()?;
    let target = env::var_os("MINARBOT_TAURI_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("desktop/tauri/target"));
    let target = std::path::absolute(target)?;
    let debug = fixture.is_some() && env::var_os("MINARBOT_TAURI_DEBUG").is_some();
    let public = if let Some(fixture) = fixture {
        fs::read_to_string(append_extension(&fixture.key, ".pub"))?
    } else {
        updater_public_key()?
    };
    let key = match fixture {
        Some(fixture) => Some(fs::read_to_string(&fixture.key)?),
        None if unsigned => None,
        None => Some(signing_key()?),
    };
    let nightly_channel =
        env::var("MINARBOT_CHANNEL").as_deref() == Ok("nightly") || version.contains("-nightly.");
    let release_path = if nightly_channel {
        "download/nightly"
    } else {
        "latest/download"
    };
    let endpoint = |platform| {
        let [_, _, feed] = tauri_names(version, platform);
        fixture.map_or_else(
            || Ok::<_, url::ParseError>(format!("{GITHUB}/{release_path}/{feed}")),
            |fixture| Ok(fixture.feed.join(&feed)?.into()),
        )
    };
    PublicKey::decode(&decoded(&public)?)?;
    let mut runtime_file = fs::File::open(runtime)?;
    if !(1..=(1 << 30)).contains(&runtime_file.metadata()?.len()) {
        return Err("Invalid bundled runtime size.".into());
    }
    let mut hash = Sha256::new();
    io::copy(&mut (&mut runtime_file).take((1 << 30) + 1), &mut hash)?;
    let runtime_sha256 = format!("{:x}", hash.finalize());
    let mut resources = serde_json::Map::new();
    resources.insert(
        runtime.to_str().ok_or("Invalid runtime path.")?.into(),
        json!("runtime.tar.gz"),
    );
    if cfg!(windows) {
        for script in ["install.sh", "install.ps1"] {
            let path = root.join("scripts").join(script);
            resources.insert(
                path.to_str().ok_or("Invalid installer path.")?.into(),
                json!(script),
            );
        }
    }
    let mut overrides = json!({
        "productName": if nightly_channel { "Minarbot Nightly" } else { "Minarbot Tauri" },
        "version": version,
        "bundle": {"resources": resources},
        "plugins": {"updater": {
            "pubkey": public.trim(),
            "endpoints": [endpoint(platform)?],
            "requireSignedVersion": true,
            "dangerousInsecureTransportProtocol": fixture.is_some()
        }}
    });
    if nightly_channel {
        overrides["identifier"] = json!("com.minarbot.desktop.nightly");
        overrides["bundle"]["icon"] = json!([
            "icons/nightly-icon.png",
            "icons/nightly-icon.ico",
            "icons/nightly-icon.icns"
        ]);
    }
    if platform == "linux-x86_64" {
        overrides["plugins"]["updater"]["debEndpoint"] = json!(endpoint(DEB)?);
    }

    let tauri = root.join("desktop/tauri");
    build_binary(&tauri, &target, &overrides, &runtime_sha256, fixture, debug)?;

    // Cargo and the Tauri CLI both put a build for a set target in a folder
    // named after it.
    let profile = env::var_os(BUILD_TARGET)
        .filter(|triple| !triple.is_empty())
        .map_or_else(|| target.clone(), |triple| target.join(triple))
        .join(if debug { "debug" } else { "release" });
    let bundle_dir = profile.join("bundle");
    let stage = tempfile::tempdir_in(output)?;
    for platform in bundle_platforms(platform) {
        let bundle = match platform {
            DEB => "deb",
            _ if cfg!(target_os = "linux") => "appimage",
            _ if cfg!(target_os = "macos") => "dmg",
            _ => "nsis",
        };
        #[cfg(target_os = "linux")]
        let deb = (platform == DEB)
            .then(|| debian::bundle_settings(&overrides, nightly_channel))
            .transpose()?;
        let settings = &overrides;
        #[cfg(target_os = "linux")]
        let settings = if let Some(deb) = &deb {
            // Tauri looks for the bundled runtime under the compiled product name.
            if !nightly_channel {
                build_binary(&tauri, &target, deb, &runtime_sha256, fixture, debug)?;
            }
            let name = deb["mainBinaryName"]
                .as_str()
                .ok_or("Missing Debian executable name.")?;
            fs::copy(profile.join("minarbot-desktop-tauri"), profile.join(name))?;
            deb
        } else {
            settings
        };
        let config = tempfile::Builder::new().suffix(".json").tempfile()?;
        serde_json::to_writer(config.as_file(), settings)?;
        let mut package = cli(root, binary);
        without_signing_env(&mut package)
            .env("CARGO_TARGET_DIR", &target)
            .args(["bundle", "--ci", "--bundles", bundle, "--config"])
            .arg(config.path());
        #[cfg(target_os = "linux")]
        let plugins = if bundle == "appimage" {
            let plugins = gstreamer::stage()?;
            package
                .env("GSTREAMER_PLUGINS_DIR", plugins.path())
                .env("GSTREAMER_VERSION", "1.0");
            Some(plugins)
        } else {
            None
        };
        if debug {
            package.arg("--debug");
        }
        run(&mut package)?;
        #[cfg(target_os = "linux")]
        drop(plugins);

        let artifact_name = bundle_name(version, platform);
        let extension = artifact_name
            .rsplit_once('.')
            .ok_or("Missing bundle extension.")?
            .1;
        let bundled = if platform == DEB {
            let product = settings["productName"]
                .as_str()
                .ok_or("Missing Debian product name.")?;
            bundle_dir
                .join(bundle)
                .join(format!("{product}_{version}_amd64.deb"))
        } else {
            find_bundle(&bundle_dir.join(bundle), extension, version)?
        };
        fs::copy(bundled, stage.path().join(&artifact_name))?;
        let Some(key) = &key else {
            continue;
        };
        let url = match fixture {
            None => release_url(version, &artifact_name),
            Some(fixture) => fixture.feed.join(&artifact_name)?.into(),
        };
        sign_bundle(
            root,
            binary,
            stage.path(),
            version,
            platform,
            key,
            &public,
            &url,
            fixture.is_some(),
        )?;
    }
    let names: Vec<String> = if unsigned {
        bundle_platforms(platform)
            .map(|target| bundle_name(version, target))
            .collect()
    } else {
        bundle_platforms(platform)
            .flat_map(|target| tauri_names(version, target))
            .collect()
    };
    for name in &names {
        fs::rename(stage.path().join(name), output.join(name))?;
    }
    Ok(names)
}

#[cfg(unix)]
pub fn verify_feed(directory: &Path, version: &str, platform: &str) -> Result<()> {
    let [signature, artifact, feed] = tauri_names(version, platform);
    let value: Value = serde_json::from_slice(&fs::read(directory.join(feed))?)?;
    let expected_url = release_url(version, &artifact);
    if value["version"] != version
        || value["url"] != expected_url
        || value["signature"]
            .as_str()
            .is_none_or(|signature| signature.is_empty())
        || value["signature"] != fs::read_to_string(directory.join(signature))?.trim()
    {
        return Err(format!("Invalid Tauri update feed for {platform}.").into());
    }
    Ok(())
}

#[cfg(unix)]
pub fn release(
    root: &Path,
    runtime: &Path,
    output: &Path,
    version: &str,
    dry: bool,
) -> Result<Vec<String>> {
    let binary = install_cli(root)?;
    let temp = tempfile::tempdir()?;
    let fixture = if dry {
        let key = temp.path().join("fixture.key");
        run(without_signing_env(&mut cli(root, &binary))
            .args(["signer", "generate", "--ci", "--write-keys"])
            .arg(&key))?;
        Some(Fixture {
            key,
            feed: url::Url::parse(&format!("{GITHUB}/latest/download/"))?,
            port: 1,
        })
    } else {
        None
    };
    build_tauri(
        root,
        &binary,
        runtime,
        output,
        version,
        fixture.as_ref(),
        false,
    )
}

pub fn command(args: &[String]) -> Result<()> {
    // Match existing release commands' explicit, fixed arguments.
    let mut args = args.iter();
    let mut options = std::collections::BTreeMap::new();
    let mut unsigned = false;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--unsigned" if !unsigned => unsigned = true,
            "--runtime" | "--output" | "--version" | "--fixture-key" | "--fixture-feed"
            | "--fixture-port" => {
                let value = args
                    .next()
                    .filter(|value| !value.starts_with("--"))
                    .ok_or("Missing desktop option value.")?;
                if options.insert(flag.as_str(), value.as_str()).is_some() {
                    return Err("Duplicate desktop option.".into());
                }
            }
            _ => return Err(format!("Unknown desktop option {flag}.").into()),
        }
    }
    let get = |flag| {
        options
            .get(flag)
            .copied()
            .ok_or_else(|| format!("Pass {flag} to cargo xtask desktop."))
    };
    let root = env::current_dir()?;
    let runtime = fs::canonicalize(get("--runtime")?)?;
    let output = std::path::absolute(get("--output")?)?;
    fs::create_dir_all(&output)?;
    let app: Value = serde_json::from_slice(&fs::read(root.join("app/package.json"))?)?;
    let version = Version::parse(
        options
            .get("--version")
            .copied()
            .or_else(|| app["version"].as_str())
            .ok_or("Missing desktop version.")?,
    )?
    .to_string();
    let fixture = if options.keys().any(|flag| flag.starts_with("--fixture-")) {
        let feed = url::Url::parse(get("--fixture-feed")?)?;
        if feed.scheme() != "http"
            || !matches!(feed.host_str(), Some("127.0.0.1" | "[::1]"))
            || !feed.username().is_empty()
            || feed.password().is_some()
            || feed.query().is_some()
            || feed.fragment().is_some()
            || !feed.path().ends_with('/')
        {
            return Err("Fixture feed must be a loopback HTTP directory.".into());
        }
        let port: u16 = get("--fixture-port")?.parse()?;
        if port <= 1024 || port == 4317 {
            return Err("Choose a disposable high fixture port other than 4317.".into());
        }
        Some(Fixture {
            key: fs::canonicalize(get("--fixture-key")?)?,
            feed,
            port,
        })
    } else {
        None
    };
    if unsigned && fixture.is_some() {
        return Err("Fixture builds are signed with the fixture key.".into());
    }
    let binary = install_cli(&root)?;
    build_tauri(
        &root,
        &binary,
        &runtime,
        &output,
        &version,
        fixture.as_ref(),
        unsigned,
    )?;
    Ok(())
}

/// Test stand-in for [`sign_bundles`]: a fixed signature and a feed that
/// [`verify_feed`] accepts, for each bundle that exists.
#[cfg(all(test, unix))]
pub fn fixture_sign(_: &Path, directory: &Path, version: &str, platforms: &[&str]) -> Result<()> {
    for platform in platforms {
        let [signature, artifact, feed] = tauri_names(version, platform);
        if !directory.join(&artifact).is_file() {
            return Err(format!("Missing {artifact}.").into());
        }
        fs::write(directory.join(signature), "fixture signature")?;
        let url = release_url(version, &artifact);
        let value = json!({"version": version, "url": url, "signature": "fixture signature"});
        fs::write(directory.join(feed), value.to_string())?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn mac_feed_matches_artifact_architecture() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let [signature, artifact, feed] = tauri_names("2.0.0", "darwin-aarch64");
    assert_eq!(artifact, "Minarbot-Tauri-2.0.0-darwin-aarch64.dmg");
    assert_eq!(feed, "tauri-latest-darwin-aarch64.json");
    fs::write(directory.path().join(signature), "fixture signature")?;
    let path = directory.path().join(feed);
    let metadata = |arch| {
        json!({
            "version": "2.0.0",
            "url": format!("{GITHUB}/download/v2.0.0/Minarbot-Tauri-2.0.0-darwin-{arch}.dmg"),
            "signature": "fixture signature",
        })
    };
    fs::write(&path, metadata("aarch64").to_string())?;
    verify_feed(directory.path(), "2.0.0", "darwin-aarch64")?;
    fs::write(&path, metadata("x86_64").to_string())?;
    assert!(verify_feed(directory.path(), "2.0.0", "darwin-aarch64").is_err());

    let nightly_ver = "2.0.0-nightly.20261209.1";
    let [nsig, nart, nfeed] = tauri_names(nightly_ver, "linux-x86_64");
    fs::write(directory.path().join(nsig), "fixture signature")?;
    fs::write(
        directory.path().join(nfeed),
        json!({
            "version": nightly_ver,
            "url": format!("{GITHUB}/download/nightly/{nart}"),
            "signature": "fixture signature",
        })
        .to_string(),
    )?;
    verify_feed(directory.path(), nightly_ver, "linux-x86_64")?;
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn deb_feed_matches_its_signed_package() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let version = "2.0.0";
    let [signature, artifact, feed] = tauri_names(version, DEB);
    let [_, appimage, appimage_feed] = tauri_names(version, "linux-x86_64");
    assert_ne!(feed, appimage_feed);
    assert_eq!(artifact, "Minarbot-Tauri-2.0.0-linux-x86_64.deb");
    fs::write(directory.path().join(signature), "Debian package signature")?;
    let path = directory.path().join(feed);
    let metadata = |name| {
        json!({
            "version": version,
            "url": format!("{GITHUB}/download/v{version}/{name}"),
            "signature": "Debian package signature",
        })
    };
    fs::write(&path, metadata(&artifact).to_string())?;
    verify_feed(directory.path(), version, DEB)?;
    fs::write(&path, metadata(&appimage).to_string())?;
    assert!(verify_feed(directory.path(), version, DEB).is_err());
    Ok(())
}
