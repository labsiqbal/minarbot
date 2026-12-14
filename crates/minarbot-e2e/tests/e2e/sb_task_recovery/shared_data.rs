//! Shared data queries, their receipts and cancellation of SQL workers.

use super::support::agent_body;
use crate::sb_task_support::{field, stage, start, task_revision, Task};
use minarbot_testkit::prelude::*;
use minarbot_testkit::read_gate::ReadGate;
use minarbot_testkit::task_bridge::{Envelope, TaskFixture};

async fn query(
    f: &TaskFixture,
    task: &mut Task,
    sql: &str,
    parameters: Option<Value>,
) -> Result<Envelope> {
    let mut args = json!({"sql": sql});
    if let Some(parameters) = parameters {
        args["parameters"] = parameters;
    }
    stage(f, task, &args, "query_data").await?.run(f).await
}

#[tokio::test]
async fn canonical_shared_data_keeps_schema_ownership_collaborator_scope_validation_and_atomic_receipts(
) -> Result<()> {
    let f = TaskFixture::new(&["query_data", "list_data_tables"], None).await?;
    let mut first = start(&f, &f.owner, None).await?;
    let created = query(&f, &mut first, "CREATE TABLE notes(text TEXT)", None)
        .await?
        .expect_ok()?;
    ensure!(
        created.data()["resultContent"]["revision"] == 1,
        "create: {}",
        created.body
    );
    let second_agent = new_id();
    let mut body = agent_body(&second_agent, "Other data agent", &f);
    body["instructions"] = json!("Use project data");
    f.human(
        minarbot_testkit::http::Method::POST,
        "/api/agents",
        Some(body),
        &f.owner,
    )
    .await?
    .expect_ok()?;
    f.db().execute(
        "UPDATE agent_projects SET capabilities_json=? WHERE agent=?",
        [
            json!({"v": 1, "tools": ["query_data", "list_data_tables"], "resources": []})
                .to_string(),
            second_agent.clone(),
        ],
    )?;
    f.db().execute(
        "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
        [&f.project, &f.member.account_id, &f.agent],
    )?;
    let mut collaborator = start(&f, &f.member, None).await?;
    let inserted = query(
        &f,
        &mut collaborator,
        "INSERT INTO notes VALUES (?)",
        Some(json!(["Shared project row"])),
    )
    .await?
    .expect_ok()?;
    ensure!(
        inserted.data()["resultContent"]["revision"] == 2,
        "collaborator insert: {}",
        inserted.body
    );
    let command = f.command(json!({"agentId": second_agent}));
    let accepted = f.admit(&f.owner, &command).await?.expect_ok()?;
    ensure!(
        accepted.status == 202,
        "admission status: {}",
        accepted.status
    );
    let task_id = command["requestId"].as_str().ok_or("task")?.to_owned();
    let (token, ownership, _) = f.acquire_task(&task_id).await?;
    let mut other = Task {
        id: task_id,
        token,
        ownership,
        actor: f.owner.clone(),
        sequence: 0,
    };
    let dropped = query(&f, &mut other, "DROP TABLE notes", None)
        .await?
        .expect_ok()?;
    ensure!(
        dropped.data()["resultContent"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("authorized")),
        "foreign schema owner dropped the table: {}",
        dropped.body
    );
    let rows = query(&f, &mut other, "SELECT * FROM notes", None)
        .await?
        .expect_ok()?;
    ensure!(
        rows.data()["resultContent"]["rows"] == json!([["Shared project row"]]),
        "rows: {}",
        rows.body
    );
    for args in [
        json!({"sql": ""}),
        json!({"sql": "SELECT 1; SELECT 2"}),
        json!({"sql": "ATTACH DATABASE '/tmp/private' AS hidden"}),
        json!({"sql": "SELECT ?", "parameters": [true]}),
    ] {
        let result = stage(&f, &mut first, &args, "query_data")
            .await?
            .run(&f)
            .await?
            .expect_ok()?;
        ensure!(
            result.data()["resultContent"]["error"].is_string(),
            "{args}: {}",
            result.body
        );
    }
    let insert = stage(
        &f,
        &mut first,
        &json!({"sql": "INSERT INTO notes VALUES (?)", "parameters": ["Atomic row"]}),
        "query_data",
    )
    .await?;
    f.db().execute_batch("CREATE TRIGGER reject_data_result BEFORE INSERT ON task_results BEGIN SELECT RAISE(ABORT,'result journal failed'); END")?;
    insert.run(&f).await?.expect_code("storage_failed")?;
    ensure!(
        field(
            &f,
            "SELECT revision FROM shared_data WHERE project=?",
            [&f.project],
            "revision"
        )? == 2,
        "failed result changed data"
    );
    f.db().execute_batch("DROP TRIGGER reject_data_result")?;
    let saved = insert.run(&f).await?.expect_ok()?;
    ensure!(
        saved.data()["resultContent"]["revision"] == 3,
        "insert: {}",
        saved.body
    );
    ensure!(insert.run(&f).await?.body == saved.body, "insert receipt");
    let ordered = query(
        &f,
        &mut first,
        "SELECT text FROM notes ORDER BY rowid",
        None,
    )
    .await?
    .expect_ok()?;
    ensure!(
        ordered.data()["resultContent"]["rows"] == json!([["Shared project row"], ["Atomic row"]]),
        "rows: {}",
        ordered.body
    );
    let denied = stage(
        &f,
        &mut collaborator,
        &json!({"sql": "INSERT INTO notes VALUES ('Revoked')"}),
        "query_data",
    )
    .await?;
    let revoke = async {
        f.db().execute(
            "UPDATE collaborator_agents SET enabled=0,revision=2 WHERE project=? AND account=? AND agent=?",
            [&f.project, &f.member.account_id, &f.agent],
        )
    };
    let (denied_work, revoked) = tokio::join!(denied.run(&f), revoke);
    revoked?;
    denied_work?.expect_code("execution_denied")?;
    ensure!(
        field(
            &f,
            "SELECT revision FROM shared_data WHERE project=?",
            [&f.project],
            "revision"
        )? == 3,
        "revoked write applied"
    );
    stage(
        &f,
        &mut first,
        &json!({"sql": "SELECT 1", "project": f.project}),
        "query_data",
    )
    .await?
    .run(&f)
    .await?
    .expect_code("unknown_field")?;
    Ok(())
}

