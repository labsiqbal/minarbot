use super::*;
use axum::{
    http::{header, HeaderValue, StatusCode},
    response::IntoResponse,
};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::Duration,
};

const MAX_LOGO_BYTES: usize = 131_072;
const LOGO_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox";

type CachedLogo = Option<(String, Vec<u8>)>;
static LOGO_CACHE: OnceLock<Mutex<HashMap<String, CachedLogo>>> = OnceLock::new();

fn api_origin(base: &str) -> &str {
    base.strip_suffix("/api/v3.1")
        .or_else(|| base.strip_suffix("/api/v3"))
        .unwrap_or(base)
}

fn extract_project_api_key(v: &Value) -> Option<String> {
    const FIELDS: &[&str] = &["api_key", "apiKey", "key", "token"];
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if let Some(s) = val.as_str() {
                    if FIELDS.contains(&k.as_str()) && s.starts_with("ak_") {
                        return Some(s.to_owned());
                    }
                }
            }
            for val in map.values() {
                if let Some(found) = extract_project_api_key(val) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(extract_project_api_key),
        _ => None,
    }
}

async fn resolve_user_api_key(
    client: &reqwest::Client,
    base: &str,
    timeout: Duration,
    user_key: &str,
) -> Result<String> {
    let origin = api_origin(base);
    let session_resp = client
        .get(format!("{origin}/api/v3/auth/session/info"))
        .header("x-user-api-key", user_key)
        .header("User-Agent", "Minarbot")
        .header("Accept", "application/json")
        .timeout(timeout)
        .send()
        .await
        .map_err(|_| {
            error(
                502,
                "Composio key verification failed. Check your connection and try again.",
            )
        })?;
    if !session_resp.status().is_success() {
        return Err(error(
            if matches!(session_resp.status().as_u16(), 401 | 403) {
                400
            } else {
                502
            },
            "Composio rejected this User API key (uak_… expired or revoked). Generate a fresh API key in platform.composio.dev -> Settings -> API Keys.",
        ));
    }
    let info = super::composio::read_json(session_resp, 65536).await?;
    let project_id = string(&info["project"], "id");
    let org_id = {
        let direct = string(&info["project"], "org_id");
        if direct.is_empty() {
            string(&info["project"]["org"], "id")
        } else {
            direct
        }
    };
    if project_id.is_empty() || org_id.is_empty() {
        return Err(error(
            502,
            "Composio session did not return a default project. Paste a Project API key (ak_…) from Project Settings -> API Keys.",
        ));
    }
    let create_resp = client
        .post(format!(
            "{origin}/api/v3/org/project/{project_id}/api_keys/create"
        ))
        .header("x-user-api-key", user_key)
        .header("x-org-id", org_id)
        .header("x-project-id", project_id)
        .header("User-Agent", "Minarbot")
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .timeout(timeout)
        .json(&json!({ "name": "Minarbot" }))
        .send()
        .await
        .map_err(|_| {
            error(
                502,
                "Composio project key creation failed. Paste a Project API key (ak_…) directly.",
            )
        })?;
    if !create_resp.status().is_success() {
        return Err(error(
            if matches!(create_resp.status().as_u16(), 401 | 403) {
                400
            } else {
                502
            },
            "Composio could not mint a Project API key from this User API key. Paste a Project API key (ak_…) from Project Settings -> API Keys.",
        ));
    }
    let created = super::composio::read_json(create_resp, 65536).await?;
    extract_project_api_key(&created).ok_or_else(|| {
        error(
            502,
            "Composio did not return an ak_ Project API key. Paste a Project API key (ak_…) from Project Settings -> API Keys.",
        )
    })
}

pub(super) async fn verify_and_resolve(
    client: &reqwest::Client,
    base: &str,
    timeout: Duration,
    candidate: &str,
) -> Result<String> {
    let resolved = if candidate.starts_with("uak_") {
        resolve_user_api_key(client, base, timeout, candidate).await?
    } else {
        candidate.to_owned()
    };
    let response = client
        .get(format!("{base}/toolkits/categories"))
        .header("x-api-key", &resolved)
        .header("User-Agent", "Minarbot")
        .timeout(timeout)
        .send()
        .await
        .map_err(|_| {
            error(
                502,
                "Composio key verification failed. Check your connection and try again.",
            )
        })?;
    if !response.status().is_success() {
        return Err(error(
            if matches!(response.status().as_u16(), 401 | 403) {
                400
            } else {
                502
            },
            "Composio could not verify this API key. Check that the key is active in platform.composio.dev -> Settings -> API Keys.",
        ));
    }
    Ok(resolved)
}

