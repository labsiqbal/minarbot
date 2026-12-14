//! Who sent a request, and how many failed attempts that caller has made.
//!
//! Limits on failed sign-ins and pairing attempts count per caller, so one
//! caller's mistakes never lock out another caller or the owner.

use crate::sync::Mutex;
use axum::{extract::ConnectInfo, http::HeaderMap};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

/// Callers one limit tracks at once. Past this, the caller whose window
/// started first is forgotten.
const TRACKED: usize = 4096;

/// The caller of a request with these headers from `peer`: the peer's
/// address, or, for a request Tailscale Serve forwarded from loopback, the
/// address Serve appended to `X-Forwarded-For`. An IPv6 address outside the
/// tailnet counts by its /64 network, which one host can fill with addresses.
pub(crate) fn caller(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    let Some(peer) = peer else {
        return "internal".to_owned();
    };
    let forwarded = peer
        .ip()
        .is_loopback()
        .then(|| {
            headers
                .get_all("x-forwarded-for")
                .iter()
                .filter_map(|value| value.to_str().ok())
                .flat_map(|value| value.split(','))
                .next_back()
                .and_then(|last| last.trim().parse::<IpAddr>().ok())
        })
        .flatten();
    match forwarded.unwrap_or(peer.ip()) {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) if tailnet(ip) || ip.is_loopback() => ip.to_string(),
        IpAddr::V6(ip) => {
            let [a, b, c, d, ..] = ip.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
    }
}

/// The caller of `request`, as [`caller`] defines it.
pub(crate) fn of(request: &axum::extract::Request) -> String {
    caller(
        request.headers(),
        request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0),
    )
}

/// Tailscale gives each node one address in fd7a:115c:a1e0::/48.
fn tailnet(ip: std::net::Ipv6Addr) -> bool {
    let [a, b, c, ..] = ip.segments();
    (a, b, c) == (0xfd7a, 0x115c, 0xa1e0)
}

/// Attempts per caller within a fixed window that starts at its first
/// attempt.
pub(crate) struct Attempts {
    window: Duration,
    limit: u32,
    callers: Mutex<HashMap<String, (Instant, u32)>>,
}

impl Attempts {
    pub(crate) fn new(window: Duration, limit: u32) -> Self {
        Self {
            window,
            limit,
            callers: Mutex::default(),
        }
    }

    /// Counts one attempt by `caller` and says whether it is within the
    /// limit.
    pub(crate) fn admit(&self, caller: &str) -> bool {
        self.admit_at(caller, Instant::now())
    }

    fn admit_at(&self, caller: &str, now: Instant) -> bool {
        let mut callers = self.callers.lock();
        if !callers.contains_key(caller) && callers.len() >= TRACKED {
            callers.retain(|_, (start, _)| now.duration_since(*start) < self.window);
            if callers.len() >= TRACKED {
                if let Some(oldest) = callers
                    .iter()
                    .min_by_key(|(_, (start, _))| *start)
                    .map(|(key, _)| key.clone())
                {
                    callers.remove(&oldest);
                }
            }
        }
        let entry = callers.entry(caller.to_owned()).or_insert((now, 0));
        if now.duration_since(entry.0) >= self.window {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(1);
        entry.1 <= self.limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    type Result = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_callers_attempts_are_counted_for_that_caller_only() -> Result {
        let attempts = Attempts::new(Duration::from_secs(60), 3);
        let start = Instant::now();
        for _ in 0..3 {
            assert!(attempts.admit_at("10.0.0.1", start));
        }
        assert!(!attempts.admit_at("10.0.0.1", start));
        assert!(attempts.admit_at("10.0.0.2", start));
        let later = start + Duration::from_secs(60);
        assert!(attempts.admit_at("10.0.0.1", later));
        Ok(())
    }

    #[test]
    fn tracking_many_callers_stays_bounded() -> Result {
        let attempts = Attempts::new(Duration::from_secs(60), 1);
        let now = Instant::now();
        for n in 0..(TRACKED + 10) {
            attempts.admit_at(&n.to_string(), now);
        }
        assert!(attempts.callers.lock().len() <= TRACKED);
        Ok(())
    }

    #[test]
    fn callers_are_told_apart_by_address() -> Result {
        let peer =
            |ip: &str| -> std::result::Result<Option<SocketAddr>, Box<dyn std::error::Error>> {
                Ok(Some(SocketAddr::new(ip.parse()?, 40000)))
            };
        let none = HeaderMap::new();
        assert_eq!(caller(&none, peer("192.0.2.7")?), "192.0.2.7");
        assert_eq!(caller(&none, None), "internal");
        // One host's IPv6 addresses share a /64; tailnet nodes do not.
        assert_eq!(
            caller(&none, peer("2001:db8:1:2::5")?),
            caller(&none, peer("2001:db8:1:2:aaaa::9")?)
        );
        assert_ne!(
            caller(&none, peer("fd7a:115c:a1e0:ab12::1")?),
            caller(&none, peer("fd7a:115c:a1e0:ab12::2")?)
        );
        // Tailscale Serve reaches Minarbot from loopback and appends the
        // node's address; only that last hop counts.
        let mut served = HeaderMap::new();
        served.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.9, 100.64.0.7"),
        );
        assert_eq!(caller(&served, peer("127.0.0.1")?), "100.64.0.7");
        assert_eq!(caller(&served, peer("192.0.2.7")?), "192.0.2.7");
        Ok(())
    }
}
