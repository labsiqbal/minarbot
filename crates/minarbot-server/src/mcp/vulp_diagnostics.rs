use super::{features, Result};
use crate::{
    data::{self, all, error, string},
    web::Failure,
    AppState,
};
use regex::Regex;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::LazyLock,
    time::Duration,
};

pub(crate) const READS: &[&str] = &["inspect_workspace_diagnostics"];
pub(crate) const WRITES: &[&str] = &["propose_github_issue_report"];
const DEFAULT_ISSUE_REPO: &str = "labsiqbal/minarbot";
const MAX_LOG_BYTES: u64 = 64 * 1024;
const MAX_LOG_LINES: usize = 40;

fn app_version() -> &'static str {
    static VER: LazyLock<String> = LazyLock::new(|| {
        serde_json::from_str::<Value>(include_str!("../../../../app/package.json"))
            .ok()
            .and_then(|v| v["version"].as_str().map(str::to_owned))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
    });
    VER.as_str()
}

fn compile(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(err) => panic!("Invalid built-in diagnostics regex: {err}"),
    }
}

static PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    vec![
        (
            compile(
                r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
            ),
            "[REDACTED_PRIVATE_KEY]",
        ),
        (
            compile(
                r"\b(?:sk-ant-[A-Za-z0-9_-]{10,}|sk-(?:proj-|live-|test-)?[A-Za-z0-9_-]{12,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{20,}|bsi_[A-Za-z0-9_-]{16,})\b",
            ),
            "[REDACTED_TOKEN]",
        ),
        (
            compile(r"(?i)(authorization\s*[:=]\s*(?:bearer|basic|token)\s+)[^\s,;'\x22]+"),
            "${1}[REDACTED_TOKEN]",
        ),
        (
            compile(r"(?i)\b(bearer\s+)[A-Za-z0-9._~+/=-]{12,}"),
            "${1}[REDACTED_TOKEN]",
        ),
        (
            compile(
                r"(?i)\b(api[_-]?key|access[_-]?token|refresh[_-]?token|secret[_-]?key|password|passwd|client[_-]?secret)\s*([:=]\s*['\x22]?)[^\s,'\x22;&}]{4,}",
            ),
            "${1}${2}[REDACTED]",
        ),
        (
            compile(r"(?:/home/[A-Za-z0-9._-]+|/Users/[A-Za-z0-9._-]+)"),
            "$$HOME",
        ),
    ]
});

pub(crate) fn sanitize_text(raw: &str, data_root: Option<&Path>, secrets: &[String]) -> String {
    let mut text = raw.to_owned();
    for secret in secrets {
        if secret.len() >= 4 {
            text = text.replace(secret, "[REDACTED_SECRET]");
        }
    }
    if let Some(root) = data_root.and_then(|p| p.to_str()).filter(|s| !s.is_empty()) {
        text = text.replace(root, "$MINARBOT_DATA");
    }
    for (regex, replacement) in PATTERNS.iter() {
        text = regex.replace_all(&text, *replacement).into_owned();
    }
    text
}

