//! Built-in starter skills catalog and read-only discovery of inherited CLI
//! skills and MCP servers (surfaced for Personal-mode transparency).

use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// Starter skills offered for 1-click installation into the Skills library.
pub(crate) fn starter_skills() -> Value {
    json!({
        "starters": [
            {
                "slug": "code-review-checklist",
                "name": "Code Review Checklist",
                "description": "Structured diff review covering correctness, edge cases, security boundaries, and test coverage before merging.",
                "content": "# Code Review Checklist\n\nWhen reviewing a diff or pull request:\n1. **Correctness & Edge Cases**: Verify boundary values, error paths, race conditions, and null/empty states.\n2. **Security & Isolation**: Confirm input validation, secret redaction, least-privilege permissions, and no unintended cross-project leaks.\n3. **Maintainability**: Flag unnecessary complexity, duplicated logic, or broken invariants.\n4. **Tests & Verification**: Ensure tests cover the changed behavior and run them before signing off.\n\nSummarize findings by severity (Blocker / Important / Nit) with exact file paths and line references."
            },
            {
                "slug": "bug-triage-repro",
                "name": "Bug Triage & Minimal Repro",
                "description": "Systematic root-cause diagnosis: reproduce first, isolate the smallest failing test, fix cleanly, and verify.",
                "content": "# Bug Triage & Minimal Repro\n\nFollow a strict diagnosis loop before patching:\n1. **Reproduce**: Capture the exact failing command, input, or UI step and confirm the failure output.\n2. **Isolate**: Narrow down the root cause using logs, stack traces, and targeted reads rather than guessing.\n3. **Regression Test**: Write the smallest deterministic test that fails before the fix.\n4. **Fix & Verify**: Apply the minimal fix, confirm the regression test passes, and run adjacent tests to check for side effects."
            },
            {
                "slug": "release-notes-writer",
                "name": "Release Notes Writer",
                "description": "Turn merged commits and issues into clear, user-facing release notes grouped by highlights, fixes, and upgrade steps.",
                "content": "# Release Notes Writer\n\nWhen drafting release notes from git history and closed issues:\n1. Group changes into **Highlights**, **Improvements**, and **Fixes** in plain, user-facing language.\n2. Lead with what users can now do and why it matters — avoid internal symbol names unless user-facing.\n3. Call out any breaking changes, migrations, or new settings clearly.\n4. End with a short verification checklist for testing the release."
            }
        ]
    })
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn read_skill_frontmatter_desc(path: &Path) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return String::new();
    };
    for line in text.lines().take(20) {
        if let Some(rest) = line.strip_prefix("description:") {
            let clean = rest.trim().trim_matches('"').trim_matches('\'');
            if !clean.is_empty() {
                return clean.chars().take(180).collect();
            }
        }
    }
    String::new()
}

pub(crate) fn discover_inherited_skills_in(home: &Path) -> Value {
    let roots = [
        ("Claude CLI (~/.claude/skills)", home.join(".claude/skills")),
        (
            "Shared Agents (~/.agents/skills)",
            home.join(".agents/skills"),
        ),
        ("Codex CLI (~/.codex/skills)", home.join(".codex/skills")),
    ];
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    for (source, dir) in roots {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let skill_md = path.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || !seen.insert((source.to_owned(), name.to_owned())) {
                continue;
            }
            items.push(json!({
                "name": name,
                "source": source,
                "description": read_skill_frontmatter_desc(&skill_md),
            }));
            if items.len() >= 100 {
                break;
            }
        }
    }
    json!({
        "modeNote": "Personal-mode agents inherit local CLI skills automatically (read-only). Sandboxed agents hide them.",
        "skills": items,
    })
}

pub(crate) fn inherited_cli_skills() -> Value {
    match user_home() {
        Some(home) => discover_inherited_skills_in(&home),
        None => json!({
            "modeNote": "Personal-mode agents inherit local CLI skills automatically (read-only). Sandboxed agents hide them.",
            "skills": [],
        }),
    }
}