pub(super) async fn fetch_categories(
    client: &reqwest::Client,
    base: &str,
    timeout: Duration,
    key: &str,
) -> Result<Vec<Value>> {
    let response = client
        .get(format!("{base}/toolkits/categories"))
        .header("x-api-key", key)
        .header("User-Agent", "Minarbot")
        .timeout(timeout)
        .send()
        .await
        .map_err(|_| {
            error(
                502,
                "Composio request failed or exceeded its time, size, or JSON limits.",
            )
        })?;
    if !response.status().is_success() {
        return Err(error(
            502,
            format!(
                "Composio request failed (HTTP {}). Check server configuration and app access.",
                response.status().as_u16()
            ),
        ));
    }
    let mut value = super::composio::read_json(response, 8 * 1024 * 1024).await?;
    super::composio::redact(&mut value, key);
    let rows = value["items"]
        .as_array()
        .filter(|rows| rows.iter().all(Value::is_object))
        .ok_or_else(|| error(502, "Invalid Composio page."))?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        let Some(id) = row["id"].as_str().filter(|s| {
            !s.is_empty()
                && s.encode_utf16().count() <= 100
                && !s.chars().any(|c| c < ' ' || c == '\u{7f}')
        }) else {
            continue;
        };
        let Some(name) = row["name"].as_str().filter(|s| {
            !s.is_empty()
                && s.encode_utf16().count() <= 100
                && !s.chars().any(|c| c < ' ' || c == '\u{7f}')
        }) else {
            continue;
        };
        if seen.insert(id.to_owned()) {
            out.push(json!({ "id": id, "name": name }));
            if out.len() >= 12 {
                break;
            }
        }
    }
    Ok(out)
}

fn valid_logo_toolkit(toolkit: &str) -> bool {
    !toolkit.is_empty()
        && toolkit.len() <= 100
        && toolkit
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn valid_logo_content_type(raw: &str) -> Option<&'static str> {
    match raw.split(';').next()?.trim().to_ascii_lowercase().as_str() {
        "image/svg+xml" => Some("image/svg+xml"),
        "image/png" => Some("image/png"),
        "image/webp" => Some("image/webp"),
        "image/jpeg" => Some("image/jpeg"),
        "image/gif" => Some("image/gif"),
        _ => None,
    }
}

fn valid_logo_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    lower.contains("<svg")
        && !lower.contains("<script")
        && !lower.contains("javascript:")
        && !lower.contains("onload=")
        && !lower.contains("onerror=")
}

fn logo_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .user_agent("Minarbot")
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| error(502, "Logo client unavailable."))
}

fn logo_response(content_type: &str, bytes: Vec<u8>) -> Result<axum::response::Response> {
    let ct = HeaderValue::from_str(content_type)
        .map_err(|_| error(502, "Invalid logo content type."))?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, ct),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(LOGO_CSP),
            ),
        ],
        bytes,
    )
        .into_response())
}

fn cache_logo(toolkit: &str, entry: CachedLogo) {
    let cache = LOGO_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = match cache.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.len() >= 512 {
        guard.clear();
    }
    guard.insert(toolkit.to_owned(), entry);
}

pub(super) async fn logo(state: &AppState, toolkit: &str) -> Result<axum::response::Response> {
    if !valid_logo_toolkit(toolkit) {
        return Err(error(400, "Invalid toolkit."));
    }
    if std::env::var("MINARBOT_TEST_SERVER").as_deref() == Ok("rust")
        || state
            .config
            .connectors
            .composio
            .as_ref()
            .and_then(|c| c.base_url.as_ref())
            .is_some()
    {
        return Err(error(404, "Logo unavailable in test mode."));
    }
    let cached = {
        let cache = LOGO_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let guard = match cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.get(toolkit).cloned()
    };
    if let Some(entry) = cached {
        return match entry {
            Some((ct, bytes)) => logo_response(&ct, bytes),
            None => Err(error(404, "Logo not found.")),
        };
    }
    let mut response = logo_client()?
        .get(format!("https://logos.composio.dev/api/{toolkit}"))
        .send()
        .await
        .map_err(|_| error(404, "Logo unavailable."))?;
    if response.status() != reqwest::StatusCode::OK {
        cache_logo(toolkit, None);
        return Err(error(404, "Logo not found."));
    }
    let Some(content_type) = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(valid_logo_content_type)
    else {
        cache_logo(toolkit, None);
        return Err(error(404, "Logo not found."));
    };
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| error(404, "Logo unavailable."))?
    {
        if bytes.len() + chunk.len() > MAX_LOGO_BYTES {
            cache_logo(toolkit, None);
            return Err(error(404, "Logo not found."));
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() || (content_type == "image/svg+xml" && !valid_logo_svg(&bytes)) {
        cache_logo(toolkit, None);
        return Err(error(404, "Logo not found."));
    }
    cache_logo(toolkit, Some((content_type.to_owned(), bytes.clone())));
    logo_response(content_type, bytes)
}

fn pick_existing_auth_config(list: &Value) -> Option<String> {
    let items = list.get("items").and_then(Value::as_array)?;
    let valid = |item: &Value| -> Option<(u8, String)> {
        let status = string(item, "status").to_ascii_uppercase();
        if matches!(status.as_str(), "DISABLED" | "ARCHIVED" | "DELETED") {
            return None;
        }
        let id = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.encode_utf16().count() <= 160
                    && !s.chars().any(|c| c < ' ' || c == '\u{7f}')
            })?;
        let managed = item["is_composio_managed"].as_bool() == Some(true)
            || string(item, "type") == "use_composio_managed_auth";
        let oauth = string(item, "auth_scheme").eq_ignore_ascii_case("OAUTH2");
        let custom = string(item, "type").eq_ignore_ascii_case("custom");
        let rank = match (managed, oauth, custom) {
            (true, true, _) => 0,
            (true, false, _) => 1,
            (false, true, false) => 2,
            (false, false, false) => 3,
            _ => 4,
        };
        Some((rank, id.to_owned()))
    };
    items
        .iter()
        .filter_map(valid)
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, id)| id)
}