fn sanitize_value(value: &Value, data_root: Option<&Path>, secrets: &[String]) -> Value {
    match value {
        Value::String(s) => Value::String(sanitize_text(s, data_root, secrets)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| sanitize_value(v, data_root, secrets))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), sanitize_value(v, data_root, secrets)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

pub(crate) fn declarations() -> Vec<Value> {
    let uuid = json!({"type":"string","pattern":"^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$"});
    vec![
        json!({
            "name": "inspect_workspace_diagnostics",
            "description": "Inspect sanitized workspace diagnostics: Minarbot version, recent failed turns, provider health, paired machine status, failed swarms, and redacted server/launcher error log excerpts. Secrets, tokens, API keys, and home paths are automatically redacted.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }),
        json!({
            "name": "propose_github_issue_report",
            "description": "Propose filing a sanitized bug report directly to labsiqbal/minarbot Issues. Automatic secret/token/path redaction is applied before preview and before filing. Requires Apply in Minarbot before sending.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "requestId": uuid,
                    "title": {"type": "string", "minLength": 5, "maxLength": 120},
                    "body": {"type": "string", "minLength": 10, "maxLength": 6000},
                    "labels": {
                        "type": "array",
                        "maxItems": 4,
                        "items": {"type": "string", "pattern": "^[a-z0-9-]{1,32}$"}
                    },
                    "includeDiagnostics": {"type": "boolean"}
                },
                "required": ["requestId", "title", "body"],
                "additionalProperties": false
            }
        }),
    ]
}

fn read_log_excerpts(data_root: Option<&Path>, secrets: &[String]) -> Vec<String> {
    let Some(root) = data_root else {
        return Vec::new();
    };
    let mut candidates = vec![
        root.join("server.log"),
        root.join("launcher.log"),
        root.join("minarbot.log"),
    ];
    if let Ok(entries) = std::fs::read_dir(root.join("logs")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("log") {
                candidates.push(path);
            }
        }
    }
    let mut out = Vec::new();
    for path in candidates {
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        let Ok(meta) = file.metadata() else {
            continue;
        };
        if meta.len() > MAX_LOG_BYTES {
            let _ = file.seek(SeekFrom::End(-(MAX_LOG_BYTES as i64)));
        }
        let mut buf = String::new();
        if file.read_to_string(&mut buf).is_err() {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("server.log");
        for line in buf.lines().rev() {
            let lower = line.to_ascii_lowercase();
            if lower.contains("error")
                || lower.contains("panic")
                || lower.contains("failed")
                || lower.contains("warn")
            {
                let clean = sanitize_text(line.trim(), Some(root), secrets);
                if !clean.is_empty() {
                    let clipped: String = clean.chars().take(240).collect();
                    out.push(format!("[{file_name}] {clipped}"));
                }
                if out.len() >= MAX_LOG_LINES {
                    break;
                }
            }
        }
        if out.len() >= MAX_LOG_LINES {
            break;
        }
    }
    out.reverse();
    out
}

pub(crate) fn collect_diagnostics(state: &AppState, db: &Connection) -> Result<Value> {
    let data_root = state.config.database.parent();
    let secrets = crate::computer::vault::redactions(state, db).unwrap_or_default();

    let recent_failed_turns = all(
        db,
        "SELECT t.id,a.name AS agentName,t.status,coalesce(t.error,'') AS error,t.created,t.stopped_at AS stoppedAt
         FROM turns t LEFT JOIN agents a ON a.id=t.agent
         WHERE t.status IN ('failed','interrupted')
         ORDER BY t.rowid DESC LIMIT 15",
        [],
    )?;
    let providers = data::provider_instances::list_from_db(state, db)?["providers"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            json!({
                "id": p["id"],
                "displayName": p["displayName"],
                "kind": p["kind"],
                "enabled": p["enabled"],
                "installed": p["installed"],
            })
        })
        .collect::<Vec<_>>();
    let machines = if data::table(db, "paired_machines")? {
        all(
            db,
            "SELECT name,status,state AS pairingState,version FROM paired_machines ORDER BY rowid LIMIT 20",
            [],
        )?
    } else {
        Vec::new()
    };
    let failed_swarms = if data::table(db, "swarm_runs")? {
        all(
            db,
            "SELECT id,title,state,updated_at AS updatedAt FROM swarm_runs WHERE state IN ('failed','partial','cancelled') ORDER BY updated_at DESC LIMIT 10",
            [],
        )?
    } else {
        Vec::new()
    };
    let log_excerpts = read_log_excerpts(data_root, &secrets);

    let raw = json!({
        "version": app_version(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "recentFailedTurns": recent_failed_turns,
        "providerHealth": providers,
        "machineHealth": machines,
        "failedSwarms": failed_swarms,
        "logExcerpts": log_excerpts,
    });
    let sanitized = sanitize_value(&raw, data_root, &secrets);
    features::clean(state, db, &sanitized)
}

pub(crate) async fn read(state: &AppState, name: &str) -> Result<Value> {
    if name != "inspect_workspace_diagnostics" {
        return Err(error(403, "Diagnostics tool is unavailable."));
    }
    let lock = state.database.lock().map_err(|_| Failure::storage())?;
    collect_diagnostics(state, &lock.connection)
}

fn issue_repo() -> String {
    std::env::var("MINARBOT_ISSUE_REPO")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| {
            let mut parts = s.split('/');
            matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None)
                if !a.is_empty() && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
                && b.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')))
        })
        .unwrap_or_else(|| DEFAULT_ISSUE_REPO.to_owned())
}