pub(crate) fn discover_inherited_mcp_in(home: &Path) -> Value {
    let mut servers = Vec::new();
    let mut seen = BTreeSet::new();
    for (source, path) in [
        ("Claude CLI (~/.claude.json)", home.join(".claude.json")),
        (
            "Claude CLI (~/.claude/settings.json)",
            home.join(".claude/settings.json"),
        ),
    ] {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(map) = parsed.get("mcpServers").and_then(Value::as_object) {
            for (name, cfg) in map {
                if !seen.insert((source.to_owned(), name.clone())) {
                    continue;
                }
                let transport = if cfg.get("command").is_some() {
                    "stdio"
                } else {
                    "http"
                };
                servers.push(json!({
                    "name": name,
                    "source": source,
                    "transport": transport,
                }));
            }
        }
    }
    let codex_cfg = home.join(".codex/config.toml");
    if let Ok(raw) = fs::read_to_string(&codex_cfg) {
        if let Ok(doc) = toml_edit::Document::parse(raw) {
            if let Some(tbl) = doc.get("mcp_servers").and_then(toml_edit::Item::as_table) {
                for (name, item) in tbl.iter() {
                    let source = "Codex CLI (~/.codex/config.toml)".to_owned();
                    if !seen.insert((source.clone(), name.to_owned())) {
                        continue;
                    }
                    let transport = if item.as_table().is_some_and(|t| t.contains_key("command")) {
                        "stdio"
                    } else {
                        "http"
                    };
                    servers.push(json!({
                        "name": name,
                        "source": source,
                        "transport": transport,
                    }));
                }
            }
        }
    }
    json!({
        "modeNote": "Personal-mode agents inherit local CLI MCP servers automatically (read-only). Sandboxed agents hide them.",
        "servers": servers,
    })
}

pub(crate) fn inherited_cli_mcp() -> Value {
    match user_home() {
        Some(home) => discover_inherited_mcp_in(&home),
        None => json!({
            "modeNote": "Personal-mode agents inherit local CLI MCP servers automatically (read-only). Sandboxed agents hide them.",
            "servers": [],
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_catalog_and_cli_discovery_work(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let starters = starter_skills();
        assert_eq!(starters["starters"].as_array().map(Vec::len), Some(3));

        let root = std::env::temp_dir().join(format!("minarbot-cli-inh-{}", uuid::Uuid::new_v4()));
        let skill_dir = root.join(".claude/skills/demo-skill");
        fs::create_dir_all(&skill_dir)?;
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: Helps test discovery\n---\n# Demo",
        )?;
        fs::write(
            root.join(".claude.json"),
            r#"{"mcpServers":{"local-mem":{"command":"npx","args":["-y","mem"]},"remote-api":{"url":"https://mcp.example.com"}}}"#,
        )?;
        fs::create_dir_all(root.join(".codex"))?;
        fs::write(
            root.join(".codex/config.toml"),
            "[mcp_servers.codebase]\ncommand = \"codebase-memory-mcp\"\n",
        )?;

        let skills = discover_inherited_skills_in(&root);
        let list = skills["skills"].as_array().ok_or("missing skills")?;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["name"], "demo-skill");
        assert_eq!(list[0]["description"], "Helps test discovery");

        let mcp = discover_inherited_mcp_in(&root);
        let servers = mcp["servers"].as_array().ok_or("missing servers")?;
        assert_eq!(servers.len(), 3);
        assert!(servers
            .iter()
            .any(|s| s["name"] == "local-mem" && s["transport"] == "stdio"));
        assert!(servers
            .iter()
            .any(|s| s["name"] == "remote-api" && s["transport"] == "http"));
        assert!(servers
            .iter()
            .any(|s| s["name"] == "codebase" && s["transport"] == "stdio"));

        fs::remove_dir_all(&root)?;
        Ok(())
    }
}
