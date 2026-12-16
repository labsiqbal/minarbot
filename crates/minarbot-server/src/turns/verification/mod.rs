mod commands;

use commands::shell_command;
pub use commands::{check_command, mutating_command};

use super::*;
use sha2::{Digest, Sha256};

/// Reminder sent once when a turn wrote/generated files or ran state-changing
/// commands without a current verification check.
pub const REMINDER: &str = "One verification reminder: no current check is recorded. Run one relevant check and compare it with the request. Your earlier unverified draft was discarded and will not be shown; after the check, give one concise final answer confirming or correcting the result. Reuse existing output; verify_result is optional. Keep tool mechanics out of the reply.";

const DELIVERABLE_FLOW_TOOLS: &[&str] = &[
    "replace_workspace_file",
    "create_workspace_file",
    "delete_workspace_file",
    "restore_workspace_file",
    "create_workspace_directory",
    "copy_skill_file",
    "create_routine",
    "update_routine",
    "set_routine_flow",
    "create_workflow",
    "update_workflow",
];

const UI_STATE_FLOW_TOOLS: &[&str] = &[
    "computer_open_url",
    "computer_click",
    "computer_type",
    "computer_key",
    "computer_scroll",
    "browser_click",
    "browser_type",
    "browser_select",
    "browser_hover",
    "browser_press",
    "browser_navigate",
    "browser_back",
    "browser_tabs",
];

pub fn migrate(db: &Connection) -> Result<()> {
    if data::table(db, "harness_steps")? && !table_has_column(db, "harness_steps", "kind")? {
        db.execute("ALTER TABLE harness_steps ADD COLUMN kind TEXT", [])?;
    }
    if !all(db, "PRAGMA table_info(verification_artifacts)", [])?
        .iter()
        .any(|column| column["name"] == "file" && column["notnull"] == 1)
    {
        return Ok(());
    }
    db.execute_batch("SAVEPOINT verification_files")?;
    let result = db.execute_batch(
        "ALTER TABLE verification_artifacts RENAME TO verification_artifacts_old;
         CREATE TABLE verification_artifacts(turn TEXT NOT NULL REFERENCES turns(id),
             source TEXT NOT NULL,file TEXT REFERENCES files(id),kind TEXT NOT NULL,
             stamp TEXT NOT NULL,PRIMARY KEY(turn,source)) STRICT;
         INSERT INTO verification_artifacts SELECT * FROM verification_artifacts_old;
         DROP TABLE verification_artifacts_old;",
    );
    if result.is_err() {
        db.execute_batch("ROLLBACK TO verification_files")?;
    }
    db.execute_batch("RELEASE verification_files")?;
    Ok(result?)
}

fn table_has_column(db: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(all(db, &format!("PRAGMA table_info({table})"), [])?
        .iter()
        .any(|row| row["name"] == column))
}

fn step_failed(state: &str) -> bool {
    matches!(
        state.trim().to_ascii_lowercase().as_str(),
        "failed"
            | "error"
            | "declined"
            | "denied"
            | "cancelled"
            | "canceled"
            | "interrupted"
            | "aborted"
    )
}

fn is_file_write_step(name: &str, kind: Option<&str>) -> bool {
    if let Some(kind) = kind.map(str::trim) {
        if kind.eq_ignore_ascii_case("edit")
            || kind.eq_ignore_ascii_case("delete")
            || kind.eq_ignore_ascii_case("move")
        {
            return true;
        }
    }
    let bare = name.rsplit("__").next().unwrap_or(name).trim();
    let lower = bare.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "write"
            | "edit"
            | "multiedit"
            | "notebookedit"
            | "filechange"
            | "apply_patch"
            | "patch"
            | "write_file"
            | "edit_file"
            | "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "delete_file"
            | "replace"
    ) || lower.contains("apply_patch")
}

