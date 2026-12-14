//! Verify a CI runtime archive before it is drafted or signed: its file
//! manifest, identity and executables, without unpacking or running it.
use super::*;
use flate2::read::MultiGzDecoder;
use std::collections::BTreeSet;

const BINARIES: [&str; 2] = ["bin/minarbot-server", "bin/minarbot-launcher"];

// The target is recorded in the archive name, not in release.json. Check both
// executables before signing a download for that platform.
fn check_binary(header: &[u8], target: &str) -> Result<()> {
    let machine = match target {
        "linux-x86_64" => header.starts_with(b"\x7fELF\x02\x01") && header[18..] == [62, 0],
        "linux-aarch64" => header.starts_with(b"\x7fELF\x02\x01") && header[18..] == [183, 0],
        "macos-x86_64" => header.starts_with(b"\xcf\xfa\xed\xfe\x07\x00\x00\x01"),
        "macos-aarch64" => header.starts_with(b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01"),
        _ => false,
    };
    if !machine {
        return Err(format!("Wrong executable for {target}.").into());
    }
    Ok(())
}

/// Hash the contents without unpacking or executing a downloaded runtime.
pub(super) fn verify(path: &Path, target: &str) -> Result<Identity> {
    let stream = MultiGzDecoder::new(File::open(path)?).take((2 << 30) + 1);
    let mut archive = tar::Archive::new(stream);
    let mut files = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut metadata = None;
    let mut package = Value::Null;
    for entry in archive.entries()?.raw(true) {
        let mut entry = entry?;
        let path = entry.path()?;
        let name = path.to_str().ok_or("Invalid runtime path.")?;
        let name = name.strip_prefix("./").unwrap_or(name);
        let kind = entry.header().entry_type();
        if kind.is_dir() && name.is_empty() {
            continue;
        }
        let name = name.trim_end_matches('/').to_owned();
        if name.split('/').any(|part| ["", ".", ".."].contains(&part))
            || name.chars().any(|c| c.is_control() || c == '\\')
            || !seen.insert(name.clone())
            || seen.len() > 100_000
        {
            return Err("Invalid runtime archive path.".into());
        }
        if kind.is_dir() && entry.size() == 0 {
            continue;
        }
        if !kind.is_file() {
            return Err("Only regular files and directories are allowed in runtimes.".into());
        }
        if (name == "release.json" || name == "package.json") && entry.size() > 8 << 20 {
            return Err("Oversized runtime metadata.".into());
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        match name.as_str() {
            "release.json" => {
                metadata = Some(serde_json::from_slice::<Value>(&bytes)?);
                continue;
            }
            "package.json" => package = serde_json::from_slice(&bytes)?,
            _ => {}
        }
        if BINARIES.contains(&name.as_str()) {
            if entry.header().mode()? & 0o111 == 0 {
                return Err(format!("{name} is not executable.").into());
            }
            check_binary(bytes.get(..20).ok_or("Truncated executable.")?, target)?;
        }
        if target.starts_with("linux-") {
            crate::glibc::check(&format!("{target}:{name}"), &bytes)?;
        }
        files.insert(name, format!("{:x}", Sha256::digest(&bytes)));
    }
    // Finish the gzip stream so a truncated trailer also fails verification.
    let mut stream = archive.into_inner();
    let mut tail = [0; 8192];
    loop {
        let n = stream.read(&mut tail)?;
        if n == 0 {
            break;
        }
        if tail[..n].iter().any(|b| *b != 0) {
            return Err("Unexpected data after runtime archive.".into());
        }
    }
    let metadata = metadata.ok_or("Missing runtime release.json.")?;
    let identity: Identity = serde_json::from_value(metadata.clone())?;
    if stream.limit() == 0
        || !BINARIES.iter().all(|name| files.contains_key(*name))
        || package["version"] != identity.version
        || metadata != release::ci_metadata(identity.clone(), files)?
    {
        return Err(format!("Invalid runtime or file manifest for {target}.").into());
    }
    Ok(identity)
}
