//! Helpers shared by the task recovery topics.

use crate::sb_task_support::{expected_revisions, field, stage, task_revision, Prepared, Task};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::{canonical_json, digest_command, sha256_hex};
use minarbot_testkit::task_bridge::{Envelope, TaskFixture};

pub(super) fn agent_body(id: &str, name: &str, f: &TaskFixture) -> Value {
    json!({"requestId": id, "id": id, "name": name, "model": "fixture", "backupModel": "", "instructions": "Continue",
        "threadLimit": 2, "projectId": f.project, "homeDeviceId": f.home, "expectedProjectRevision": 1,
        "expectedHomeDeviceRevision": 1, "providerBinding": null})
}

pub(super) fn data(reply: &Envelope, field: &str) -> Value {
    reply.data()[field].clone()
}

pub(super) fn count(f: &TaskFixture, sql: &str) -> Result<Value> {
    field(f, sql, [], "n")
}

pub(super) fn now_millis() -> Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64)
}

pub(super) fn result_content(reply: &Envelope) -> Value {
    reply.data()["resultContent"].clone()
}

pub(super) async fn status_of(
    f: &TaskFixture,
    task: &mut Task,
    args: Value,
    name: &str,
) -> Result<Value> {
    let reply = stage(f, task, &args, name)
        .await?
        .run(f)
        .await?
        .expect_ok()?;
    Ok(result_content(&reply)["status"].clone())
}

pub(super) fn insert_thread(f: &TaskFixture, account: &str) -> Result<String> {
    let thread = new_id();
    f.db().execute(
        "INSERT INTO threads VALUES (?,?,'Side',1,0,0)",
        [&thread, &f.agent],
    )?;
    f.db().execute(
        "INSERT INTO record_scopes VALUES ('threads',?,?,?,'owner','thread',?)",
        [
            json!([thread]).to_string(),
            account.to_owned(),
            f.project.clone(),
            thread.clone(),
        ],
    )?;
    Ok(thread)
}

pub(super) fn insert_channel(f: &TaskFixture) -> Result<String> {
    let channel = new_id();
    f.db().execute("INSERT INTO channels(id,name,instructions,lead,revision,archived) VALUES (?,'Room','',NULL,1,0)", [&channel])?;
    f.db().execute(
        "INSERT INTO channel_members VALUES (?,?)",
        [&channel, &f.agent],
    )?;
    f.db().execute(
        "INSERT INTO record_scopes VALUES ('channels',?,?,?,'project','channel',?)",
        [
            json!([channel]).to_string(),
            f.owner.account_id.clone(),
            f.project.clone(),
            channel.clone(),
        ],
    )?;
    Ok(channel)
}

pub(super) fn channel_payload(channel: &str, text: &str) -> Value {
    json!({"v": 1, "kind": "channel", "channelId": channel, "routing": "assigned", "message": {"text": text, "files": []}})
}

pub(super) fn side_payload(thread: &str, text: &str) -> Value {
    json!({"v": 1, "kind": "side", "threadId": thread, "message": {"text": text, "files": []}})
}

pub(super) async fn lookup_data(
    f: &TaskFixture,
    actor: &minarbot_testkit::canonical::Account,
    task: &str,
) -> Result<Value> {
    Ok(f.lookup(actor, task).await?.expect_ok()?.data().clone())
}

/// `(resultDigest, resultRef)` of `content` for `action`.
pub(super) fn result_ref(task: &str, action: &str, content: &Value) -> (String, Value) {
    let digest = sha256_hex(canonical_json(content));
    let reference = json!({"v": 1, "taskId": task, "actionId": action, "digest": digest,
        "size": canonical_json(content).len(), "encoding": "canonical-json-v1"});
    (digest, reference)
}

pub(super) fn with(mut value: Value, change: Value) -> Value {
    if let (Some(target), Value::Object(fields)) = (value.as_object_mut(), change) {
        target.extend(fields);
    }
    value
}

/// `journalEntryBody(sourceAuthority, device, generation, entry)`.
pub(super) fn journal_entry_body(
    authority: &Value,
    device: &str,
    generation: i64,
    entry: &Value,
) -> Value {
    json!([
        "minarbot-journal-entry-v1",
        authority,
        device,
        generation,
        entry["taskId"],
        entry["actionId"],
        entry["sequence"],
        entry["executorGeneration"],
        entry["actionKind"],
        entry["payloadDigest"],
        entry["intentDigest"],
        entry.get("bindingId").cloned().unwrap_or(Value::Null),
        entry.get("bindingRevision").cloned().unwrap_or(Value::Null),
        entry["grantRevision"],
        entry["state"],
        entry["effectStatus"],
        entry.get("resultDigest").cloned().unwrap_or(Value::Null),
        entry.get("resultRef").cloned().unwrap_or(Value::Null),
        entry["journalSequence"]
    ])
}