fn is_shell_step(name: &str, kind: Option<&str>) -> bool {
    if kind.is_some_and(|k| k.trim().eq_ignore_ascii_case("execute")) {
        return true;
    }
    let bare = name.rsplit("__").next().unwrap_or(name).trim();
    matches!(
        bare.to_ascii_lowercase().as_str(),
        "commandexecution" | "exec_command" | "bash" | "powershell" | "run_command" | "shell"
    )
}

fn extract_command(raw_args: &str) -> Option<String> {
    let trimmed = raw_args.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    let value = match value {
        Value::String(inner) => serde_json::from_str::<Value>(&inner).ok()?,
        other => other,
    };
    value
        .get("command")
        .or_else(|| value.get("CommandLine"))
        .or_else(|| value.get("cmd"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn flow_counts(db: &Connection, turn: &str) -> Result<(i64, i64)> {
    let mut deliverable = 0i64;
    let mut ui = 0i64;
    let mut stmt = db.prepare("SELECT call,result FROM flow_tool_calls WHERE turn=?")?;
    let rows = stmt
        .query_map([turn], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for (call_raw, result_raw) in rows {
        let Ok(call) = serde_json::from_str::<Value>(&call_raw) else {
            continue;
        };
        let Ok(result) = serde_json::from_str::<Value>(&result_raw) else {
            continue;
        };
        let name = string(&call["function"], "name");
        let status = result.get("status").and_then(Value::as_str).unwrap_or("");
        let has_error = result.get("error").is_some_and(|v| !v.is_null())
            || matches!(status, "error" | "failed");
        if DELIVERABLE_FLOW_TOOLS.contains(&name) {
            if !has_error {
                deliverable += 1;
            }
            continue;
        }
        if UI_STATE_FLOW_TOOLS.contains(&name) {
            if status != "error" {
                ui += 1;
            }
            continue;
        }
        if name == "run_shell"
            && !has_error
            && result.get("exitCode").and_then(Value::as_i64).unwrap_or(0) == 0
        {
            if let Some(cmd) = extract_command(string(&call["function"], "arguments")) {
                if mutating_command(&cmd)? {
                    deliverable += 1;
                }
            }
        }
    }
    Ok((deliverable, ui))
}

fn harness_deliverable_count(db: &Connection, turn: &str) -> Result<i64> {
    let has_id = table_has_column(db, "harness_steps", "id")?;
    let has_state = table_has_column(db, "harness_steps", "state")?;
    let has_kind = table_has_column(db, "harness_steps", "kind")?;
    let has_diag = has_id && data::table(db, "turn_step_diagnostics")?;
    let sql = match (has_id, has_state, has_kind, has_diag) {
        (true, true, true, true) => {
            "SELECT h.name,h.state,h.kind,s.arguments,coalesce(s.failed,0) FROM harness_steps h LEFT JOIN turn_step_diagnostics s ON s.turn=h.turn AND s.id=h.id WHERE h.turn=?"
        }
        (true, true, false, true) => {
            "SELECT h.name,h.state,NULL,s.arguments,coalesce(s.failed,0) FROM harness_steps h LEFT JOIN turn_step_diagnostics s ON s.turn=h.turn AND s.id=h.id WHERE h.turn=?"
        }
        (_, true, true, false) => "SELECT name,state,kind,NULL,0 FROM harness_steps WHERE turn=?",
        (_, true, false, false) => "SELECT name,state,NULL,NULL,0 FROM harness_steps WHERE turn=?",
        (_, false, true, false) => {
            "SELECT name,'completed',kind,NULL,0 FROM harness_steps WHERE turn=?"
        }
        _ => "SELECT name,'completed',NULL,NULL,0 FROM harness_steps WHERE turn=?",
    };
    let mut stmt = db.prepare(sql)?;
    let rows = stmt
        .query_map([turn], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut count = 0i64;
    for (name, state, kind, arguments, failed) in rows {
        if step_failed(&state) || failed != 0 {
            continue;
        }
        if is_file_write_step(&name, kind.as_deref()) {
            count += 1;
            continue;
        }
        if is_shell_step(&name, kind.as_deref()) {
            if let Some(cmd) = arguments.as_deref().and_then(extract_command) {
                if mutating_command(&cmd)? {
                    count += 1;
                }
            }
        }
    }
    Ok(count)
}

fn stamp(db: &Connection, turn: &str) -> Result<String> {
    let (flow_deliverable, flow_ui) = flow_counts(db, turn)?;
    let writes = harness_deliverable_count(db, turn)?;
    let files: i64 = db.query_row(
        "SELECT count(*) FROM generated_files WHERE turn=?",
        [turn],
        |r| r.get(0),
    )?;
    Ok(json!([flow_deliverable + flow_ui, writes, files]).to_string())
}

fn artifact(
    db: &Connection,
    turn: &str,
    source: &str,
    kind: &str,
    name: &str,
    bytes: &[u8],
) -> Result<()> {
    if exists(
        db,
        "SELECT 1 FROM verification_artifacts WHERE turn=? AND source=?",
        [turn, source],
    )? {
        return Ok(());
    }
    let row = one(db, "SELECT * FROM turns WHERE id=?", [turn])?.ok_or_else(Failure::storage)?;
    let file = uuid::Uuid::new_v4().to_string();
    db.execute_batch("SAVEPOINT verification_artifact")?;
    let result = (|| {
        db.execute(
            "INSERT INTO files(id,scope,name,digest,bytes,created) VALUES(?,?,?,?,?,?)",
            params![
                file,
                execution::scope(&row),
                name,
                format!("{:x}", Sha256::digest(bytes)),
                bytes,
                iso(db, crate::config::now())?
            ],
        )?;
        db.execute(
            "INSERT INTO verification_artifacts VALUES(?,?,?,?,?)",
            params![turn, source, file, kind, stamp(db, turn)?],
        )?;
        Ok(())
    })();
    if result.is_err() {
        let _ = db.execute_batch("ROLLBACK TO verification_artifact");
    }
    db.execute_batch("RELEASE verification_artifact")?;
    result
}

pub fn command(
    db: &Connection,
    turn: &str,
    id: &str,
    command: &str,
    exit_code: Option<i64>,
    explicit_check: bool,
) -> Result<()> {
    let check = explicit_check || check_command(command)?;
    let read = regex::Regex::new(r"(?:^|[;&|]\s*)(?:cat|head|tail|sed|wc|stat)\s")
        .map_err(|_| Failure::storage())?
        .is_match(&shell_command(command)?);
    if check || read && exit_code == Some(0) {
        // Shell output belongs to its step. Save the check receipt without a synthetic file.
        db.execute(
            "INSERT OR IGNORE INTO verification_artifacts(turn,source,kind,stamp) VALUES(?,?,?,?)",
            params![
                turn,
                format!("check:{id}"),
                if check { "check" } else { "file-check" },
                stamp(db, turn)?
            ],
        )?;
    }
    Ok(())
}

pub fn capture(db: &Connection, turn: &str) -> Result<()> {
    let mut statement=db.prepare("SELECT f.call_id,f.call,f.result,c.image FROM flow_tool_calls f LEFT JOIN computer_actions c ON c.turn=f.turn AND c.call_id=f.call_id WHERE f.turn=?")?;
    let rows = statement
        .query_map([turn], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<Vec<u8>>>(3)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for (id, call, result, image) in rows {
        let call: Value = serde_json::from_str(&call).map_err(|_| Failure::storage())?;
        let result: Value = serde_json::from_str(&result).map_err(|_| Failure::storage())?;
        if call["function"]["name"] == "run_shell" && result.get("error").is_none() {
            let args: Value = serde_json::from_str(string(&call["function"], "arguments"))
                .map_err(|_| Failure::storage())?;
            command(
                db,
                turn,
                &id,
                string(&args, "command"),
                result["exitCode"].as_i64(),
                args["check"] == true,
            )?;
        }
        if let Some(image) = image {
            artifact(
                db,
                turn,
                &format!("screenshot:{id}"),
                "screenshot",
                "verification-screenshot.png",
                &image,
            )?;
        }
    }
    Ok(())
}

fn evidence(db: &Connection, turn: &str, kind: &str) -> Result<bool> {
    match kind {
        "code"|"ui"=>exists(db,"SELECT 1 FROM verification_artifacts WHERE turn=? AND kind=? AND stamp=?",[turn,if kind=="code" {"check"}else{"screenshot"},&stamp(db,turn)?]),
        "routine"=>exists(db,"SELECT 1 FROM flow_tool_calls WHERE turn=? AND json_extract(call,'$.function.name')='read_routine' AND json_type(result,'$.error') IS NULL AND coalesce(json_extract(result,'$.routine.id'),json_extract(result,'$.id')) IS NOT NULL",[turn]),
        _=>Ok(exists(db,"SELECT 1 FROM verification_artifacts WHERE turn=? AND kind='file-check' AND stamp=?",[turn,&stamp(db,turn)?])? || exists(db,"SELECT 1 FROM flow_tool_calls WHERE turn=? AND json_extract(call,'$.function.name') IN ('read_attachment','read_workspace_file') AND json_type(result,'$.text')='text' AND after_output=(SELECT count(*) FROM generated_files WHERE turn=?)",[turn,turn])?),
    }
}

pub fn goal_evidence(db: &Connection, turn: &str, secrets: &[String]) -> Result<Vec<Value>> {
    capture(db, turn)?;
    let stamp = stamp(db, turn)?;
    let receipts=all(db,"SELECT v.kind,v.source,coalesce(j.call,s.arguments,'') AS check_input,
        coalesce(j.result,s.result,'') AS check_output,f.name,f.digest
        FROM verification_artifacts v
        LEFT JOIN flow_tool_calls j ON j.turn=v.turn AND v.source IN('check:'||j.call_id,'screenshot:'||j.call_id)
        LEFT JOIN turn_step_diagnostics s ON s.turn=v.turn AND v.source='check:'||s.id
        LEFT JOIN files f ON f.id=v.file
        WHERE v.turn=? AND v.stamp=? ORDER BY v.rowid DESC LIMIT 8",[turn,&stamp])?;
    let mut items=receipts.into_iter().map(|row| {
        let input=history::slice(string(&row,"check_input"),0,600);
        let output=history::slice(string(&row,"check_output"),0,3500);
        json!({"kind":row["kind"],"input":super::diagnostics::text(&input,secrets),
            "output":super::diagnostics::text(&output,secrets),"file":row["name"],"digest":row["digest"]})
    }).collect::<Vec<_>>();
    for row in all(db,"SELECT json_extract(call,'$.function.name') AS kind,substr(result,1,3500) AS output
        FROM flow_tool_calls WHERE turn=? AND json_extract(call,'$.function.name')
        IN('read_routine','read_workspace_file','read_attachment') AND json_type(result,'$.error') IS NULL
        AND after_output=(SELECT count(*) FROM generated_files WHERE turn=?)
        ORDER BY seq DESC LIMIT 4",[turn,turn])? {
        items.push(json!({"kind":row["kind"],"output":super::diagnostics::text(string(&row,"output"),secrets)}));
    }
    if let Some(row) = one(
        db,
        "SELECT review,kind FROM turn_verification WHERE turn=? AND stamp=? AND review IS NOT NULL",
        [turn, &stamp],
    )? {
        items.push(json!({"kind":row["kind"],"review":super::diagnostics::text(string(&row,"review"),secrets)}));
    }
    for (index, item) in items.iter_mut().enumerate() {
        item["id"] = json!(format!("check-{}", index + 1));
    }
    Ok(items)
}

pub fn review(db: &Connection, turn: &Value, args: &Value) -> Result<Value> {
    if !closed(args, &["kind", "review"])
        || !["code", "ui", "file", "routine"].contains(&string(args, "kind"))
        || string(args, "review").trim().is_empty()
        || string(args, "review").encode_utf16().count() > 2000
    {
        return Ok(json!({"verified":false,"error":"Invalid verification review."}));
    }
    let id = string(turn, "id");
    capture(db, id)?;
    if !evidence(db, id, string(args, "kind"))? {
        return Ok(
            json!({"verified":false,"missing":format!("Run the relevant {} check before recording the review.",string(args,"kind"))}),
        );
    }
    db.execute("INSERT INTO turn_verification(turn,review,kind,stamp) VALUES(?,?,?,?) ON CONFLICT(turn) DO UPDATE SET review=excluded.review,kind=excluded.kind,stamp=excluded.stamp",params![id,string(args,"review"),string(args,"kind"),stamp(db,id)?])?;
    Ok(json!({"verified":true,"evidenceInWorkLog":true}))
}

pub fn nudge(db: &Connection, id: &str, turn: &Value, profile: &Value) -> Result<bool> {
    if turn["agent"] == crate::mcp::guide::ID {
        return Ok(false);
    }
    if data::table(db, "guide_changes")?
        && exists(
            db,
            "SELECT 1 FROM guide_changes WHERE turn=? AND status='pending'",
            [id],
        )?
    {
        return Ok(false);
    }
    if data::table(db, "skill_proposals")?
        && exists(
            db,
            "SELECT 1 FROM skill_proposals sp, json_each(sp.evidence_turns) ev WHERE ev.value=? AND sp.status='pending' LIMIT 1",
            [id],
        )?
    {
        return Ok(false);
    }
    capture(db, id)?;
    let (flow_deliverable, flow_ui) = flow_counts(db, id)?;
    let harness_deliverable = harness_deliverable_count(db, id)?;
    let generated_count: i64 = db.query_row(
        "SELECT count(*) FROM generated_files WHERE turn=?",
        [id],
        |r| r.get(0),
    )?;
    let stamp = json!([
        flow_deliverable + flow_ui,
        harness_deliverable,
        generated_count
    ])
    .to_string();
    let used = one(db, "SELECT tool_budget_used FROM turns WHERE id=?", [id])?
        .ok_or_else(Failure::storage)?;
    let budget = profile["tool_budget"].as_i64().unwrap_or(90);
    if exists(db,"SELECT 1 FROM turn_verification WHERE turn=? AND (nudged=1 OR (review IS NOT NULL AND stamp=?))",[id,&stamp])? || exists(db,"SELECT 1 FROM verification_artifacts WHERE turn=? AND stamp=?",[id,&stamp])? || evidence(db,id,"routine")? || used["tool_budget_used"].as_i64().unwrap_or(0)>=budget || db.query_row("SELECT count(*) FROM harness_steps WHERE turn=?",[id],|r|r.get::<_,i64>(0))?>=budget {return Ok(false);}
    let generated = generated_count > 0;
    if generated && evidence(db, id, "file")? {
        return Ok(false);
    }
    let deliverable = generated || flow_deliverable > 0 || harness_deliverable > 0;
    if !deliverable {
        return Ok(false);
    }
    db.execute("INSERT INTO turn_verification(turn,nudged) VALUES(?,1) ON CONFLICT(turn) DO UPDATE SET nudged=1",[id])?;
    Ok(true)
}

pub fn receipt(db: &Connection, turn: &str, call: &str) -> Result<Option<Value>> {
    Ok(exists(
        db,
        "SELECT 1 FROM verification_artifacts WHERE turn=? AND source=? AND stamp=?",
        [turn, &format!("check:{call}"), &stamp(db, turn)?],
    )?
    .then(|| json!({"recorded":true,"evidenceInWorkLog":true})))
}

#[cfg(test)]
mod tests;
