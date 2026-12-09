//! Swarm delegation telemetry and step-summary lookup helpers for conversation history.

use super::*;
use crate::turns::step_summary::{clean_task_text, StepContext};
use std::collections::HashMap;

const MAX_TASK_SUMMARY_CHARS: usize = 180;
const MAX_DELEGATION_FILES: usize = 12;

const KNOWN_FILE_EXTS: &[&str] = &[
    "md", "markdown", "html", "htm", "css", "scss", "js", "jsx", "mjs", "cjs", "ts", "tsx", "json",
    "toml", "yaml", "yml", "rs", "py", "go", "sql", "sh", "bash", "svg", "xml", "txt", "csv",
    "pdf", "png", "jpg", "jpeg", "webp", "gif", "ico", "env", "lock",
];

/// Builds agent-ID and delegation-task-ID name lookup tables for a turn's
/// work-log step summaries.
pub(super) fn step_context(db: &Connection, turn_id: &str) -> Result<StepContext> {
    let mut ctx = StepContext::default();
    if table(db, "agents")? {
        for row in all(db, "SELECT id,name FROM agents", [])? {
            let id = string(&row, "id");
            let name = string(&row, "name");
            if !id.is_empty() && !name.is_empty() {
                ctx.agents.insert(id.to_owned(), name.to_owned());
            }
        }
    }
    if table(db, "delegation_tasks")? && table(db, "turns")? && table(db, "agents")? {
        let sql = if table(db, "remote_agent_calls")? {
            "SELECT dg.id,coalesce(remote.name,a.name) AS name
             FROM delegation_tasks dg
             JOIN turns t ON t.id=dg.delivery
             JOIN agents a ON a.id=t.agent
             LEFT JOIN remote_agent_calls remote ON remote.delivery=t.id
             WHERE dg.creator_turn=?"
        } else {
            "SELECT dg.id,a.name AS name
             FROM delegation_tasks dg
             JOIN turns t ON t.id=dg.delivery
             JOIN agents a ON a.id=t.agent
             WHERE dg.creator_turn=?"
        };
        for row in all(db, sql, [turn_id])? {
            let id = string(&row, "id");
            let name = string(&row, "name");
            if !id.is_empty() && !name.is_empty() {
                ctx.tasks.insert(id.to_owned(), name.to_owned());
            }
        }
    }
    Ok(ctx)
}

/// Enriches a serialized delegation exchange (`agentMessages` or `receivedAgentReplies`)
/// with agent role/model, cleaned task prompt summary, timestamps, and referenced
/// workspace-relative files.
pub(super) fn enrich_exchange(
    db: &Connection,
    entry: &mut Value,
    delivery_turn: &str,
    workspace_root: Option<&str>,
) -> Result<()> {
    if delivery_turn.is_empty() {
        return Ok(());
    }
    let agent_id = entry["deliveryAgent"]
        .as_str()
        .or_else(|| entry["agent"].as_str())
        .unwrap_or("")
        .to_owned();

    let (role, model) = agent_metadata(db, &agent_id, delivery_turn)?;
    if entry["role"].as_str().is_none_or(str::is_empty) && !role.is_empty() {
        entry["role"] = json!(role);
    }
    if entry["model"].as_str().is_none_or(str::is_empty) && !model.is_empty() {
        entry["model"] = json!(model);
    }

    let raw_task = entry["task"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            one(
                db,
                "SELECT substr(text,1,2000) AS text FROM turns WHERE id=?",
                [delivery_turn],
            )
            .ok()
            .flatten()
            .and_then(|row| row["text"].as_str().map(str::to_owned))
        })
        .unwrap_or_default();
    let cleaned_task = truncate_chars(&clean_task_text(&raw_task), MAX_TASK_SUMMARY_CHARS);
    if !cleaned_task.is_empty() {
        entry["task"] = json!(cleaned_task);
    }

    let (started_at, updated_at) = turn_timestamps(db, delivery_turn)?;
    if let Some(started) = started_at {
        entry["startedAt"] = json!(started);
    }
    if let Some(updated) = updated_at {
        entry["updatedAt"] = json!(updated);
    }

    let reply_text = entry["detailReply"]
        .as_str()
        .or_else(|| entry["reply"].as_str())
        .unwrap_or("");
    let files = collect_delivery_files(db, delivery_turn, reply_text, workspace_root)?;
    entry["files"] = json!(files);
    attach_internal_swarm(db, entry, delivery_turn)?;
    Ok(())
}