/// `stopEvidenceBody(stop)`.
pub(super) fn stop_evidence_body(stop: &Value) -> Value {
    let children: Vec<Value> = stop["children"]
        .as_array()
        .map(|children| {
            children
                .iter()
                .map(|child| {
                    json!([
                        child["processId"],
                        child["processStart"],
                        child["processGroupId"]
                    ])
                })
                .collect()
        })
        .unwrap_or_default();
    json!([
        "minarbot-stop-evidence-v1",
        stop["sourceAuthority"],
        stop["taskId"],
        stop["actionId"],
        stop["sourceDeviceId"],
        stop["sourceDeviceGeneration"],
        stop["executorGeneration"],
        stop["bootId"],
        stop["processId"],
        stop["processStart"],
        stop["lockId"],
        stop["observationBootId"],
        stop["observation"],
        children,
        stop["observedAt"],
        stop["journalDigest"]
    ])
}

pub(super) async fn commit(f: &TaskFixture, p: &Prepared) -> Result<Envelope> {
    f.commit(&p.task, &p.action, p.commit.clone(), &p.token)
        .await?
        .expect_ok()
}

pub(super) async fn reconcile(f: &TaskFixture, p: &Prepared, body: Value) -> Result<Envelope> {
    f.task_op("reconcile", &p.task, body, &p.token).await
}

pub(super) fn report(p: &Prepared, state: &str, effect: &str, sequence: i64) -> Value {
    json!({"requestId": new_id(), "actionId": p.action, "ownership": p.ownership, "payloadDigest": p.payload_digest,
        "state": state, "effectStatus": effect, "journalSequence": sequence})
}

/// `initializeMemory` + `rememberMemory(db, scope, {text})`: a new automatic
/// note; returns its id.
pub(super) fn remember(f: &TaskFixture, scope: &str, text: &str) -> Result<String> {
    f.db().execute_batch(
        "CREATE TABLE IF NOT EXISTS memories(scope TEXT NOT NULL,id TEXT NOT NULL,text TEXT NOT NULL,essential INTEGER NOT NULL,revision INTEGER NOT NULL,removed INTEGER NOT NULL,PRIMARY KEY(scope,id)) STRICT;
         CREATE TABLE IF NOT EXISTS memory_commands(id TEXT PRIMARY KEY,request TEXT NOT NULL,result TEXT NOT NULL) STRICT;",
    )?;
    let columns = f.db().rows("PRAGMA table_info(memories)", [])?;
    if !columns
        .iter()
        .any(|column| column["name"] == "selection_locked")
    {
        f.db().execute_batch("ALTER TABLE memories ADD COLUMN selection_locked INTEGER NOT NULL DEFAULT 1 CHECK(selection_locked IN (0,1))")?;
    }
    let id = new_id();
    f.db().execute(
        "INSERT INTO memories(scope,id,text,essential,revision,removed,selection_locked) VALUES (?,?,?,0,1,0,0)",
        [scope, &id, text],
    )?;
    Ok(id)
}

/// `seedSkillVersion(db, id, {revision, name, description, content})`.
pub(super) fn save_skill(
    f: &TaskFixture,
    id: &str,
    revision: i64,
    name: &str,
    description: &str,
    content: &str,
) -> Result<()> {
    let next = revision + 1;
    f.db().execute(
        "INSERT INTO skills VALUES (?,?,?) ON CONFLICT(id) DO UPDATE SET name=excluded.name,revision=excluded.revision",
        (id, name, next),
    )?;
    f.db().execute(
        "INSERT INTO skill_versions VALUES (?,?,?,?,?)",
        (id, next, name, description, content),
    )?;
    Ok(())
}

pub(super) fn scope_row(
    f: &TaskFixture,
    table: &str,
    key: Value,
    account: &str,
    project: &str,
    visibility: &str,
    root: &str,
) -> Result<()> {
    f.db().execute(
        "INSERT INTO record_scopes VALUES (?,?,?,?,?,?,?)",
        [
            table,
            &key.to_string(),
            account,
            project,
            visibility,
            "agent",
            root,
        ],
    )?;
    Ok(())
}

pub(super) fn read_intent(
    task: &str,
    action: &str,
    sequence: i64,
    ownership: &Value,
    digest: &str,
    reference: &Value,
) -> String {
    digest_command(&json!([
        task,
        action,
        sequence,
        ownership,
        digest,
        "read",
        reference["snapshotId"],
        reference["digest"],
        null,
        null,
        1,
        null,
        null,
        null
    ]))
}

pub(super) async fn run_tool(
    f: &TaskFixture,
    task: &mut Task,
    name: &str,
    args: Value,
) -> Result<Value> {
    Ok(result_content(
        &stage(f, task, &args, name)
            .await?
            .run(f)
            .await?
            .expect_ok()?,
    ))
}