#[tokio::test]
async fn canonical_shared_data_rechecks_cancellation_and_authority_across_worker_io_and_preserves_concurrent_conflicts(
) -> Result<()> {
    // Holds each shared data worker the server starts while armed.
    let gate = ReadGate::new("--shared-data-worker");
    let f = TaskFixture::with(&["query_data", "list_data_tables"], |config| {
        config.read_gate(&gate)
    })
    .await?;
    let result = async {
        let mut first = start(&f, &f.owner, None).await?;
        let mut second = start(&f, &f.owner, None).await?;
        stage(
            &f,
            &mut first,
            &json!({"sql": "CREATE TABLE notes(text TEXT)"}),
            "query_data",
        )
        .await?
        .run(&f)
        .await?
        .expect_ok()?;
        let pending = stage(
            &f,
            &mut first,
            &json!({"sql": "INSERT INTO notes VALUES ('Once')"}),
            "query_data",
        )
        .await?;
        gate.arm()?;
        let third = async {
            gate.started(2).await?;
            let busy = pending.run(&f).await?;
            gate.release();
            Ok::<_, minarbot_testkit::Error>(busy)
        };
        let (saved, duplicate, busy) = tokio::join!(pending.run(&f), pending.run(&f), third);
        busy?.expect_code("server_capacity")?;
        let (saved, duplicate) = (saved?.expect_ok()?, duplicate?.expect_ok()?);
        ensure!(duplicate.body == saved.body, "duplicate run differs");
        ensure!(
            saved.data()["resultContent"]["revision"] == 2,
            "once: {}",
            saved.body
        );
        let a = stage(
            &f,
            &mut first,
            &json!({"sql": "INSERT INTO notes VALUES ('First')"}),
            "query_data",
        )
        .await?;
        let b = stage(
            &f,
            &mut second,
            &json!({"sql": "INSERT INTO notes VALUES ('Second')"}),
            "query_data",
        )
        .await?;
        gate.arm()?;
        let release = async {
            gate.started(2).await?;
            gate.release();
            Ok::<_, minarbot_testkit::Error>(())
        };
        let (left, right, released) = tokio::join!(a.run(&f), b.run(&f), release);
        released?;
        let results = [left?.expect_ok()?, right?.expect_ok()?];
        let errors: Vec<&Envelope> = results
            .iter()
            .filter(|result| result.data()["resultContent"]["error"].is_string())
            .collect();
        ensure!(
            errors.len() == 1,
            "concurrent conflicts: {:?}",
            results
                .iter()
                .map(|result| &result.body)
                .collect::<Vec<_>>()
        );
        ensure!(
            errors[0].data()["resultContent"]["error"]
                .as_str()
                .is_some_and(|error| error.contains("Data changed")),
            "conflict: {}",
            errors[0].body
        );
        gate.arm()?;
        let stale = stage(
            &f,
            &mut first,
            &json!({"sql": "INSERT INTO notes VALUES ('Stale')"}),
            "query_data",
        )
        .await?;
        let change = async {
            gate.started(1).await?;
            f.db().execute(
                "UPDATE agents SET revision=revision+1 WHERE id=?",
                [&f.agent],
            )?;
            gate.release();
            Ok::<_, minarbot_testkit::Error>(())
        };
        let (stale_result, changed) = tokio::join!(stale.run(&f), change);
        changed?;
        stale_result?.expect_code("context_stale")?;
        ensure!(
            field(
                &f,
                "SELECT revision FROM shared_data WHERE project=?",
                [&f.project],
                "revision"
            )? == 3,
            "stale write applied"
        );
        gate.arm()?;
        let cancelled = stage(
            &f,
            &mut second,
            &json!({"sql": "INSERT INTO notes VALUES ('Cancelled')"}),
            "query_data",
        )
        .await?;
        let cancel = async {
            gate.started(1).await?;
            let revision = task_revision(&f, &second).await?;
            f.control(
                &f.owner,
                &second.id,
                json!({"requestId": new_id(), "expectedRevision": revision, "operation": "cancel"}),
            )
            .await?;
            Ok::<_, minarbot_testkit::Error>(())
        };
        let (cancelled_result, cancelled_task) = tokio::join!(cancelled.run(&f), cancel);
        cancelled_task?;
        cancelled_result?.expect_code("ownership_conflict")?;
        ensure!(
            field(
                &f,
                "SELECT revision FROM shared_data WHERE project=?",
                [&f.project],
                "revision"
            )? == 3,
            "cancelled write applied"
        );
        Ok(())
    }
    .await;
    gate.release();
    result
}

