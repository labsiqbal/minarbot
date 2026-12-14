//! The keys a backup carries, sealed under the passphrase the owner chooses
//! when taking it.
//!
//! Argon2id (RFC 9106, version 0x13) turns the passphrase and a random 16-byte
//! salt into a 32-byte key with 64 MiB of memory, 3 passes and 1 lane.
//! AES-256-GCM seals the key bundle with that key under a random 96-bit nonce.
//! The backup's manifest is the associated data, so a sealed key section only
//! opens inside the backup it was made for. A section that does not open means
//! a wrong passphrase once the archive's own checksum shows its bytes are the
//! ones that were written, which a restore checks before it says so.

use argon2::{Algorithm, Argon2, Block, Params, Version};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use serde_json::{json, Value};
use zeroize::{Zeroize, Zeroizing};

pub const MEMORY_KIB: u32 = 64 * 1024;
pub const PASSES: u32 = 3;
pub const LANES: u32 = 1;
/// The most memory a backup may ask for when it is opened, so a crafted file
/// cannot make a restore allocate without bound.
const MOST_MEMORY_KIB: u32 = 1024 * 1024;
pub const SHORTEST_PASSPHRASE: usize = 8;
pub const LONGEST_PASSPHRASE: usize = 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    WrongPassphrase,
    Invalid,
}

fn random<const N: usize>() -> Result<[u8; N], OpenError> {
    let mut bytes = [0; N];
    getrandom::getrandom(&mut bytes).map_err(|_| OpenError::Invalid)?;
    Ok(bytes)
}

fn derive(
    passphrase: &str,
    salt: &[u8],
    memory: u32,
    passes: u32,
    lanes: u32,
) -> Result<Zeroizing<[u8; 32]>, OpenError> {
    let params = Params::new(memory, passes, lanes, Some(32)).map_err(|_| OpenError::Invalid)?;
    let mut blocks = vec![Block::new(); params.block_count()];
    let mut key = Zeroizing::new([0u8; 32]);
    let result = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(passphrase.as_bytes(), salt, &mut key[..], &mut blocks);
    for block in &mut blocks {
        block.zeroize();
    }
    result.map_err(|_| OpenError::Invalid)?;
    Ok(key)
}

fn cipher(key: &[u8; 32]) -> Result<LessSafeKey, OpenError> {
    Ok(LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, key).map_err(|_| OpenError::Invalid)?,
    ))
}

pub fn valid_passphrase(passphrase: &str) -> bool {
    let length = passphrase.chars().count();
    (SHORTEST_PASSPHRASE..=LONGEST_PASSPHRASE).contains(&length)
}

/// Seals `plain` under `passphrase`, bound to `context` (the manifest bytes).
pub fn seal(passphrase: &str, context: &[u8], plain: &[u8]) -> Result<Value, OpenError> {
    let salt = random::<16>()?;
    let nonce = random::<12>()?;
    let key = derive(passphrase, &salt, MEMORY_KIB, PASSES, LANES)?;
    let mut sealed = plain.to_vec();
    cipher(&key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(context),
            &mut sealed,
        )
        .map_err(|_| OpenError::Invalid)?;
    Ok(json!({
        "kdf": "argon2id", "version": 19, "memoryKib": MEMORY_KIB, "passes": PASSES,
        "lanes": LANES, "salt": B64.encode(salt), "cipher": "aes-256-gcm",
        "nonce": B64.encode(nonce), "sealed": B64.encode(sealed),
    }))
}

/// Opens a section made by [`seal`].
pub fn open(
    passphrase: &str,
    context: &[u8],
    section: &Value,
) -> Result<Zeroizing<Vec<u8>>, OpenError> {
    let number = |name: &str| {
        section[name]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(OpenError::Invalid)
    };
    let bytes = |name: &str| {
        section[name]
            .as_str()
            .and_then(|value| B64.decode(value).ok())
            .ok_or(OpenError::Invalid)
    };
    let (memory, passes, lanes) = (number("memoryKib")?, number("passes")?, number("lanes")?);
    if section["kdf"] != "argon2id"
        || section["version"] != 19
        || section["cipher"] != "aes-256-gcm"
        || memory > MOST_MEMORY_KIB
        || !(1..=16).contains(&passes)
        || !(1..=16).contains(&lanes)
    {
        return Err(OpenError::Invalid);
    }
    let salt = bytes("salt")?;
    let nonce: [u8; 12] = bytes("nonce")?.try_into().map_err(|_| OpenError::Invalid)?;
    let mut sealed = Zeroizing::new(bytes("sealed")?);
    if salt.len() < 16 || sealed.len() < 16 {
        return Err(OpenError::Invalid);
    }
    let key = derive(passphrase, &salt, memory, passes, lanes)?;
    let length = cipher(&key)?
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(context),
            &mut sealed,
        )
        .map_err(|_| OpenError::WrongPassphrase)?
        .len();
    sealed.truncate(length);
    Ok(sealed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_right_passphrase_opens_and_a_wrong_one_is_named() -> Result<(), String> {
        let sealed = seal("correct horse", b"manifest", b"keys").map_err(|e| format!("{e:?}"))?;
        let opened = open("correct horse", b"manifest", &sealed).map_err(|e| format!("{e:?}"))?;
        assert_eq!(opened.as_slice(), b"keys");
        assert_eq!(
            open("wrong horse", b"manifest", &sealed).err(),
            Some(OpenError::WrongPassphrase)
        );
        assert_eq!(sealed["memoryKib"], 65536);
        assert_eq!(sealed["passes"], 3);
        assert!(!sealed.to_string().contains("keys"));
        Ok(())
    }

    #[test]
    fn a_section_opens_only_with_its_own_manifest() -> Result<(), String> {
        let sealed = seal("correct horse", b"manifest", b"keys").map_err(|e| format!("{e:?}"))?;
        assert!(open("correct horse", b"other manifest", &sealed).is_err());
        Ok(())
    }

    #[test]
    fn a_crafted_section_cannot_ask_for_unbounded_work() -> Result<(), String> {
        let mut sealed = seal("correct horse", b"m", b"k").map_err(|e| format!("{e:?}"))?;
        sealed["memoryKib"] = json!(MOST_MEMORY_KIB + 1);
        assert_eq!(
            open("correct horse", b"m", &sealed).err(),
            Some(OpenError::Invalid)
        );
        sealed["memoryKib"] = json!(MEMORY_KIB);
        sealed["passes"] = json!(1000);
        assert_eq!(
            open("correct horse", b"m", &sealed).err(),
            Some(OpenError::Invalid)
        );
        Ok(())
    }
}