async fn resolve_auth_config(state: &AppState, target: &str) -> Result<String> {
    let info = super::composio::request(
        state,
        &format!("/toolkits/{}", super::composio::encode(target)),
        reqwest::Method::GET,
        None,
    )
    .await?;
    if !info["composio_managed_auth_schemes"]
        .as_array()
        .is_some_and(|a| a.iter().any(|s| s == "OAUTH2"))
    {
        return Err(error(
            409,
            "This app needs a custom authentication configuration. Managed OAuth is unavailable.",
        ));
    }
    let body = json!({
        "toolkit": { "slug": target },
        "auth_config": { "type": "use_composio_managed_auth", "credentials": {} }
    });
    let config =
        match super::composio::request(state, "/auth_configs", reqwest::Method::POST, Some(&body))
            .await
        {
            Ok(created) => {
                let id = created["auth_config"]["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                match id {
                    Some(id) => super::composio::bounded(&json!(id), 160)?.to_owned(),
                    None => {
                        let list = super::composio::request(
                            state,
                            &format!(
                                "/auth_configs?toolkit_slug={}",
                                super::composio::encode(target)
                            ),
                            reqwest::Method::GET,
                            None,
                        )
                        .await?;
                        pick_existing_auth_config(&list).ok_or_else(|| {
                            error(
                                502,
                                "Composio did not return an authentication configuration.",
                            )
                        })?
                    }
                }
            }
            Err(post_err) => {
                let existing = super::composio::request(
                    state,
                    &format!(
                        "/auth_configs?toolkit_slug={}",
                        super::composio::encode(target)
                    ),
                    reqwest::Method::GET,
                    None,
                )
                .await
                .ok()
                .and_then(|list| pick_existing_auth_config(&list));
                match existing {
                    Some(id) => id,
                    None => return Err(post_err),
                }
            }
        };
    super::composio::lock(state)?.connection.execute(
        "INSERT OR REPLACE INTO composio_auth_configs VALUES(?,?)",
        [target, config.as_str()],
    )?;
    Ok(config)
}

fn validate_redirect_url(raw: &Value) -> Result<String> {
    let text = super::composio::bounded(raw, 4000)?;
    let redirect = url::Url::parse(text)
        .map_err(|_| error(502, "Composio returned an invalid connect link."))?;
    if redirect.scheme() != "https"
        || !redirect.username().is_empty()
        || redirect.password().is_some()
        || !redirect
            .host_str()
            .is_some_and(|h| h == "composio.dev" || h.ends_with(".composio.dev"))
    {
        return Err(error(502, "Composio returned an invalid connect link."));
    }
    Ok(redirect.to_string())
}

