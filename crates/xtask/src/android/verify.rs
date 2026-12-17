//! Verification and release-notes helpers for signed Minarbot Android APKs.

use super::{abi, apk_name, PACKAGE_NAME, REPOSITORY};
use crate::{output, Result};
use std::{path::Path, process::Command};

/// Pinned SHA-256 fingerprint of the Minarbot Android release signing
/// certificate (`CN=Minarbot Android`). Every published APK carries this
/// certificate so phones can upgrade in place.
pub const SIGNER_CERT_SHA256: &str =
    "f0b6df399f665b7d0e2d8f84982fa21cc9aeaacce171d44dacb26d8de26342af";

/// Metadata parsed from a verified signed APK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedApk {
    pub package: String,
    pub version_name: String,
    pub version_code: String,
    pub abis: Vec<String>,
    pub cert_sha256: String,
}

/// Verifies a signed APK with `apksigner verify --print-certs` and
/// `aapt2 dump badging`, checking signature validity, the pinned signer
/// certificate SHA-256, package name, `versionName`, and arm64-v8a ABI.
pub fn verify_signed_apk(
    apksigner: &Path,
    aapt2: &Path,
    apk: &Path,
    expected_version: &str,
    expected_cert_sha256: &str,
) -> Result<VerifiedApk> {
    let certs = output(
        Command::new(apksigner)
            .args(["verify", "--print-certs"])
            .arg(apk),
    )
    .map_err(|error| format!("Android APK signature verification failed: {error}"))?;
    let badging = output(Command::new(aapt2).args(["dump", "badging"]).arg(apk))
        .map_err(|error| format!("Failed to inspect Android APK metadata with aapt2: {error}"))?;
    verify_outputs(&certs, &badging, expected_version, expected_cert_sha256)
}

/// Validates parsed `apksigner verify --print-certs` and `aapt2 dump badging`
/// outputs against the expected release contract.
pub(super) fn verify_outputs(
    apksigner_output: &str,
    badging_output: &str,
    expected_version: &str,
    expected_cert_sha256: &str,
) -> Result<VerifiedApk> {
    let cert_sha256 = check_signer_cert(apksigner_output, expected_cert_sha256)?;
    let badging = parse_badging(badging_output)?;
    if badging.package != PACKAGE_NAME {
        return Err(format!(
            "Android APK package mismatch: expected {PACKAGE_NAME}, got {}.",
            badging.package
        )
        .into());
    }
    if badging.version_name != expected_version {
        return Err(format!(
            "Android APK versionName mismatch: expected {expected_version}, got {}.",
            badging.version_name
        )
        .into());
    }
    if badging.abis != [abi()] {
        return Err(format!(
            "Android APK ABI mismatch: expected [{}], got [{}].",
            abi(),
            badging.abis.join(", ")
        )
        .into());
    }
    Ok(VerifiedApk {
        package: badging.package,
        version_name: badging.version_name,
        version_code: badging.version_code,
        abis: badging.abis,
        cert_sha256,
    })
}

/// Parses `apksigner verify --print-certs` output and verifies that there is
/// exactly one signer certificate whose SHA-256 equals `expected`.
pub(super) fn check_signer_cert(apksigner_output: &str, expected: &str) -> Result<String> {
    let mut digests = Vec::new();
    for line in apksigner_output.lines() {
        let trimmed = line.trim();
        if let Some((_, digest)) = trimmed.split_once("certificate SHA-256 digest:") {
            let normalized = digest.trim().to_ascii_lowercase();
            if !normalized.is_empty() {
                digests.push(normalized);
            }
        }
    }
    if digests.is_empty() {
        return Err("apksigner verify output contained no certificate SHA-256 digest.".into());
    }
    if digests.len() != 1 {
        return Err(format!(
            "Android APK signer certificate mismatch: expected 1 signer, got {} ({}).",
            digests.len(),
            digests.join(", ")
        )
        .into());
    }
    let expected = expected.trim().to_ascii_lowercase();
    let actual = &digests[0];
    if actual != &expected {
        return Err(format!(
            "Android APK signer certificate SHA-256 mismatch: expected {expected}, got {actual}."
        )
        .into());
    }
    Ok(actual.clone())
}

#[derive(Debug, PartialEq, Eq)]
struct Badging {
    package: String,
    version_name: String,
    version_code: String,
    abis: Vec<String>,
}

fn parse_badging(output: &str) -> Result<Badging> {
    let package_line = output
        .lines()
        .find_map(|line| line.trim().strip_prefix("package:"))
        .ok_or("aapt2 dump badging output is missing the package: line.")?;
    let package = quoted_field(package_line, "name")
        .ok_or("aapt2 dump badging package: line is missing name.")?;
    let version_name = quoted_field(package_line, "versionName")
        .ok_or("aapt2 dump badging package: line is missing versionName.")?;
    let version_code = quoted_field(package_line, "versionCode")
        .ok_or("aapt2 dump badging package: line is missing versionCode.")?;

    let mut abis = Vec::new();
    for line in output.lines() {
        if let Some(rest) = line.trim().strip_prefix("native-code:") {
            abis.extend(single_quoted_tokens(rest));
        }
    }
    if abis.is_empty() {
        return Err("aapt2 dump badging output is missing native-code ABI information.".into());
    }
    Ok(Badging {
        package,
        version_name,
        version_code,
        abis,
    })
}

fn quoted_field(line: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}='");
    for token in line.split_whitespace() {
        if let Some(rest) = token.strip_prefix(&prefix) {
            if let Some(value) = rest.strip_suffix('\'') {
                return Some(value.to_owned());
            }
        }
    }
    // Fallback for values that contain spaces inside single quotes.
    let (_, rest) = line.split_once(&prefix)?;
    let (value, _) = rest.split_once('\'')?;
    Some(value.to_owned())
}

fn single_quoted_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some((_, after_open)) = rest.split_once('\'') {
        let Some((value, after_close)) = after_open.split_once('\'') else {
            break;
        };
        tokens.push(value.to_owned());
        rest = after_close;
    }
    tokens
}

/// The `## Android` section appended to a GitHub release's notes.
pub fn android_notes_section(version: &str) -> String {
    let asset = apk_name(version);
    let url = format!("https://github.com/{REPOSITORY}/releases/download/v{version}/{asset}");
    format!(
        "## Android\n\n[Download the signed APK for ARM64 phones]({url}) running Android 8.0 or later.\n"
    )
}

/// Appends the `## Android` section to `body` once. Rerunning on notes that
/// already contain a `## Android` heading returns them unchanged.
pub fn append_android_notes(body: &str, version: &str) -> String {
    if body.lines().any(|line| line.trim() == "## Android") {
        return body.to_owned();
    }
    let section = android_notes_section(version);
    let trimmed = body.trim_end();
    if trimmed.is_empty() {
        section
    } else {
        format!("{trimmed}\n\n{section}")
    }
}
