use super::*;
use std::os::unix::fs::PermissionsExt;

fn write_executable(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn write_secret(path: &Path, contents: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

/// Complete fake host toolchain and signing files in a temp dir so each test
/// can remove one prerequisite at a time and assert on its error message.
struct FakeAndroidHost {
    _root: tempfile::TempDir,
    home: PathBuf,
    sdk: PathBuf,
    bin: PathBuf,
    keystore: PathBuf,
    password_file: PathBuf,
}

impl FakeAndroidHost {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let sdk = home.join("Android/Sdk");
        fs::create_dir_all(sdk.join("platforms/android-36"))?;
        let ndk = sdk.join("ndk/28.2.13676358");
        fs::create_dir_all(&ndk)?;
        fs::write(
            ndk.join("source.properties"),
            "Pkg.Revision = 28.2.13676358\n",
        )?;
        let bt = sdk.join("build-tools/36.0.0");
        for tool in ["zipalign", "apksigner", "aapt2"] {
            write_executable(&bt.join(tool), "#!/bin/sh\nexit 0\n")?;
        }
        let bin = root.path().join("bin");
        write_executable(&bin.join("java"), "#!/bin/sh\nexit 0\n")?;
        write_executable(
            &bin.join("rustup"),
            "#!/bin/sh\necho x86_64-unknown-linux-gnu\necho aarch64-linux-android\n",
        )?;
        let keystore = home.join(DEFAULT_KEYSTORE_REL);
        let password_file = home.join(DEFAULT_KEYSTORE_PASS_REL);
        write_secret(&keystore, "fixture-keystore")?;
        write_secret(&password_file, "fixture-pass\n")?;
        Ok(Self {
            _root: root,
            home,
            sdk,
            bin,
            keystore,
            password_file,
        })
    }

    fn env(&self) -> HostEnv {
        HostEnv {
            home: Some(self.home.clone()),
            path: Some(self.bin.clone().into_os_string()),
            ..HostEnv::default()
        }
    }

    fn signing(&self) -> Result<SigningConfig> {
        SigningConfig::resolve_with_env(None, None, &self.env())
    }
}

fn err_message<T>(result: Result<T>) -> Result<String> {
    match result {
        Ok(_) => Err("expected an error".into()),
        Err(error) => Ok(error.to_string()),
    }
}

#[test]
fn release_asset_names_match_published_convention() {
    assert_eq!(apk_name("0.36.0"), "Minarbot-0.36.0-android-arm64.apk");
    assert_eq!(
        sha256_name("0.36.0"),
        "Minarbot-0.36.0-android-arm64.apk.sha256"
    );
    assert_eq!(
        release_names("0.37.1"),
        [
            "Minarbot-0.37.1-android-arm64.apk",
            "Minarbot-0.37.1-android-arm64.apk.sha256",
        ]
    );
}

#[test]
fn picks_the_newest_installed_ndk_and_build_tools() -> Result<()> {
    let sdk = tempfile::tempdir()?;
    for version in ["9.1.0", "28.2.13676358", "27.0.12077973", "30.0.0-broken"] {
        let directory = sdk.path().join("ndk").join(version);
        fs::create_dir_all(&directory)?;
        if version != "30.0.0-broken" {
            fs::write(directory.join("source.properties"), "")?;
        }
    }
    assert_eq!(
        newest_ndk(sdk.path())?,
        sdk.path().join("ndk/28.2.13676358")
    );
    assert!(newest_ndk(&sdk.path().join("missing")).is_err());

    for version in ["9.0.0", "35.0.0", "36.0.0", "37.0.0-incomplete"] {
        let directory = sdk.path().join("build-tools").join(version);
        fs::create_dir_all(&directory)?;
        write_executable(&directory.join("zipalign"), "#!/bin/sh\n")?;
        write_executable(&directory.join("apksigner"), "#!/bin/sh\n")?;
        if version != "37.0.0-incomplete" {
            write_executable(&directory.join("aapt2"), "#!/bin/sh\n")?;
        }
    }
    let tools = newest_build_tools(sdk.path())?;
    assert_eq!(
        tools.apksigner,
        sdk.path().join("build-tools/36.0.0/apksigner")
    );
    assert_eq!(
        tools.zipalign,
        sdk.path().join("build-tools/36.0.0/zipalign")
    );
    assert_eq!(tools.aapt2, sdk.path().join("build-tools/36.0.0/aapt2"));
    Ok(())
}

#[test]
fn signing_config_follows_flag_then_env_then_default_precedence() -> Result<()> {
    let host = HostEnv {
        home: Some(PathBuf::from("/home/owner")),
        keystore: Some(PathBuf::from("/env/minarbot.p12")),
        keystore_pass: Some(PathBuf::from("/env/keystore.pass")),
        ..HostEnv::default()
    };
    let from_flag = SigningConfig::resolve_with_env(
        Some(("--android-keystore", "/flag/key.p12")),
        Some(("--android-keystore-pass", "/flag/pass")),
        &host,
    )?;
    assert_eq!(from_flag.keystore, PathBuf::from("/flag/key.p12"));
    assert_eq!(from_flag.keystore_source, "from --android-keystore");
    assert_eq!(from_flag.password_file, PathBuf::from("/flag/pass"));
    assert_eq!(from_flag.password_source, "from --android-keystore-pass");

    let from_env = SigningConfig::resolve_with_env(None, None, &host)?;
    assert_eq!(from_env.keystore, PathBuf::from("/env/minarbot.p12"));
    assert_eq!(from_env.keystore_source, format!("from {KEYSTORE_ENV}"));
    assert_eq!(from_env.password_file, PathBuf::from("/env/keystore.pass"));
    assert_eq!(
        from_env.password_source,
        format!("from {KEYSTORE_PASS_ENV}")
    );

    let default_host = HostEnv {
        home: Some(PathBuf::from("/home/owner")),
        ..HostEnv::default()
    };
    let from_default = SigningConfig::resolve_with_env(None, None, &default_host)?;
    assert_eq!(
        from_default.keystore,
        PathBuf::from("/home/owner/.config/minarbot-release/android/minarbot.p12")
    );
    assert_eq!(
        from_default.password_file,
        PathBuf::from("/home/owner/.config/minarbot-release/android/keystore.pass")
    );
    Ok(())
}

#[test]
fn missing_prerequisites_name_what_is_missing_and_where_it_was_looked_for() -> Result<()> {
    let host = FakeAndroidHost::new()?;
    let env = host.env();
    let signing = host.signing()?;
    // Complete fake host passes.
    resolve_release_toolchain(&env, &signing)?;

    // 1. Missing SDK
    let mut missing_sdk = env.clone();
    missing_sdk.android_home = Some(host.home.join("no-sdk"));
    let msg = err_message(resolve_release_toolchain(&missing_sdk, &signing))?;
    assert!(msg.contains("Android SDK not found"), "{msg}");
    assert!(msg.contains("no-sdk"), "{msg}");
    assert!(msg.contains("ANDROID_HOME"), "{msg}");

    // 2. Missing platform android-36
    fs::remove_dir_all(host.sdk.join("platforms/android-36"))?;
    let msg = err_message(resolve_release_toolchain(&env, &signing))?;
    assert!(msg.contains("android-36"), "{msg}");
    assert!(msg.contains("platforms/android-36"), "{msg}");
    fs::create_dir_all(host.sdk.join("platforms/android-36"))?;

    // 3. Missing NDK (via NDK_HOME and via sdk/ndk)
    let mut bad_ndk = env.clone();
    bad_ndk.ndk_home = Some(host.home.join("missing-ndk"));
    let msg = err_message(resolve_release_toolchain(&bad_ndk, &signing))?;
    assert!(msg.contains("Android NDK not found"), "{msg}");
    assert!(msg.contains("missing-ndk"), "{msg}");
    assert!(msg.contains("NDK_HOME"), "{msg}");

    fs::remove_dir_all(host.sdk.join("ndk"))?;
    let msg = err_message(resolve_release_toolchain(&env, &signing))?;
    assert!(msg.contains("Android NDK not found"), "{msg}");
    assert!(msg.contains("/ndk"), "{msg}");
    fs::create_dir_all(host.sdk.join("ndk/28.2.13676358"))?;
    fs::write(host.sdk.join("ndk/28.2.13676358/source.properties"), "")?;

    // 4. Missing build-tools and missing individual tool
    fs::remove_file(host.sdk.join("build-tools/36.0.0/apksigner"))?;
    let msg = err_message(resolve_release_toolchain(&env, &signing))?;
    assert!(msg.contains("build-tools"), "{msg}");
    assert!(msg.contains("apksigner"), "{msg}");
    fs::remove_dir_all(host.sdk.join("build-tools"))?;
    let msg = err_message(resolve_release_toolchain(&env, &signing))?;
    assert!(msg.contains("Android SDK build-tools not found"), "{msg}");
    assert!(msg.contains("build-tools"), "{msg}");
    for tool in ["zipalign", "apksigner", "aapt2"] {
        write_executable(
            &host.sdk.join("build-tools/36.0.0").join(tool),
            "#!/bin/sh\n",
        )?;
    }

    // 5. Missing JDK (JAVA_HOME and PATH)
    let mut bad_java = env.clone();
    bad_java.java_home = Some(host.home.join("no-jdk"));
    let msg = err_message(resolve_release_toolchain(&bad_java, &signing))?;
    assert!(msg.contains("JDK (java) not found"), "{msg}");
    assert!(msg.contains("no-jdk/bin/java"), "{msg}");

    fs::remove_file(host.bin.join("java"))?;
    let msg = err_message(resolve_release_toolchain(&env, &signing))?;
    assert!(msg.contains("JDK (java) not found"), "{msg}");
    assert!(msg.contains("JAVA_HOME"), "{msg}");
    write_executable(&host.bin.join("java"), "#!/bin/sh\n")?;

    // 6. Missing Rust Android target
    write_executable(
        &host.bin.join("rustup"),
        "#!/bin/sh\necho x86_64-unknown-linux-gnu\n",
    )?;
    let msg = err_message(resolve_release_toolchain(&env, &signing))?;
    assert!(msg.contains("aarch64-linux-android"), "{msg}");
    assert!(msg.contains("rustup target add"), "{msg}");
    write_executable(
        &host.bin.join("rustup"),
        "#!/bin/sh\necho x86_64-unknown-linux-gnu\necho aarch64-linux-android\n",
    )?;

    // 7. Missing keystore
    let mut missing_ks = signing.clone();
    missing_ks.keystore = host.home.join("missing.p12");
    let msg = err_message(resolve_release_toolchain(&env, &missing_ks))?;
    assert!(msg.contains("Android signing keystore not found"), "{msg}");
    assert!(msg.contains("missing.p12"), "{msg}");
    assert!(msg.contains("--skip-android"), "{msg}");

    // 8. Missing password file
    let mut missing_pass = signing.clone();
    missing_pass.password_file = host.home.join("missing.pass");
    let msg = err_message(resolve_release_toolchain(&env, &missing_pass))?;
    assert!(
        msg.contains("Android keystore password file not found"),
        "{msg}"
    );
    assert!(msg.contains("missing.pass"), "{msg}");

    // 9. World-readable keystore & empty password file
    fs::set_permissions(&host.keystore, fs::Permissions::from_mode(0o644))?;
    let msg = err_message(resolve_release_toolchain(&env, &signing))?;
    assert!(msg.contains("chmod 600"), "{msg}");
    fs::set_permissions(&host.keystore, fs::Permissions::from_mode(0o600))?;

    fs::write(&host.password_file, "")?;
    let msg = err_message(resolve_release_toolchain(&env, &signing))?;
    assert!(msg.contains("is empty"), "{msg}");

    Ok(())
}

#[test]
fn verifies_signer_certificate_match_and_rejects_mismatch() -> Result<()> {
    let valid_certs = format!(
        "Signer #1 certificate DN: CN=Minarbot Android\n\
         Signer #1 certificate SHA-256 digest: {SIGNER_CERT_SHA256}\n\
         Signer #1 certificate SHA-1 digest: 0000000000000000000000000000000000000000\n"
    );
    assert_eq!(
        verify::check_signer_cert(&valid_certs, SIGNER_CERT_SHA256)?,
        SIGNER_CERT_SHA256
    );
    let upper_certs = format!(
        "Signer #1 certificate DN: CN=Minarbot Android\n\
         Signer #1 certificate SHA-256 digest: {}\n",
        SIGNER_CERT_SHA256.to_ascii_uppercase()
    );
    assert_eq!(
        verify::check_signer_cert(&upper_certs, SIGNER_CERT_SHA256)?,
        SIGNER_CERT_SHA256
    );

    let wrong_digest = "a".repeat(64);
    let wrong_certs = format!(
        "Signer #1 certificate DN: CN=Wrong\n\
         Signer #1 certificate SHA-256 digest: {wrong_digest}\n"
    );
    let msg = err_message(verify::check_signer_cert(&wrong_certs, SIGNER_CERT_SHA256))?;
    assert!(msg.contains("SHA-256 mismatch"), "{msg}");
    assert!(msg.contains(SIGNER_CERT_SHA256), "{msg}");
    assert!(msg.contains(&wrong_digest), "{msg}");

    let two_signers = format!(
        "Signer #1 certificate SHA-256 digest: {SIGNER_CERT_SHA256}\n\
         Signer #2 certificate SHA-256 digest: {wrong_digest}\n"
    );
    let msg = err_message(verify::check_signer_cert(&two_signers, SIGNER_CERT_SHA256))?;
    assert!(msg.contains("expected 1 signer, got 2"), "{msg}");

    let msg = err_message(verify::check_signer_cert(
        "no digest here",
        SIGNER_CERT_SHA256,
    ))?;
    assert!(msg.contains("no certificate SHA-256 digest"), "{msg}");
    Ok(())
}

#[test]
fn verifies_package_version_and_abi_and_names_mismatches() -> Result<()> {
    let certs = format!("Signer #1 certificate SHA-256 digest: {SIGNER_CERT_SHA256}\n");
    let good_badging = "\
package: name='com.minarbot.mobile' versionCode='36000' versionName='0.36.0' compileSdkVersion='36'
sdkVersion:'26'
targetSdkVersion:'36'
native-code: 'arm64-v8a'
";
    let verified = verify::verify_outputs(&certs, good_badging, "0.36.0", SIGNER_CERT_SHA256)?;
    assert_eq!(verified.package, "com.minarbot.mobile");
    assert_eq!(verified.version_name, "0.36.0");
    assert_eq!(verified.version_code, "36000");
    assert_eq!(verified.abis, ["arm64-v8a"]);

    let wrong_pkg = good_badging.replace("com.minarbot.mobile", "com.example.other");
    let msg = err_message(verify::verify_outputs(
        &certs,
        &wrong_pkg,
        "0.36.0",
        SIGNER_CERT_SHA256,
    ))?;
    assert!(msg.contains("package mismatch"), "{msg}");
    assert!(msg.contains("com.example.other"), "{msg}");

    let wrong_ver = good_badging.replace("versionName='0.36.0'", "versionName='0.1.0'");
    let msg = err_message(verify::verify_outputs(
        &certs,
        &wrong_ver,
        "0.36.0",
        SIGNER_CERT_SHA256,
    ))?;
    assert!(msg.contains("versionName mismatch"), "{msg}");
    assert!(msg.contains("0.36.0"), "{msg}");
    assert!(msg.contains("0.1.0"), "{msg}");

    let wrong_abi = good_badging.replace("'arm64-v8a'", "'x86_64'");
    let msg = err_message(verify::verify_outputs(
        &certs,
        &wrong_abi,
        "0.36.0",
        SIGNER_CERT_SHA256,
    ))?;
    assert!(msg.contains("ABI mismatch"), "{msg}");
    assert!(msg.contains("arm64-v8a"), "{msg}");
    assert!(msg.contains("x86_64"), "{msg}");

    let multi_abi = good_badging.replace("'arm64-v8a'", "'arm64-v8a' 'x86_64'");
    let msg = err_message(verify::verify_outputs(
        &certs,
        &multi_abi,
        "0.36.0",
        SIGNER_CERT_SHA256,
    ))?;
    assert!(msg.contains("ABI mismatch"), "{msg}");
    assert!(msg.contains("x86_64"), "{msg}");

    Ok(())
}

#[test]
fn android_release_notes_section_is_added_once() {
    let base = "Minarbot v0.37.0\n\n- Improved phone flow.\n";
    let once = append_android_notes(base, "0.37.0");
    assert!(once.contains("## Android\n\n[Download the signed APK for ARM64 phones](https://github.com/labsiqbal/minarbot/releases/download/v0.37.0/Minarbot-0.37.0-android-arm64.apk) running Android 8.0 or later."));
    assert_eq!(once.matches("## Android").count(), 1);

    // Rerunning does not duplicate the section.
    let twice = append_android_notes(&once, "0.37.0");
    assert_eq!(twice, once);

    // Notes that already contain a custom ## Android section are left intact.
    let custom = "Notes\n\n## Android\n\nCustom text.\n";
    assert_eq!(append_android_notes(custom, "0.37.0"), custom);

    // Empty notes still produce a clean section with no leading blank lines.
    assert!(append_android_notes("", "0.37.0").starts_with("## Android\n"));
}