#[tokio::test]
async fn canonical_cancellation_kills_sql_workers_and_releases_query_capacity() -> Result<()> {
    let f = TaskFixture::new(&["query_data"], None).await?;
    let mut tasks = [
        start(&f, &f.owner, None).await?,
        start(&f, &f.owner, None).await?,
    ];
    let sql = "WITH RECURSIVE forever(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM forever) SELECT sum(n) FROM forever";
    let mut staged = Vec::new();
    for task in &mut tasks {
        staged.push(stage(&f, task, &json!({"sql": sql}), "query_data").await?);
    }
    let started = tokio::time::Instant::now();
    let cancel = async {
        for task in &tasks {
            let revision = task_revision(&f, task).await?;
            f.control(
                &f.owner,
                &task.id,
                json!({"requestId": new_id(), "expectedRevision": revision, "operation": "cancel"}),
            )
            .await?;
        }
        Ok::<_, minarbot_testkit::Error>(())
    };
    let (first, second, cancelled) = tokio::join!(staged[0].run(&f), staged[1].run(&f), cancel);
    cancelled?;
    ensure!(!first?.ok() && !second?.ok(), "cancelled queries completed");
    ensure!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "cancelled workers ran to their deadline: {:?}",
        started.elapsed()
    );
    let mut next = start(&f, &f.owner, None).await?;
    let result = query(&f, &mut next, "SELECT 42", None).await?.expect_ok()?;
    ensure!(
        result.data()["resultContent"]["rows"] == json!([[42]]),
        "capacity not released: {}",
        result.body
    );
    Ok(())
}
