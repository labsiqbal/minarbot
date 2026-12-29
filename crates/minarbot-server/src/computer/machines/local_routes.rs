//! Every API route either works from another of the owner's machines or is
//! listed here with the reason it stays on its own machine. A new route that
//! is neither fails the test below, so no feature stays local by accident.
//!
//! To open a route to an owner-paired machine, add it to `owner::settings`.

use super::{access::forwardable, owner::settings};
use axum::http::Method;
use std::path::Path;

/// Path prefixes (whole segments; `{x}` matches one) that are never forwarded.
const LOCAL: &[(&str, &[&str])] = &[
    (
        "Pairing and trust between machines is decided on the machine itself.",
        &[
            "/api/machines",
            "/api/pairing",
            "/api/pairing-codes",
            "/api/peer",
            "/api/remote-agents",
        ],
    ),
    (
        "Installing, updating and restarting has its own path between machines (/api/peer/updates).",
        &["/api/install", "/api/launcher", "/api/updates"],
    ),
    (
        "Restoring replaces the machine's data, pairings included.",
        &["/api/restore"],
    ),
    (
        "The signed-in browser, its notifications and its live sidebar belong to the machine it is open on.",
        &["/api/session", "/api/push", "/api/sidebar", "/api/sync"],
    ),
    (
        "Called by scripts, senders and services with their own credentials, not by the owner's browser.",
        &[
            "/api/scripts",
            "/api/webhooks",
            "/api/workflow-webhooks",
            "/api/workflow-waits/{id}/{seq}/events",
            "/api/email/inbound",
            "/api/tasks",
        ],
    ),
    (
        "Hosted Hub and its devices, which reach members through the Hub.",
        &[
            "/api/devices",
            "/api/hub-link",
            "/api/hub-meter",
            "/api/invitations",
            "/api/projects/{id}/invitations",
        ],
    ),
    (
        "Not used by the interface.",
        &[
            "/api/flows",
            "/api/runtimes",
            "/api/settings/craft-anything",
            "/api/settings/library-docs",
        ],
    ),
    (
        "Not carried over the paired link yet: https://github.com/labsiqbal/minarbot/issues/306",
        &[
            "/api/agents/{id}/computer",
            "/api/browser-preview",
            "/api/vault/respond",
            "/api/vulp",
        ],
    ),
];

fn listed(route: &str) -> bool {
    let route: Vec<&str> = route.split('/').collect();
    LOCAL
        .iter()
        .flat_map(|(_, prefixes)| *prefixes)
        .any(|prefix| {
            let prefix: Vec<&str> = prefix.split('/').collect();
            prefix.len() <= route.len()
                && prefix.iter().zip(&route).all(|(want, have)| {
                    want == have || want.starts_with('{') && have.starts_with('{')
                })
        })
}

/// The `/api` routes registered in the server's source.
fn registered(folder: &Path, found: &mut Vec<String>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            registered(&path, found)?;
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !path.ends_with("supervisor/tests.rs")
        {
            let source = std::fs::read_to_string(&path)?;
            for call in source.split(".route(").skip(1) {
                let route = call.trim_start().strip_prefix('"');
                if let Some((route, _)) = route.and_then(|rest| rest.split_once('"')) {
                    if route.starts_with("/api/") {
                        found.push(route.to_owned());
                    }
                }
            }
        }
    }
    Ok(())
}

/// The route with its parameters filled in.
fn example(route: &str) -> String {
    route
        .split('/')
        .map(|part| match part {
            "{action}" => "update",
            "{kind}" => "agents",
            "{seq}" => "1",
            part if part.starts_with('{') => "11111111-1111-4111-8111-111111111111",
            part => part,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[test]
fn every_route_reaches_the_owners_machines_or_says_why_not() -> std::io::Result<()> {
    let mut routes = Vec::new();
    registered(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut routes,
    )?;
    assert!(routes.len() > 200, "only {} routes found", routes.len());
    let mut undecided = Vec::new();
    let mut both = Vec::new();
    for route in routes {
        let path = example(&route);
        let reaches = [Method::GET, Method::POST]
            .iter()
            .any(|method| forwardable(method, &path) || settings(method, &path));
        match (reaches, listed(&route)) {
            (false, false) => undecided.push(route),
            (true, true) => both.push(route),
            _ => {}
        }
    }
    assert!(
        undecided.is_empty(),
        "Open these to the owner's other machines in owner::settings, or list them here with a reason: {undecided:#?}"
    );
    assert!(both.is_empty(), "Listed as local but forwarded: {both:#?}");
    Ok(())
}

#[test]
fn automation_is_open_to_owner_paired_machines_only() {
    const ID: &str = "11111111-1111-4111-8111-111111111111";
    for (method, path) in [
        (Method::GET, "/api/automation-calendar".to_owned()),
        (Method::GET, "/api/automation-calendar/stream".to_owned()),
        (Method::GET, "/api/routine-schedule".to_owned()),
        (Method::POST, format!("/api/routines/{ID}/edit")),
        (Method::POST, format!("/api/routines/{ID}/webhook")),
        (Method::GET, "/api/workflows".to_owned()),
        (Method::POST, format!("/api/workflows/{ID}/run")),
        (Method::POST, format!("/api/workflow-runs/{ID}/approve")),
        (Method::GET, format!("/api/workflow-waits/{ID}/1")),
        (Method::POST, format!("/api/projects/{ID}/development")),
    ] {
        assert!(settings(&method, &path), "{method} {path}");
        assert!(!forwardable(&method, &path), "{method} {path}");
    }
    for (method, path) in [
        (Method::POST, "/api/workflows".to_owned()),
        (Method::GET, format!("/api/routines/{ID}/edit")),
        (Method::POST, format!("/api/routines/{ID}/unknown")),
        (Method::POST, format!("/api/workflow-webhooks/{ID}")),
        (Method::POST, format!("/api/workflow-waits/{ID}/1")),
        (Method::POST, format!("/api/workflow-waits/{ID}/1/events")),
        (Method::POST, "/api/routines/not-a-uuid/edit".to_owned()),
    ] {
        assert!(!settings(&method, &path), "{method} {path}");
    }
}