/// A context mutation for a tool call that was never prepared (a forced call).
pub(super) async fn forced(
    f: &TaskFixture,
    task: &Task,
    name: &str,
    arguments: &str,
) -> Result<Envelope> {
    let expected = task_revision(f, task).await?;
    let call = json!({"id": new_id(), "function": {"name": name, "arguments": arguments}});
    let digest = minarbot_testkit::task_bridge::tool_digest(&call, &expected, None);
    f.task_op(
        "context-mutations",
        &task.id,
        json!({"requestId": new_id(), "actionId": new_id(), "ownership": task.ownership, "toolCall": call,
            "expectedRevision": expected, "payloadDigest": digest}),
        &task.token,
    )
    .await
}

pub(super) async fn offered_tools(f: &TaskFixture, task: &Task) -> Result<Value> {
    let revision = task_revision(f, task).await?;
    let context = f
        .task_op("context", &task.id, json!({"requestId": new_id(), "ownership": task.ownership, "expectedTaskRevision": revision}), &task.token)
        .await?
        .expect_ok()?;
    Ok(context.data()["snapshot"]["tools"].clone())
}

pub(super) fn not_found(result: &Value) -> bool {
    result["error"]
        .as_str()
        .is_some_and(|error| error.contains("not found"))
}

pub(super) async fn new_project(f: &TaskFixture, name: &str) -> Result<String> {
    let project = new_id();
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/projects",
        Some(json!({"requestId": new_id(), "id": project, "name": name})),
        &f.owner,
    )
    .await?
    .expect_ok()?;
    Ok(project)
}

/// Acquire an admitted task by id; `actor` looks it up.
pub(super) async fn begin(
    f: &TaskFixture,
    id: &str,
    actor: &minarbot_testkit::canonical::Account,
) -> Result<Task> {
    let (token, ownership, _) = f.acquire_task(id).await?;
    Ok(Task {
        id: id.to_owned(),
        token,
        ownership,
        actor: actor.clone(),
        sequence: 0,
    })
}

/// Admit a `kind` task for `agent` in `project` as `actor`; side threads and
/// channels must already exist (`root`).
pub(super) async fn admit_for(
    f: &TaskFixture,
    agent: &str,
    actor: &minarbot_testkit::canonical::Account,
    project: &str,
    kind: &str,
    root: &str,
    text: &str,
) -> Result<String> {
    let payload = match kind {
        "side" => side_payload(root, text),
        "channel" => channel_payload(root, text),
        _ => json!({"v": 1, "kind": "direct", "message": {"text": text, "files": []}}),
    };
    let command = f.command(json!({"agentId": agent, "projectId": project, "expectedRevisions": expected_revisions(&payload), "payload": payload}));
    f.admit(actor, &command).await?.expect_ok()?;
    Ok(command["requestId"].as_str().ok_or("task")?.to_owned())
}

pub(super) fn side_thread(
    f: &TaskFixture,
    agent: &str,
    account: &str,
    project: &str,
) -> Result<String> {
    let thread = new_id();
    f.db().execute(
        "INSERT INTO threads(id,agent,name) VALUES (?,?,'Side')",
        [&thread, agent],
    )?;
    f.db().execute(
        "INSERT INTO record_scopes VALUES ('threads',?,?,?,'owner','thread',?)",
        [
            json!([thread]).to_string(),
            account.to_owned(),
            project.to_owned(),
            thread.clone(),
        ],
    )?;
    Ok(thread)
}

pub(super) fn lead_channel(f: &TaskFixture, members: &[&str]) -> Result<String> {
    let channel = new_id();
    f.db().execute(
        "INSERT INTO channels(id,name,instructions,lead) VALUES (?,'Room','',?)",
        [&channel, &f.agent],
    )?;
    for member in members {
        f.db().execute(
            "INSERT INTO channel_members VALUES (?,?)",
            [&channel, *member],
        )?;
    }
    f.db().execute(
        "INSERT INTO record_scopes VALUES ('channels',?,?,?,'project','channel',?)",
        [
            json!([channel]).to_string(),
            f.owner.account_id.clone(),
            f.project.clone(),
            channel.clone(),
        ],
    )?;
    Ok(channel)
}

pub(super) fn children(f: &TaskFixture, request: &Value) -> Result<Vec<String>> {
    Ok(f.db()
        .rows(
            "SELECT turn FROM agent_deliveries WHERE request=? ORDER BY turn",
            [request.as_str().unwrap_or_default()],
        )?
        .iter()
        .filter_map(|row| row["turn"].as_str().map(str::to_owned))
        .collect())
}

pub(super) async fn task_state(
    f: &TaskFixture,
    actor: &minarbot_testkit::canonical::Account,
    task: &str,
) -> Result<Value> {
    Ok(lookup_data(f, actor, task).await?["state"].clone())
}
