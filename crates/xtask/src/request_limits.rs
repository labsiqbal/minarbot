//! The web client gives each request the server answers slowly on purpose a
//! start limit of its own (`crates/web/src/net/routes.rs`). Each limit must
//! cover the server's own bound for that work, plus time for the link; this
//! check reads both sources, so a server bound that grows fails here until
//! the client limit grows with it.

use std::path::Path;

/// Time for the link on top of the server's bound.
const MARGIN_SECONDS: u64 = 5;

const ROUTES: &str = "crates/web/src/net/routes.rs";

/// A number in a server source file: the digits right after `needle`,
/// which occurs there once.
struct Number {
    file: &'static str,
    needle: &'static str,
}

/// One server bound: `number` in `per_second` units, `times` times.
struct Bound {
    number: Number,
    per_second: u64,
    times: Times,
}

enum Times {
    Fixed(u64),
    /// As many times as a server limit allows, such as files per message.
    Read(Number),
}

const fn seconds(file: &'static str, needle: &'static str, times: u64) -> Bound {
    Bound {
        number: Number { file, needle },
        per_second: 1,
        times: Times::Fixed(times),
    }
}

/// The work a client limit covers: the bounds that add up on one path.
type Work = (&'static str, &'static [Bound]);

const PROCESS_PROBE: &str = "let result = tokio::time::timeout(Duration::from_secs(";
const STATUS: &str = "const STATUS_TIMEOUT: Duration = Duration::from_secs(";
const PEER_REQUEST: &str = "        _ => Duration::from_secs(";
const TAILSCALE: &str = "super::ssh::output(command, &[], Duration::from_secs(";
const MCP_CALL: &str = ".timeout(Duration::from_secs(";

const WORK: &[Work] = &[
    (
        "PROVIDER",
        &[
            seconds("harness/process.rs", PROCESS_PROBE, 1),
            seconds(
                "harness/model_catalog/scanners.rs",
                "let outcome = timeout(Duration::from_secs(",
                1,
            ),
            seconds("data/provider_instances/auth.rs", STATUS, 1),
        ],
    ),
    (
        "PROVIDER",
        &[seconds(
            "data/provider_instances/openai.rs",
            "const HTTP_TIMEOUT: Duration = Duration::from_secs(",
            2,
        )],
    ),
    (
        "PROVIDER",
        &[seconds(
            "data/provider_sign_in.rs",
            "const LINK_WAIT: Duration = Duration::from_secs(",
            1,
        )],
    ),
    (
        "SIGN_IN_CODE",
        &[
            seconds(
                "data/provider_sign_in.rs",
                "const CODE_WAIT: Duration = Duration::from_secs(",
                2,
            ),
            seconds("data/provider_instances/auth.rs", STATUS, 1),
        ],
    ),
    (
        "PEER_MODELS",
        &[seconds(
            "computer/machines/requests.rs",
            "_ if path == PEER_AGENT_MODELS => Duration::from_secs(",
            1,
        )],
    ),
    (
        "PEER",
        &[seconds("computer/machines/requests.rs", PEER_REQUEST, 3)],
    ),
    (
        "TAILSCALE_STATUS",
        &[seconds("computer/tailscale.rs", TAILSCALE, 1)],
    ),
    (
        "TAILSCALE",
        &[seconds("computer/tailscale.rs", TAILSCALE, 4)],
    ),
    (
        "MACHINE_UPDATES",
        &[seconds(
            "computer/machines/requests.rs",
            PEER_REQUEST,
            4 * 3,
        )],
    ),
    (
        "VOICE_DOWNLOAD",
        &[
            seconds(
                "media/voice/local/mod.rs",
                ".connect_timeout(Duration::from_secs(",
                1,
            ),
            seconds(
                "media/voice/local/mod.rs",
                ".timeout(Duration::from_secs(",
                1,
            ),
        ],
    ),
    (
        "VOICE_SERVICE",
        &[seconds(
            "media/voice/remote.rs",
            ".timeout(Duration::from_secs(",
            1,
        )],
    ),
    (
        "DICTATION_SECONDS",
        &[seconds(
            "media/voice/local/mod.rs",
            "const INFERENCE_LIMIT: Duration = Duration::from_secs(",
            1,
        )],
    ),
    (
        "FILE_TRANSCRIPTION",
        &[seconds(
            "media/transcription.rs",
            "tokio::time::timeout(std::time::Duration::from_secs(",
            1,
        )],
    ),
    ("MCP", &[seconds("mcp/client.rs", MCP_CALL, 7)]),
    (
        "MCP",
        &[seconds(
            "mcp/stdio_client.rs",
            "const RPC_TIMEOUT: Duration = Duration::from_secs(",
            7,
        )],
    ),
    (
        "CONNECTED_APPS",
        &[Bound {
            number: Number {
                file: "connectors/composio.rs",
                needle: ".and_then(|c| c.timeout)\n            .unwrap_or(",
            },
            per_second: 1000,
            times: Times::Fixed(5),
        }],
    ),
    (
        "COMPUTER",
        &[
            seconds(
                "computer/desktop.rs",
                "let ready = tokio::time::timeout(Duration::from_secs(",
                1,
            ),
            seconds(
                "computer/runtime.rs",
                "const COMMAND_TIMEOUT: Duration = Duration::from_secs(",
                4,
            ),
            seconds(
                "computer/desktop.rs",
                "let result = tokio::time::timeout(Duration::from_secs(",
                1,
            ),
        ],
    ),
    (
        "GIT",
        &[seconds(
            "files/git.rs",
            "match tokio::time::timeout(std::time::Duration::from_secs(",
            6,
        )],
    ),
    (
        "SEND",
        &[Bound {
            number: Number {
                file: "files/preview.rs",
                needle: "let result = tokio::time::timeout(std::time::Duration::from_secs(",
            },
            per_second: 1,
            times: Times::Read(Number {
                file: "turns/admission.rs",
                needle: "a.len() <= ",
            }),
        }],
    ),
    (
        "HUB_LINK",
        &[seconds(
            "computer/hub.rs",
            ".timeout(Duration::from_secs(",
            4,
        )],
    ),
    (
        "GUIDE_CHANGE",
        &[seconds(
            "host_prerequisites/repair.rs",
            "const INSTALL_TIMEOUT: Duration = Duration::from_secs(",
            1,
        )],
    ),
    (
        "GUIDE_CHANGE",
        &[seconds(
            "mcp/guide_infra.rs",
            "const SSH_INSTALL_TIMEOUT: Duration = Duration::from_secs(",
            1,
        )],
    ),
    (
        "CLI_UPDATES_CHECK",
        &[
            seconds(
                "harness/cli_updates/mod.rs",
                "const VERSION_TIMEOUT: Duration = Duration::from_secs(",
                1,
            ),
            seconds(
                "harness/cli_updates/mod.rs",
                "const HTTP_TIMEOUT: Duration = Duration::from_secs(",
                1,
            ),
        ],
    ),
    (
        "CLI_UPDATES_APPLY",
        &[
            seconds(
                "harness/cli_updates/installer.rs",
                "const UPDATE_TIMEOUT: Duration = Duration::from_secs(",
                6,
            ),
            seconds(
                "harness/cli_updates/mod.rs",
                "const VERSION_TIMEOUT: Duration = Duration::from_secs(",
                14,
            ),
            seconds(
                "harness/cli_updates/mod.rs",
                "const HTTP_TIMEOUT: Duration = Duration::from_secs(",
                2,
            ),
        ],
    ),
];

