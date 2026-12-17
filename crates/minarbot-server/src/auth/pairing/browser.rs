//! How a browser that is not the local owner shows it was paired: the device
//! cookie each install sets, and the access it grants.
use super::*;

/// The device cookie Minarbot sets for a paired browser.
const DEVICE_COOKIE: &str = "__Host-minarbot-device";

#[derive(Clone)]
pub(crate) struct BrowserAccess {
    pub(super) local: bool,
    pub(super) hash: Option<String>,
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
    pub(super) fn from_request(local: bool, request: &Request) -> Self {
        let hash = device_token(request, DEVICE_COOKIE)
            .as_deref()
            .map(db::digest);
        Self { local, hash }
    }

    /// Whether the browser sent a device cookie, admitted or not.
    pub(super) fn presented(&self) -> bool {
        self.hash.is_some()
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

pub(super) fn set_cookies(response: &mut Response, token: &str, age: i64) -> Result<()> {
    let cookie = HeaderValue::from_str(&format!(
        "{DEVICE_COOKIE}={token}; Path=/; Max-Age={age}; HttpOnly; Secure; SameSite=Strict",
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
        let mut response = ().into_response();
        set_cookies(&mut response, "token", 10)?;
        let cookies = response.headers().get_all(header::SET_COOKIE);
        let mut cookies = cookies.iter();
        let cookie = cookies.next().ok_or_else(Failure::storage)?;
        assert_eq!(
            cookie,
            "__Host-minarbot-device=token; Path=/; Max-Age=10; HttpOnly; Secure; SameSite=Strict"
        );
        assert!(cookies.next().is_none());
        Ok(())
    }

    #[test]
    fn reads_single_valid_device_cookie() -> Result<()> {
        let token = "s".repeat(43);
        let request = Request::builder()
            .header(header::COOKIE, format!("__Host-minarbot-device={token}"))
            .body(Body::empty())
            .map_err(|_| Failure::storage())?;
        let access = BrowserAccess::from_request(false, &request);
        assert_eq!(access.hash, Some(db::digest(&token)));
        assert!(access.presented());
        Ok(())
    }
}
