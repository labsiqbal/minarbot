use super::health::{failed_status, MAX_STALE_AGE_MS};
use super::pairing::code_from;
use super::requests::probe_timeout;
use super::{code, machine_origin, PAIRING_CODE_ALPHABET, PAIRING_CODE_LENGTH};
use crate::computer::{error, Result};
use crate::updates::PeerError;

#[test]
fn machine_status_ages_out_timeout_and_keeps_authorization_failures_distinct() -> Result<()> {
    let seen = Some(1_000);
    let expires = 1_000 + MAX_STALE_AGE_MS;
    let timeout = probe_timeout();
    assert_eq!(failed_status(&timeout, "online", seen, 31_000), "stale");
    assert_eq!(failed_status(&timeout, "stale", seen, expires), "stale");
    assert_eq!(
        failed_status(&timeout, "stale", seen, expires + 1),
        "offline"
    );
    assert_eq!(failed_status(&timeout, "offline", None, expires), "offline");
    assert_eq!(
        failed_status(&timeout, "unauthorized", seen, expires),
        "unauthorized"
    );
    for status in [401, 409] {
        assert_eq!(
            failed_status(
                &error(status, "Authorization failed."),
                "stale",
                seen,
                expires
            ),
            "unauthorized"
        );
    }
    assert_eq!(
        failed_status(
            &PeerError::ConnectionLost.failure(),
            "online",
            seen,
            expires
        ),
        "offline"
    );
    Ok(())
}

#[test]
fn peer_origins_require_https_or_loopback_without_url_extras() -> Result<()> {
    for origin in [
        "http://example.test",
        "https://user:pass@machine.example.test",
        "https://host/path",
        "https://host?x=1",
        "https://host#x",
        "https://host\\evil",
        " https://host",
        "https://host?",
        "https://host#",
    ] {
        assert!(machine_origin(origin).is_err(), "{origin}");
    }
    for origin in ["https://machine.example.test:4317", "http://[::1]:1234"] {
        assert_eq!(machine_origin(origin)?, origin);
    }
    Ok(())
}

#[test]
fn pairing_codes_use_every_letter_equally_and_stay_redeemable() -> Result<()> {
    // Every byte value, 12 at a time, stands in for the random source.
    let bytes: Vec<u8> = (0..=u8::MAX).collect();
    let mut counts = [0usize; PAIRING_CODE_ALPHABET.len()];
    let mut letters = 0;
    for chunk in bytes.chunks(PAIRING_CODE_LENGTH) {
        let mut input = [0; PAIRING_CODE_LENGTH];
        input[..chunk.len()].copy_from_slice(chunk);
        let generated = code_from(input);
        assert_eq!(code(&serde_json::json!(generated))?, generated);
        for letter in generated.bytes().take(chunk.len()) {
            let index = PAIRING_CODE_ALPHABET
                .iter()
                .position(|&a| a == letter)
                .ok_or_else(|| error(500, "letter outside the alphabet"))?;
            counts[index] += 1;
            letters += 1;
        }
    }
    assert_eq!(letters, 256);
    let even = 256 / PAIRING_CODE_ALPHABET.len();
    for (letter, count) in PAIRING_CODE_ALPHABET.iter().zip(counts) {
        assert_eq!(count, even, "letter {}", char::from(*letter));
    }
    // Codes issued before this change, codes with Z, and lowercase input all redeem.
    for old in [
        "23456789ABCD",
        "abcdefghjkmn",
        "PQRSTUVWXY22",
        "ZZZZZZZZZZZZ",
    ] {
        assert_eq!(code(&serde_json::json!(old))?, old.to_ascii_uppercase());
    }
    for bad in ["0OIL23456789", "23456789ABC", "23456789ABCDE", ""] {
        assert!(code(&serde_json::json!(bad)).is_err(), "{bad}");
    }
    Ok(())
}