/// The digits right after the only `needle` in `text`.
fn number_after(text: &str, needle: &str, source: &str) -> Result<u64, String> {
    let mut found = text.match_indices(needle);
    let (at, _) = found
        .next()
        .ok_or_else(|| format!("{source}: `{needle}` not found; update this check"))?;
    if found.next().is_some() {
        return Err(format!("{source}: `{needle}` occurs more than once"));
    }
    let rest = text.get(at + needle.len()..).unwrap_or_default();
    let digits = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '_')
        .filter(char::is_ascii_digit)
        .collect::<String>();
    digits
        .parse()
        .map_err(|_| format!("{source}: no number after `{needle}`"))
}

fn server_number(root: &Path, number: &Number) -> Result<u64, String> {
    let path = root.join("crates/minarbot-server/src").join(number.file);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    number_after(&text, number.needle, number.file)
}

/// The client limit `name` in seconds.
fn client_seconds(routes: &str, name: &str) -> Result<u64, String> {
    number_after(routes, &format!("const {name}: Limit = named("), ROUTES)
        .or_else(|_| number_after(routes, &format!("const {name}: u32 = "), ROUTES))
}

#[test]
fn client_request_limits_cover_the_server_bounds_they_follow() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let routes =
        std::fs::read_to_string(root.join(ROUTES)).map_err(|e| format!("{ROUTES}: {e}"))?;
    let mut short = Vec::new();
    for (name, bounds) in WORK {
        let mut milliseconds = 0;
        for bound in *bounds {
            let times = match &bound.times {
                Times::Fixed(times) => *times,
                Times::Read(number) => server_number(&root, number)?,
            };
            milliseconds += server_number(&root, &bound.number)? * 1000 / bound.per_second * times;
        }
        let needed = milliseconds.div_ceil(1000) + MARGIN_SECONDS;
        let limit = client_seconds(&routes, name)?;
        if limit < needed {
            short.push(format!(
                "{name} is {limit} s; the server's bound needs {needed} s"
            ));
        }
    }
    if short.is_empty() {
        Ok(())
    } else {
        Err(short.join("\n"))
    }
}
