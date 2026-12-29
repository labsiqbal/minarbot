//! Git over HTTPS for a Computer in development mode. The Computer's Git talks plain HTTP to
//! this broker over its own proxy socket; the broker adds the project's token
//! on the way to the Git host. The token never enters the Computer, so nothing
//! running there can read it or keep it for another project.

use crate::computer::proxy::{denied, text_response};
use axum::body::Body;
use hyper::{header, Method, StatusCode};
use std::sync::Arc;
mod push;

/// The name `/etc/gitconfig` in the dev image rewrites Git hosts to.
pub(crate) const HOST: &str = "git.minarbot.invalid";

/// A Git host the broker reaches, the user name its tokens go with, and the
/// Environment names that hold one.
pub(crate) struct Forge {
    pub host: &'static str,
    user: &'static str,
    pub tokens: &'static [&'static str],
}

pub(crate) const FORGES: &[Forge] = &[
    Forge {
        host: "github.com",
        user: "x-access-token",
        tokens: &["GITHUB_TOKEN", "GH_TOKEN"],
    },
    Forge {
        host: "gitlab.com",
        user: "oauth2",
        tokens: &["GITLAB_TOKEN"],
    },
];

#[derive(PartialEq, Eq)]
pub(crate) struct Credential {
    pub token: String,
    pub prefixes: String,
}

/// Whether a request may use the project's token, asked for every request:
/// the token, nothing for an anonymous read, or the reason for a refusal.
pub(crate) type Access = Arc<
    dyn Fn(&'static Forge, &str, bool) -> std::result::Result<Option<Credential>, String>
        + Send
        + Sync,
>;

struct Target {
    forge: &'static Forge,
    repository: String,
    path: String,
    push: bool,
}

/// Accepts only the three requests of Git's smart HTTP protocol.
fn target(method: &Method, path: &str, query: Option<&str>) -> Option<Target> {
    let mut parts = path.strip_prefix('/')?.split('/');
    let host = parts.next()?;
    let forge = FORGES.iter().find(|forge| forge.host == host)?;
    let parts = parts.collect::<Vec<_>>();
    let service = |name: &str| match name {
        "git-upload-pack" => Some(false),
        "git-receive-pack" => Some(true),
        _ => None,
    };
    let (repository, push) = match parts.as_slice() {
        [repository @ .., "info", "refs"] if method == Method::GET => {
            (repository, service(query?.strip_prefix("service=")?)?)
        }
        [repository @ .., name] if method == Method::POST && query.is_none() => {
            (repository, service(name)?)
        }
        _ => return None,
    };
    let valid = |part: &&str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    if forge.host == "github.com" && repository.len() != 2 {
        return None;
    }
    ((2..=20).contains(&repository.len()) && repository.iter().all(valid)).then(|| {
        let name = repository.join("/").to_ascii_lowercase();
        Target {
            forge,
            repository: name.strip_suffix(".git").unwrap_or(&name).to_owned(),
            path: parts.join("/"),
            push,
        }
    })
}

/// Resolves only to public addresses, like the filtering proxy.
struct PublicOnly;
impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 443))
                .await?
                .collect::<Vec<_>>();
            if addresses.is_empty() || addresses.iter().any(|address| denied(address.ip())) {
                return Err("The Git host has no public address.".into());
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

pub(crate) fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(10))
        .dns_resolver(Arc::new(PublicOnly))
}

#[derive(Clone)]
pub(crate) struct Broker {
    pub access: Access,
    pub client: reqwest::Client,
}

const NO_TOKEN: &str = "This repository needs access. Ask the owner to check this project's Development and Environment settings.";
const REFUSED: &str = "The Git host refused this project's token. Ask the owner to check that it is valid and covers this repository.";

