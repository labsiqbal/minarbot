use super::health::{failed_status, MAX_STALE_AGE_MS};
use super::machine_origin;
use super::requests::probe_timeout;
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
