//! Runtime archives as the release workflow packs them, for the draft and
//! signing tests.
use super::*;

/// A runtime executable for `target`; Linux ones need `glibc`.
pub fn executable(target: &str, glibc: &str) -> Result<Vec<u8>> {
    Ok(match target {
        "linux-x86_64" => crate::glibc::tests::elf(62, &[glibc]),
        "linux-aarch64" => crate::glibc::tests::elf(183, &[glibc]),
        "macos-x86_64" | "macos-aarch64" => {
            let mut header = vec![0u8; 20];
            header[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
            header[4] = if target == "macos-x86_64" { 7 } else { 12 };
            header[7] = 1;
            header
        }
        _ => return Err("Invalid test target".into()),
    })
}

/// Packs a runtime for `target` built as `info` into `path`.
pub fn runtime(path: &Path, target: &str, info: &Identity, glibc: &str) -> Result<()> {
    let scratch = scratch("ci-runtime-")?;
    let stage = scratch.path();
    fs::create_dir(stage.join("bin"))?;
    for binary in ["minarbot-server", "minarbot-launcher"] {
        durable(
            &stage.join("bin").join(binary),
            &executable(target, glibc)?,
            0o755,
        )?;
    }
    fs::write(
        stage.join("package.json"),
        json!({"version": info.version}).to_string(),
    )?;
    let release = release::ci_metadata(info.clone(), files::manifest(stage)?)?;
    fs::write(stage.join("release.json"), serde_json::to_vec(&release)?)?;
    archive(stage, path)
}

/// A committed repository whose `app/package.json` holds `version`.
pub fn repository(version: &str) -> Result<tempfile::TempDir> {
    let root = scratch("ci-git-")?;
    let repo = root.path();
    fs::create_dir(repo.join("app"))?;
    fs::write(
        repo.join("app/package.json"),
        json!({"version": version}).to_string(),
    )?;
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
            "Fixture",
        ],
    )?;
    Ok(root)
}