fn attach_internal_swarm(db: &Connection, entry: &mut Value, delivery_turn: &str) -> Result<()> {
    if !table(db, "swarm_runs")? || !table(db, "swarm_workers")? || !table(db, "swarm_events")? {
        return Ok(());
    }
    let thread = entry["deliveryThread"]
        .as_str()
        .or_else(|| entry["thread"].as_str())
        .filter(|s| !s.is_empty());
    let run = one(
        db,
        "SELECT id,state FROM swarm_runs WHERE parent_turn=? ORDER BY updated_at DESC LIMIT 1",
        [delivery_turn],
    )?;
    let run = match (run, thread) {
        (Some(found), _) => Some(found),
        (None, Some(tid)) => one(
            db,
            "SELECT id,state FROM swarm_runs WHERE thread=? ORDER BY updated_at DESC LIMIT 1",
            [tid],
        )?,
        (None, None) => None,
    };
    let Some(run) = run else {
        return Ok(());
    };
    let swarm_id = string(&run, "id");
    let worker_count: i64 = db.query_row(
        "SELECT count(*) FROM swarm_workers WHERE swarm_id=?",
        [swarm_id],
        |r| r.get(0),
    )?;
    let active_count: i64 = db.query_row(
        "SELECT count(*) FROM swarm_workers WHERE swarm_id=? AND state='working'",
        [swarm_id],
        |r| r.get(0),
    )?;
    let event_count: i64 = db.query_row(
        "SELECT count(*) FROM swarm_events WHERE swarm_id=?",
        [swarm_id],
        |r| r.get(0),
    )?;
    entry["swarmId"] = json!(swarm_id);
    entry["swarmWorkerCount"] = json!(worker_count);
    entry["swarmActiveCount"] = json!(active_count);
    entry["swarmEventCount"] = json!(event_count);
    entry["swarmState"] = run["state"].clone();
    Ok(())
}

fn table_has_column(db: &Connection, table_name: &str, column_name: &str) -> Result<bool> {
    if !table(db, table_name)? {
        return Ok(false);
    }
    exists(
        db,
        &format!("SELECT 1 FROM pragma_table_info('{table_name}') WHERE name=?"),
        [column_name],
    )
}

fn agent_metadata(
    db: &Connection,
    agent_id: &str,
    delivery_turn: &str,
) -> Result<(String, String)> {
    let mut role = String::new();
    let mut model = String::new();
    if !agent_id.is_empty() && table(db, "agents")? {
        let has_role = table_has_column(db, "agents", "role")?;
        let has_model = table_has_column(db, "agents", "model")?;
        if has_role || has_model {
            let select = format!(
                "SELECT {} AS role, {} AS model FROM agents WHERE id=?",
                if has_role { "coalesce(role,'')" } else { "''" },
                if has_model {
                    "coalesce(model,'')"
                } else {
                    "''"
                },
            );
            if let Some(row) = one(db, &select, [agent_id])? {
                role = string(&row, "role").trim().to_owned();
                model = string(&row, "model").trim().to_owned();
            }
        }
    }
    if model.is_empty() && table(db, "provider_calls")? {
        if let Some(row) = one(
            db,
            "SELECT model FROM provider_calls WHERE turn=? AND coalesce(model,'')<>'' ORDER BY seq DESC LIMIT 1",
            [delivery_turn],
        )? {
            model = string(&row, "model").trim().to_owned();
        }
    }
    Ok((role, model))
}

