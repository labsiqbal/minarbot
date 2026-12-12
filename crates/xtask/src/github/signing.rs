use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use nix::libc::{O_NOFOLLOW, O_NONBLOCK};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt};

pub(super) struct Signer(Ed25519KeyPair);
impl Signer {
    pub(super) fn read(path: &Path, public_key: &[u8]) -> Result<Self> {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(path)?;
        let stat = file.metadata()?;
        if !stat.is_file() || stat.permissions().mode() & 0o7777 != 0o600 {
            return Err("Signing key must be a regular file with mode 0600.".into());
        }
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        let invalid = "Could not read an Ed25519 private key from the signing key file.";
        let pem = text
            .trim()
            .strip_prefix("-----BEGIN PRIVATE KEY-----")
            .and_then(|text| text.strip_suffix("-----END PRIVATE KEY-----"))
            .ok_or(invalid)?;
        let der = STANDARD
            .decode(pem.split_whitespace().collect::<String>())
            .map_err(|_| invalid)?;
        let key = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der).map_err(|_| invalid)?;
        if key.public_key().as_ref() != public_key {
            return Err("Signing key does not match the Minarbot release public key.".into());
        }
        Ok(Self(key))
    }

    fn sign(&self, bytes: &[u8]) -> String {
        STANDARD.encode(self.0.sign(bytes).as_ref())
    }
}

pub(super) fn signed_pair(
    directory: &Path,
    names: [&str; 2],
    value: &Value,
    signer: &Signer,
    cached: bool,
) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let signature = signer.sign(&bytes);
    let manifest = directory.join(names[0]);
    let signature_path = directory.join(names[1]);
    if cached {
        if fs::read(manifest)? != bytes || fs::read(signature_path)? != signature.as_bytes() {
            return Err("Cached signed release assets changed.".into());
        }
    } else {
        files::durable(&manifest, &bytes)?;
        files::durable(&signature_path, signature.as_bytes())?;
    }
    Ok(())
}
