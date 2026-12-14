//! How a browser that is not the local owner shows it was paired: the device
//! cookie each install sets, and the access it grants.
use super::*;

/// The device cookie name Stable uses, and Nightly used before it had its own.
const SHARED_COOKIE: &str = "__Host-minarbot-device";

/// The device cookie of an install of `channel`. Stable and Nightly can serve
/// one host on two ports, and a browser keeps one cookie per name and host
/// whatever the port, so each channel names its own.
fn cookie_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => SHARED_COOKIE,
        Channel::Nightly => "__Host-minarbot-nightly-device",
    }
}

#[derive(Clone)]
pub(crate) struct BrowserAccess {
    pub(super) local: bool,
    pub(super) hash: Option<String>,
    /// A Nightly device token the browser still sends under the shared name,
    /// to be sent back under Nightly's own.
    carried: Option<String>,
}

/// The one device token `request` sends under cookie `name`.
fn device_token(request: &Request, name: &str) -> Option<String> {
    let mut cookies = request
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter_map(|(key, value)| (key == name).then_some(value));
    cookies
        .next()
        .filter(|value| {
            cookies.next().is_none()
                && value.len() == 43
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        .map(str::to_owned)
}

impl BrowserAccess {
    pub(super) fn from_request(local: bool, request: &Request, channel: Channel) -> Self {
        let own = device_token(request, cookie_name(channel));
        // A browser Nightly paired before it had its own cookie still sends
        // the shared one, which may as well hold Stable's token.
        let carried = own
            .is_none()
            .then(|| device_token(request, SHARED_COOKIE))
            .flatten()
            .filter(|_| cookie_name(channel) != SHARED_COOKIE);
        let hash = own.as_deref().or(carried.as_deref()).map(db::digest);
        Self {
            local,
            hash,
            carried,
        }
    }

    /// Whether the browser sent this install's device cookie, admitted or
    /// not. A shared cookie this install does not admit belongs to the other
    /// channel.
    pub(super) fn presented(&self) -> bool {
        self.hash.is_some() && self.carried.is_none()
    }

    /// Sends a carried token back under this install's own cookie name, once
    /// it admitted the browser.
    pub(super) fn carry_over(&self, response: &mut Response, channel: Channel) -> Result<()> {
        match &self.carried {
            Some(token) => set_cookies(response, channel, token, store::COOKIE_AGE / 1000),
            None => Ok(()),
        }
    }

    pub(super) fn device(&self, db: &Connection, now: i64, seen: bool) -> Result<Option<String>> {
        self.hash
            .as_ref()
            .map(|hash| store::device(db, hash, now, seen))
            .transpose()
            .map(Option::flatten)
    }

    pub(crate) fn paired(&self, db: &Connection, now: i64) -> Result<bool> {
        Ok(self.device(db, now, false)?.is_some())
    }

    pub(super) fn admitted(&self, db: &Connection, now: i64, seen: bool) -> Result<bool> {
        Ok(self.local || !store::required(db)? || self.device(db, now, seen)?.is_some())
    }

    /// The access of the browser that sent `request`, which the gate records
    /// for a browser that is not the local owner.
    pub(crate) fn of(request: &Request) -> Option<Self> {
        request.extensions().get::<Self>().cloned()
    }

    /// Runs `connection` until it ends or `access` is denied, so revoking a
    /// device also ends the sockets it still has open.
    pub(crate) async fn hold<F: std::future::Future<Output = ()>>(
        access: Option<Self>,
        state: AppState,
        connection: F,
    ) {
        match access {
            Some(access) => tokio::select! {
                () = connection => {}
                () = access.wait_until_denied(&state) => {}
            },
            None => connection.await,
        }
    }

    pub(crate) async fn wait_until_denied(&self, state: &AppState) {
        let mut changes = state.events.subscribe();
        let mut clock = tokio::time::interval(Duration::from_secs(15));
        loop {
            let admitted = state.database.lock().ok().is_some_and(|db| {
                self.admitted(&db.connection, state.config.now(), false)
                    .unwrap_or(false)
            });
            if !admitted {
                return;
            }
            tokio::select! {
                _ = async {
                    while let Ok(event) = changes.recv().await {
                        if event == "browser-pairing" { break; }
                    }
                } => {},
                _ = clock.tick() => {},
            }
        }
    }
}

pub(super) fn set_cookies(
    response: &mut Response,
    channel: Channel,
    token: &str,
    age: i64,
) -> Result<()> {
    let cookie = HeaderValue::from_str(&format!(
        "{}={token}; Path=/; Max-Age={age}; HttpOnly; Secure; SameSite=Strict",
        cookie_name(channel)
    ))
    .map_err(|_| Failure::storage())?;
    response.headers_mut().append(header::SET_COOKIE, cookie);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_cookie_is_host_only_and_secure() -> Result<()> {
        for (channel, name) in [
            (Channel::Stable, "__Host-minarbot-device"),
            (Channel::Nightly, "__Host-minarbot-nightly-device"),
        ] {
            let mut response = ().into_response();
            set_cookies(&mut response, channel, "token", 10)?;
            let cookies = response.headers().get_all(header::SET_COOKIE);
            let mut cookies = cookies.iter();
            let cookie = cookies.next().ok_or_else(Failure::storage)?;
            assert_eq!(
                cookie,
                format!("{name}=token; Path=/; Max-Age=10; HttpOnly; Secure; SameSite=Strict")
                    .as_str()
            );
            assert!(cookies.next().is_none());
        }
        Ok(())
    }

    /// Stable and Nightly on one host each read only their own sign-in, and
    /// a browser Nightly paired under the shared name keeps working and gets
    /// Nightly's own cookie.
    #[test]
    fn each_channel_reads_its_own_device_cookie() -> Result<()> {
        let (stable, nightly) = ("s".repeat(43), "n".repeat(43));
        let request = |cookie: String| {
            Request::builder()
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .map_err(|_| Failure::storage())
        };
        let both = request(format!(
            "__Host-minarbot-device={stable}; __Host-minarbot-nightly-device={nightly}"
        ))?;
        for (channel, token) in [(Channel::Stable, &stable), (Channel::Nightly, &nightly)] {
            let access = BrowserAccess::from_request(false, &both, channel);
            assert_eq!(access.hash, Some(db::digest(token)));
            assert!(access.presented() && access.carried.is_none());
        }

        let shared = request(format!("__Host-minarbot-device={nightly}"))?;
        let access = BrowserAccess::from_request(false, &shared, Channel::Nightly);
        assert_eq!(access.hash, Some(db::digest(&nightly)));
        assert!(!access.presented(), "a shared cookie may be Stable's");
        let mut response = ().into_response();
        access.carry_over(&mut response, Channel::Nightly)?;
        assert_eq!(
            response.headers().get(header::SET_COOKIE).ok_or_else(Failure::storage)?,
            format!(
                "__Host-minarbot-nightly-device={nightly}; Path=/; Max-Age={}; HttpOnly; Secure; SameSite=Strict",
                store::COOKIE_AGE / 1000
            )
            .as_str()
        );
        let stable_access = BrowserAccess::from_request(false, &shared, Channel::Stable);
        let mut untouched = ().into_response();
        stable_access.carry_over(&mut untouched, Channel::Stable)?;
        assert!(stable_access.presented() && untouched.headers().is_empty());
        Ok(())
    }
}