fn turn_timestamps(
    db: &Connection,
    delivery_turn: &str,
) -> Result<(Option<String>, Option<String>)> {
    if !table(db, "turns")? {
        return Ok((None, None));
    }
    let has_started = table_has_column(db, "turns", "started_at")?;
    let has_stopped = table_has_column(db, "turns", "stopped_at")?;
    let has_created = table_has_column(db, "turns", "created")?;
    let sql = format!(
        "SELECT {} AS started, {} AS stopped, {} AS created FROM turns WHERE id=?",
        if has_started { "started_at" } else { "NULL" },
        if has_stopped { "stopped_at" } else { "NULL" },
        if has_created { "created" } else { "NULL" },
    );
    let Some(row) = one(db, &sql, [delivery_turn])? else {
        return Ok((None, None));
    };
    let non_empty = |key: &str| {
        row[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let started = non_empty("started").or_else(|| non_empty("created"));
    let mut updated = non_empty("stopped");
    if updated.is_none() && table(db, "provider_calls")? {
        if let Some(call) = one(
            db,
            "SELECT coalesce(finished,created) AS ts FROM provider_calls WHERE turn=? ORDER BY seq DESC LIMIT 1",
            [delivery_turn],
        )? {
            updated = call["ts"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
    }
    if updated.is_none() {
        updated = started.clone();
    }
    Ok((started, updated))
}

pub(crate) fn collect_delivery_files(
    db: &Connection,
    delivery_turn: &str,
    reply_text: &str,
    workspace_root: Option<&str>,
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut push = |raw: &str| {
        if out.len() >= MAX_DELEGATION_FILES {
            return;
        }
        if let Some(clean) = normalize_rel_path(raw, workspace_root) {
            if seen.insert(clean.clone(), ()).is_none() {
                out.push(clean);
            }
        }
    };

    if table(db, "flow_tool_calls")? {
        let calls = all(
            db,
            "SELECT json_extract(call,'$.function.name') AS name, json_extract(call,'$.function.arguments') AS arguments FROM flow_tool_calls WHERE turn=? ORDER BY seq",
            [delivery_turn],
        )?;
        for call in calls {
            extract_tool_paths(string(&call, "name"), call["arguments"].as_str(), &mut push);
        }
    }

    if table(db, "harness_steps")? && table(db, "turn_step_diagnostics")? {
        let steps = all(
            db,
            "SELECT h.name, s.arguments FROM harness_steps h LEFT JOIN turn_step_diagnostics s USING(turn,id) WHERE h.turn=? ORDER BY h.rowid",
            [delivery_turn],
        )?;
        for step in steps {
            extract_tool_paths(string(&step, "name"), step["arguments"].as_str(), &mut push);
        }
    }

    if table(db, "files")? {
        for source in ["generated_files", "mcp_files"] {
            if table(db, source)? {
                let rows = all(
                    db,
                    &format!(
                        "SELECT f.name FROM {source} g JOIN files f ON f.id=g.file WHERE g.turn=? AND f.deleted=0 ORDER BY f.seq"
                    ),
                    [delivery_turn],
                )?;
                for row in rows {
                    push(string(&row, "name"));
                }
            }
        }
    }

    if !reply_text.is_empty() {
        extract_reply_file_mentions(reply_text, workspace_root, &mut push);
    }

    Ok(out)
}

fn is_file_write_tool(name: &str) -> bool {
    let bare = name.rsplit("__").next().unwrap_or(name);
    matches!(
        bare,
        "fileChange"
            | "apply_patch"
            | "Edit"
            | "MultiEdit"
            | "Write"
            | "write_file"
            | "replace_workspace_file"
            | "create_text_file"
            | "create_workspace_file"
    )
}

fn extract_tool_paths(name: &str, raw_args: Option<&str>, push: &mut impl FnMut(&str)) {
    if !is_file_write_tool(name) {
        return;
    }
    let Some(raw) = raw_args.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    let args = match parsed {
        Value::String(inner) => match serde_json::from_str::<Value>(&inner) {
            Ok(val) => val,
            Err(_) => return,
        },
        other => other,
    };
    if let Some(items) = args.as_array() {
        for item in items {
            for key in ["path", "file_path", "target_file"] {
                if let Some(path) = item.get(key).and_then(Value::as_str) {
                    push(path);
                }
            }
        }
        return;
    }
    for key in ["path", "file_path", "target_file", "name"] {
        if let Some(path) = args.get(key).and_then(Value::as_str) {
            push(path);
        }
    }
    for array_key in ["changes", "edits"] {
        if let Some(items) = args.get(array_key).and_then(Value::as_array) {
            for item in items {
                for key in ["path", "file_path"] {
                    if let Some(path) = item.get(key).and_then(Value::as_str) {
                        push(path);
                    }
                }
            }
        }
    }
    if let Some(patch) = args.get("patch").and_then(Value::as_str) {
        for line in patch.lines() {
            for prefix in ["*** Update File: ", "*** Add File: "] {
                if let Some(path) = line.strip_prefix(prefix) {
                    push(path);
                }
            }
        }
    }
}

fn extract_reply_file_mentions(
    reply: &str,
    workspace_root: Option<&str>,
    push: &mut impl FnMut(&str),
) {
    // Scan inline code spans (`path/to/file.ext` or `brief.md`) first.
    let mut rest = reply;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        if let Some(fenced) = after.strip_prefix("``") {
            if let Some(end) = fenced.find("```") {
                rest = &fenced[end + 3..];
                continue;
            }
            break;
        }
        let Some(end) = after.find('`') else {
            break;
        };
        let token = after[..end].trim();
        if looks_like_workspace_file_mention(token, workspace_root) {
            push(token);
        }
        rest = &after[end + 1..];
    }
}

fn looks_like_workspace_file_mention(token: &str, workspace_root: Option<&str>) -> bool {
    if token.is_empty()
        || token.len() > 240
        || token.chars().any(char::is_whitespace)
        || token.contains("://")
    {
        return false;
    }
    let Some(rel) = normalize_rel_path(token, workspace_root) else {
        return false;
    };
    let file_name = rel.rsplit('/').next().unwrap_or(&rel);
    let Some((_, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    KNOWN_FILE_EXTS.contains(&ext.to_ascii_lowercase().as_str())
}

pub(crate) fn normalize_rel_path(raw: &str, workspace_root: Option<&str>) -> Option<String> {
    let mut path = raw
        .trim()
        .trim_matches(|c| matches!(c, '`' | '"' | '\'' | '(' | ')' | '[' | ']'));
    if let Some(stripped) = path.strip_prefix("file://") {
        path = stripped;
    }
    if let Some(root) = workspace_root
        .map(|r| r.trim_end_matches('/'))
        .filter(|r| !r.is_empty())
    {
        if let Some(rest) = path.strip_prefix(root) {
            if let Some(sub) = rest.strip_prefix('/') {
                path = sub;
            }
        }
    }
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    // Strip trailing `:line` or `:start-end` suffix if present.
    if let Some((head, tail)) = path.rsplit_once(':') {
        if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            path = head;
        }
    }
    if path.is_empty()
        || path.len() > 240
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains("://")
        || path.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.iter().any(|seg| {
        seg.is_empty() || *seg == "." || *seg == ".." || seg.contains("...") || seg.contains('…')
    }) {
        return None;
    }
    Some(segments.join("/"))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = text.chars().take(keep).collect();
    format!("{prefix}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enriches_delegation_exchange_with_role_model_task_timestamps_and_files() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT,model TEXT,role TEXT DEFAULT '');
             CREATE TABLE turns(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE,agent TEXT,thread TEXT,channel TEXT,text TEXT,reply TEXT,status TEXT,created TEXT,started_at TEXT,stopped_at TEXT);
             CREATE TABLE flow_tool_calls(seq INTEGER PRIMARY KEY AUTOINCREMENT,turn TEXT,call_id TEXT,call TEXT,result TEXT);
             CREATE TABLE provider_calls(seq INTEGER PRIMARY KEY,turn TEXT,model TEXT,created TEXT,finished TEXT);
             INSERT INTO agents VALUES('worker-1','Sora','claude-sonnet-4-6','Brand & Copy Lead');
             INSERT INTO turns(id,agent,text,reply,status,created,started_at,stopped_at) VALUES
                 ('child-1','worker-1','Workspace folder: /home/iqbal/demo\nWrite product positioning in brief.md','Saved `brief.md` and `/home/iqbal/demo/docs/copy.md`.','done','2026-12-08T10:00:00Z','2026-12-08T10:00:01Z','2026-12-08T10:00:19Z');
             INSERT INTO flow_tool_calls(turn,call_id,call,result) VALUES
                 ('child-1','c1','{\"function\":{\"name\":\"create_workspace_file\",\"arguments\":\"{\\\"path\\\":\\\"brief.md\\\"}\"}}','{\"ok\":true}'),
                 ('child-1','c2','{\"function\":{\"name\":\"Edit\",\"arguments\":\"{\\\"file_path\\\":\\\"/home/iqbal/demo/index.html\\\"}\"}}','{\"ok\":true}');",
        )?;

        let mut entry = json!({
            "id": "child-1",
            "deliveryAgent": "worker-1",
            "name": "Sora",
            "task": "Workspace folder: /home/iqbal/demo\nWrite product positioning in brief.md",
            "reply": "Saved `brief.md` and `/home/iqbal/demo/docs/copy.md`.",
            "role": "",
        });
        enrich_exchange(&db, &mut entry, "child-1", Some("/home/iqbal/demo"))?;

        assert_eq!(entry["role"], "Brand & Copy Lead");
        assert_eq!(entry["model"], "claude-sonnet-4-6");
        assert_eq!(entry["task"], "Write product positioning in brief.md");
        assert_eq!(entry["startedAt"], "2026-12-08T10:00:01Z");
        assert_eq!(entry["updatedAt"], "2026-12-08T10:00:19Z");
        assert_eq!(
            entry["files"],
            json!(["brief.md", "index.html", "docs/copy.md"])
        );
        Ok(())
    }

    #[test]
    fn normalizes_paths_and_rejects_traversal_or_external_paths() -> Result<()> {
        assert_eq!(
            normalize_rel_path("/home/iqbal/demo/src/app.js:42", Some("/home/iqbal/demo"))
                .as_deref(),
            Some("src/app.js")
        );
        assert_eq!(
            normalize_rel_path("file:///home/iqbal/demo/brief.md", Some("/home/iqbal/demo"))
                .as_deref(),
            Some("brief.md")
        );
        assert_eq!(
            normalize_rel_path("./index.html", None).as_deref(),
            Some("index.html")
        );
        assert_eq!(normalize_rel_path("../secret.txt", None), None);
        assert_eq!(
            normalize_rel_path("/etc/passwd", Some("/home/iqbal/demo")),
            None
        );
        assert_eq!(
            normalize_rel_path("https://example.com/index.html", None),
            None
        );
        Ok(())
    }

    #[test]
    fn enriches_delegation_exchange_with_internal_swarm_metadata() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT,model TEXT,role TEXT DEFAULT '');
             CREATE TABLE turns(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE,agent TEXT,thread TEXT,channel TEXT,text TEXT,reply TEXT,status TEXT,created TEXT,started_at TEXT,stopped_at TEXT);
             INSERT INTO agents VALUES('kira','Kira','claude-sonnet-4-6','Frontend Builder');
             INSERT INTO turns(id,agent,thread,text,reply,status,created,started_at,stopped_at) VALUES
                 ('kira-child-1','kira','kira-thread-1','Build Pulse','Done','done','2026-12-09T10:00:00Z','2026-12-09T10:00:01Z','2026-12-09T10:00:45Z');",
        )?;
        crate::swarm::initialize(&db).map_err(|_| Failure::storage())?;
        let run = crate::swarm::store::get_or_create_run(
            &db,
            "kira-child-1",
            "kira",
            Some("kira-thread-1"),
            None,
            "Pulse Swarm",
            "Build Pulse Mastering",
            "/tmp/pulse",
            20,
            1_700_000_000_000,
        )?;
        let swarm_id = string(&run, "id").to_owned();
        db.execute(
            "INSERT INTO swarm_workers(id,swarm_id,name,role,brief,provider_instance,runtime,model,effort,isolation,state,created_at,updated_at) VALUES
             ('w1',?,'design-tokens','CSS','tokens','claude','claude','haiku','medium','shared','done',1700000000000,1700000001000),
             ('w2',?,'app-js','JS','js','claude','claude','haiku','medium','shared','working',1700000000000,1700000001000)",
            [swarm_id.as_str(), swarm_id.as_str()],
        )?;
        crate::swarm::store::append_event(
            &db,
            &swarm_id,
            crate::swarm::store::COORDINATOR,
            "assign",
            "@design-tokens tokens",
            &[],
            1_700_000_000_100,
        )?;

        let mut entry = json!({
            "id": "kira-child-1",
            "deliveryAgent": "kira",
            "deliveryThread": "kira-thread-1",
            "name": "Kira",
            "task": "Build Pulse",
            "reply": "Done",
            "role": "",
        });
        enrich_exchange(&db, &mut entry, "kira-child-1", Some("/tmp/pulse"))?;
        assert_eq!(entry["swarmId"], swarm_id);
        assert_eq!(entry["swarmWorkerCount"], 2);
        assert_eq!(entry["swarmActiveCount"], 1);
        assert_eq!(entry["swarmEventCount"], 1);
        assert_eq!(entry["swarmState"], "running");
        Ok(())
    }
}