pub(crate) fn plan(state: &AppState, db: &Connection, args: &Value) -> Result<Value> {
    let data_root = state.config.database.parent();
    let secrets = crate::computer::vault::redactions(state, db).unwrap_or_default();
    let repo = issue_repo();
    let title = sanitize_text(string(args, "title").trim(), data_root, &secrets);
    let mut body = sanitize_text(string(args, "body").trim(), data_root, &secrets);
    let labels = args["labels"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec!["bug".to_owned()]);

    if args["includeDiagnostics"] != false {
        let diag = collect_diagnostics(state, db)?;
        let failed_count = diag["recentFailedTurns"].as_array().map_or(0, Vec::len);
        let provider_summary = diag["providerHealth"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|p| {
                        format!(
                            "{} ({}, enabled={})",
                            string(p, "displayName"),
                            string(p, "kind"),
                            p["enabled"]
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let footer = format!(
            "\n\n---\n### Sanitized Diagnostics\n- Minarbot: `v{}` ({}/{})\n- Recent failed turns: {}\n- Providers: {}",
            string(&diag, "version"),
            string(&diag, "os"),
            string(&diag, "arch"),
            failed_count,
            if provider_summary.is_empty() { "none" } else { &provider_summary },
        );
        body.push_str(&footer);
    }

    Ok(json!({
        "vulpDiagnosticsOperation": "file_github_issue",
        "tool": "propose_github_issue_report",
        "target": {"repository": repo},
        "settings": {
            "title": title,
            "labels": labels,
            "body": body,
        },
        "body": {
            "repository": repo,
            "title": title,
            "labels": labels,
            "body": body,
        }
    }))
}

fn prefilled_issue_url(repo: &str, title: &str, body: &str, labels: &[String]) -> String {
    let mut url = match url::Url::parse(&format!("https://github.com/{repo}/issues/new")) {
        Ok(url) => url,
        Err(_) => return format!("https://github.com/{DEFAULT_ISSUE_REPO}/issues/new"),
    };
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("title", title);
        q.append_pair("body", &body.chars().take(3500).collect::<String>());
        if !labels.is_empty() {
            q.append_pair("labels", &labels.join(","));
        }
    }
    url.into()
}

pub(crate) async fn apply(state: &AppState, plan: &Value) -> Result<Value> {
    if string(plan, "vulpDiagnosticsOperation") != "file_github_issue" {
        return Err(error(400, "Unknown diagnostics operation."));
    }
    let (data_root, secrets) = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        (
            state.config.database.parent().map(Path::to_path_buf),
            crate::computer::vault::redactions(state, &lock.connection).unwrap_or_default(),
        )
    };
    let payload = &plan["body"];
    let repo = string(payload, "repository");
    let title = sanitize_text(string(payload, "title"), data_root.as_deref(), &secrets);
    let body = sanitize_text(string(payload, "body"), data_root.as_deref(), &secrets);
    let labels: Vec<String> = payload["labels"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    // 1. Direct GitHub REST API (or local HttpStub in tests via MINARBOT_GITHUB_API_BASE).
    let api_base = std::env::var("MINARBOT_GITHUB_API_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty());
    let token = std::env::var("GH_TOKEN")
        .ok()
        .or_else(|| std::env::var("GITHUB_TOKEN").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if api_base.is_some() || token.is_some() {
        let base = api_base.unwrap_or_else(|| "https://api.github.com".to_owned());
        let endpoint = format!("{base}/repos/{repo}/issues");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent("Minarbot-Diagnostics")
            .build()
            .map_err(|_| Failure::storage())?;
        let mut req = client.post(&endpoint).json(&json!({
            "title": title,
            "body": body,
            "labels": labels,
        }));
        if let Some(tok) = token {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|_| error(502, "Could not reach GitHub API to file the issue."))?;
        let status = resp.status();
        let raw = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(error(
                502,
                format!(
                    "GitHub API rejected issue creation (HTTP {}).",
                    status.as_u16()
                ),
            ));
        }
        let parsed: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        let issue_url = parsed["html_url"].as_str().unwrap_or("").to_owned();
        let number = parsed["number"].as_u64();
        return Ok(json!({
            "redirect_url": issue_url,
            "issueNumber": number,
            "message": match number {
                Some(n) => format!("Filed sanitized GitHub issue #{n} on {repo}."),
                None => format!("Filed sanitized GitHub issue on {repo}."),
            },
        }));
    }

    // 2. Local authenticated `gh` CLI when available on the host.
    let mut cmd = tokio::process::Command::new("gh");
    cmd.args([
        "issue", "create", "--repo", repo, "--title", &title, "--body", &body,
    ]);
    for label in &labels {
        cmd.args(["--label", label]);
    }
    if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(20), cmd.output()).await {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if stdout.starts_with("https://github.com/") {
                return Ok(json!({
                    "redirect_url": stdout,
                    "message": format!("Filed sanitized GitHub issue on {repo}."),
                }));
            }
        }
    }

    // 3. Zero-auth fallback: return a pre-filled GitHub New Issue link so the owner can submit in 1 click.
    let prefilled = prefilled_issue_url(repo, &title, &body, &labels);
    Ok(json!({
        "redirect_url": prefilled,
        "message": "GitHub CLI/token is not signed in on this host. Open the link below to submit the pre-filled sanitized issue in your browser.",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_list_the_paired_machines() -> crate::db::Result<()> {
        let fixture = crate::turns::test_support::Fixture::open()?;
        let guard = fixture.state.database.lock()?;
        crate::mcp::initialize(&guard.connection).map_err(|failure| failure.message)?;
        guard.connection.execute_batch(
            "INSERT INTO paired_machines(environment_id,name,origin,token,local_token_id,state,status,version,agents)
             VALUES('env-1','Studio','https://studio.example','token','local','paired','online','1.2.3','[]')",
        )?;
        let diagnostics = collect_diagnostics(&fixture.state, &guard.connection)
            .map_err(|failure| failure.message)?;
        assert_eq!(
            diagnostics["machineHealth"],
            json!([{"name": "Studio", "status": "online", "pairingState": "paired", "version": "1.2.3"}])
        );
        Ok(())
    }

    #[test]
    fn sanitize_redacts_tokens_keys_paths_and_vault_secrets() {
        let raw = "Error calling OpenAI with sk-proj-1234567890abcdef1234 and sk-ant-api03-secretkey999999, \
                   ghp_abcdefghijklmnopqrstuv1234, Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig, \
                   api_key=my_super_secret_key, at /home/iqbal/projects/app and /data/db.sqlite using VAULT_PASS_42\n\
                   -----BEGIN OPENSSH PRIVATE KEY-----\nAAAA1234\n-----END OPENSSH PRIVATE KEY-----";
        let clean = sanitize_text(raw, Some(Path::new("/data")), &["VAULT_PASS_42".to_owned()]);
        assert!(!clean.contains("sk-proj-1234567890"));
        assert!(!clean.contains("sk-ant-api03"));
        assert!(!clean.contains("ghp_abcdef"));
        assert!(!clean.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!clean.contains("my_super_secret_key"));
        assert!(!clean.contains("/home/iqbal"));
        assert!(!clean.contains("/data/db.sqlite"));
        assert!(!clean.contains("VAULT_PASS_42"));
        assert!(!clean.contains("AAAA1234"));
        assert!(clean.contains("[REDACTED_TOKEN]"));
        assert!(clean.contains("[REDACTED_SECRET]"));
        assert!(clean.contains("[REDACTED_PRIVATE_KEY]"));
        assert!(clean.contains("$HOME/projects/app"));
        assert!(clean.contains("$MINARBOT_DATA/db.sqlite"));
    }
}