pub(super) async fn connect(
    state: &AppState,
    target: &str,
    project: &str,
    id: &str,
    data: &Value,
) -> Result<Value> {
    let saved = {
        let guard = super::composio::lock(state)?;
        if let Some(prior) = super::composio::receipt(&guard.connection, id, data)? {
            return Ok(prior);
        }
        one(
            &guard.connection,
            "SELECT config FROM composio_auth_configs WHERE toolkit=?",
            [target],
        )?
        .map(|row| string(&row, "config").to_owned())
    };
    let (had_cached, mut config) = match saved {
        Some(cached) => (true, cached),
        None => (false, resolve_auth_config(state, target).await?),
    };
    let user = {
        let guard = super::composio::lock(state)?;
        let user = super::composio::identity(&guard.connection, project)?;
        super::composio::command(&guard.connection, id, data, || Ok(Value::Null))?;
        user
    };
    let link = match super::composio::request(
        state,
        "/connected_accounts/link",
        reqwest::Method::POST,
        Some(&json!({"user_id": user, "auth_config_id": config})),
    )
    .await
    {
        Ok(link) => link,
        Err(first_err) if had_cached => {
            super::composio::lock(state)?.connection.execute(
                "DELETE FROM composio_auth_configs WHERE toolkit=?",
                [target],
            )?;
            let refreshed = resolve_auth_config(state, target).await?;
            if refreshed == config {
                return Err(first_err);
            }
            config = refreshed;
            super::composio::request(
                state,
                "/connected_accounts/link",
                reqwest::Method::POST,
                Some(&json!({"user_id": user, "auth_config_id": config})),
            )
            .await?
        }
        Err(err) => return Err(err),
    };
    let redirect = validate_redirect_url(&link["redirect_url"])?;
    let result = json!({ "redirect_url": redirect });
    super::composio::lock(state)?.connection.execute(
        "UPDATE composio_commands SET result=? WHERE id=?",
        rusqlite::params![result.to_string(), id],
    )?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_nested_project_api_key_and_strips_api_suffix() {
        assert_eq!(
            api_origin("https://backend.composio.dev/api/v3.1"),
            "https://backend.composio.dev"
        );
        assert_eq!(api_origin("http://127.0.0.1:9999"), "http://127.0.0.1:9999");
        let payload = json!({
            "data": {
                "api_key": "ak_live_test_12345"
            }
        });
        assert_eq!(
            extract_project_api_key(&payload).as_deref(),
            Some("ak_live_test_12345")
        );
        assert!(extract_project_api_key(&json!({"key": "uak_wrong_kind"})).is_none());
    }

    #[test]
    fn validates_logo_toolkit_slug_and_svg_safety() {
        assert!(valid_logo_toolkit("gmail"));
        assert!(valid_logo_toolkit("google_calendar-2"));
        assert!(valid_logo_toolkit(&"a".repeat(100)));
        assert!(!valid_logo_toolkit(""));
        assert!(!valid_logo_toolkit(&"a".repeat(101)));
        assert!(!valid_logo_toolkit("Gmail"));
        assert!(!valid_logo_toolkit("../etc/passwd"));
        assert!(!valid_logo_toolkit("slack/icon"));
        assert!(!valid_logo_toolkit("slack?x=1"));

        assert_eq!(
            valid_logo_content_type("image/svg+xml; charset=utf-8"),
            Some("image/svg+xml")
        );
        assert_eq!(valid_logo_content_type("IMAGE/PNG"), Some("image/png"));
        assert_eq!(valid_logo_content_type("text/html"), None);

        assert!(valid_logo_svg(
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#181717" d="M0 0h24v24H0z"/></svg>"##
        ));
        assert!(!valid_logo_svg(b"<div>not an svg</div>"));
        assert!(!valid_logo_svg(&[0xff, 0xfe, 0xfd]));
        assert!(!valid_logo_svg(b"<svg><SCRIPT>alert(1)</script></svg>"));
        assert!(!valid_logo_svg(
            b"<svg><a href=\"JavaScript:alert(1)\"/></svg>"
        ));
        assert!(!valid_logo_svg(b"<svg onload=\"alert(1)\"></svg>"));
        assert!(!valid_logo_svg(b"<svg><image onerror=\"alert(1)\"/></svg>"));
    }

    #[test]
    fn picks_managed_oauth_auth_config_over_custom_or_disabled() {
        let list = json!({
            "items": [
                { "id": "ac_disabled", "status": "DISABLED", "is_composio_managed": true, "auth_scheme": "OAUTH2" },
                { "id": "ac_custom", "status": "ENABLED", "type": "custom", "is_composio_managed": false, "auth_scheme": "OAUTH2" },
                { "id": "ac_managed", "status": "ENABLED", "is_composio_managed": true, "auth_scheme": "OAUTH2" }
            ]
        });
        assert_eq!(
            pick_existing_auth_config(&list).as_deref(),
            Some("ac_managed")
        );
        assert!(pick_existing_auth_config(&json!({"items": []})).is_none());
    }

    #[test]
    fn validates_composio_redirect_hosts_and_rejects_userinfo_or_http() -> Result<()> {
        assert_eq!(
            validate_redirect_url(&json!("https://connect.composio.dev/link/abc"))?,
            "https://connect.composio.dev/link/abc"
        );
        assert!(validate_redirect_url(&json!("http://connect.composio.dev/link/abc")).is_err());
        assert!(
            validate_redirect_url(&json!("https://user@connect.composio.dev/link/abc")).is_err()
        );
        assert!(validate_redirect_url(&json!("https://evil.example/link/abc")).is_err());
        Ok(())
    }
}