impl Broker {
    /// Git shows a plain-text error body to whoever ran it.
    pub(crate) async fn forward(
        &self,
        request: hyper::Request<hyper::body::Incoming>,
        url: &url::Url,
    ) -> hyper::Response<Body> {
        let Some(target) = target(request.method(), url.path(), url.query()) else {
            return text_response(403, "Only Git fetch and push are available here.");
        };
        let token = match (self.access)(target.forge, &target.repository, target.push) {
            Ok(token) => token,
            Err(reason) => return text_response(403, reason),
        };
        let upstream = format!(
            "https://{}/{}{}",
            target.forge.host,
            target.path,
            url.query()
                .map(|query| format!("?{query}"))
                .unwrap_or_default()
        );
        let (parts, body) = request.into_parts();
        let mut outgoing = self.client.request(parts.method.clone(), upstream);
        if target.push
            && target.forge.host == "github.com"
            && (token.is_none() || parts.headers.contains_key(header::CONTENT_ENCODING))
        {
            return text_response(403, "GitHub push requires an authorized project repository and an uncompressed command list.");
        }
        for name in [
            header::ACCEPT,
            header::CONTENT_TYPE,
            header::CONTENT_ENCODING,
            header::USER_AGENT,
            header::HeaderName::from_static("git-protocol"),
        ] {
            if let Some(value) = parts.headers.get(&name) {
                outgoing = outgoing.header(name, value);
            }
        }
        if parts.method == Method::POST {
            let body = if target.push && target.forge.host == "github.com" {
                let Some(grant) = &token else {
                    return text_response(403, NO_TOKEN);
                };
                let Some(stream) = push::checked(Body::new(body), &grant.prefixes).await else {
                    return text_response(403,"Push only to a task branch with a prefix allowed by this project. Tags and deletions are disabled.");
                };
                // A task may have ended while receiving the command list.
                if !matches!(
                    (self.access)(target.forge, &target.repository, true),
                    Ok(ref current) if current == &token
                ) {
                    return text_response(403, "Git access ended before this push.");
                }
                stream
            } else {
                reqwest::Body::wrap_stream(Body::new(body).into_data_stream())
            };
            outgoing = outgoing.body(body);
        }
        let authenticated = token.is_some();
        if let Some(token) = token {
            outgoing = outgoing.basic_auth(target.forge.user, Some(token.token));
        }
        let Ok(reply) = outgoing.send().await else {
            return text_response(502, "The Git host could not be reached.");
        };
        let status = reply.status();
        if status == StatusCode::UNAUTHORIZED {
            return text_response(403, if authenticated { REFUSED } else { NO_TOKEN });
        }
        let mut response = hyper::Response::new(Body::empty());
        *response.status_mut() = status;
        for name in [
            header::CONTENT_TYPE,
            header::CONTENT_ENCODING,
            header::CACHE_CONTROL,
        ] {
            if let Some(value) = reply.headers().get(&name) {
                response.headers_mut().insert(name, value.clone());
            }
        }
        if status.is_redirection() {
            // A renamed repository: keep following it through the broker.
            let moved = reply
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("https://"))
                .filter(|rest| rest.starts_with(&format!("{}/", target.forge.host)))
                .and_then(|rest| format!("http://{HOST}/{rest}").parse().ok());
            let Some(moved) = moved else {
                return text_response(502, "The Git host redirected to another site.");
            };
            response.headers_mut().insert(header::LOCATION, moved);
        }
        *response.body_mut() = Body::from_stream(reply.bytes_stream());
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_smart_git_requests_to_known_hosts_pass() {
        let get = |path: &str, query: Option<&str>| target(&Method::GET, path, query);
        let post = |path: &str| target(&Method::POST, path, None);
        let fetch = "service=git-upload-pack";
        assert!(get("/github.com/o/r.git/info/refs", Some(fetch)).is_some_and(|t| !t.push));
        assert!(get(
            "/github.com/o/r/info/refs",
            Some("service=git-receive-pack")
        )
        .is_some_and(|t| t.push && t.path == "o/r/info/refs"));
        assert!(post("/gitlab.com/group/sub/r.git/git-receive-pack").is_some_and(|t| t.push));
        for (path, query) in [
            ("/evil.example/o/r/info/refs", Some(fetch)),
            ("/github.com.evil.example/o/r/info/refs", Some(fetch)),
            ("/github.com/o/r/info/refs", None),
            (
                "/github.com/o/r/info/refs",
                Some("service=git-upload-pack&x=1"),
            ),
            ("/github.com/o/../r/info/refs", Some(fetch)),
            ("/github.com/o/%2e%2e/info/refs", Some(fetch)),
            ("/github.com/o@evil.example/r/info/refs", Some(fetch)),
            ("/github.com/o//r/info/refs", Some(fetch)),
            ("/github.com/o/info/refs", Some(fetch)),
            ("/github.com/o/r/settings", None),
            ("/github.com/o/r/git-upload-pack", None),
        ] {
            assert!(get(path, query).is_none(), "{path} {query:?}");
        }
        assert!(post("/github.com/o/r/issues").is_none());
        assert!(target(&Method::PUT, "/github.com/o/r/git-receive-pack", None).is_none());
    }
}
