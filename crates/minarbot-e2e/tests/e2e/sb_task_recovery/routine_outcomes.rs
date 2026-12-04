//! Routine outcome results, their receipts and late or forced outcomes.

use crate::sb_task_support::{field, routine_task, stage, start, task_revision};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::sha256_hex;
use minarbot_testkit::task_bridge::TaskFixture;

async fn outcome_state(f: &TaskFixture, task: &str) -> Result<(Value, Value, Value)> {
    Ok((
        field(f, "SELECT state FROM tasks WHERE id=?", [task], "state")?,
        field(
            f,
            "SELECT no_update FROM turns WHERE id=?",
            [task],
            "no_update",
        )?,
        field(
            f,
            "SELECT stopped FROM execution_owners WHERE task=?",
            [task],
            "stopped",
        )?,
    ))
}

#[tokio::test]
async fn canonical_routine_outcomes_validate_reasons_and_atomically_retain_result_receipt_and_task_state(
) -> Result<()> {
    for name in ["no_update", "report_failure"] {
        let f = TaskFixture::new(&["no_update", "report_failure"], None).await?;
        let (mut task, occurrence) = routine_task(&f).await?;
        for reason in [
            json!({}),
            json!({"reason": null}),
            json!({"reason": 0}),
            json!({"reason": ""}),
            json!({"reason": "  "}),
            json!({"reason": "x".repeat(2001)}),
            json!({"reason": "null\u{0}byte"}),
        ] {
            let result = stage(&f, &mut task, &reason, name)
                .await?
                .run(&f)
                .await?
                .expect_ok()?;
            ensure!(
                result.data()["resultContent"]["status"] == 400,
                "{name} {reason}: {}",
                result.body
            );
            ensure!(
                outcome_state(&f, &task.id).await? == (json!("running"), json!(0), json!(0)),
                "{name} {reason} changed state"
            );
        }
        f.db().execute_batch(
            "CREATE TABLE IF NOT EXISTS files(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE,scope TEXT,name TEXT,digest TEXT,bytes BLOB,created TEXT);
             CREATE TABLE IF NOT EXISTS generated_files(seq INTEGER PRIMARY KEY AUTOINCREMENT,turn TEXT,file TEXT,call_id TEXT,call TEXT,after_action INTEGER);",
        )?;
        let file = new_id();
        let bytes = b"Evidence collected before terminal outcome".to_vec();
        f.db().execute(
            "INSERT INTO files(id,scope,name,digest,bytes,created) VALUES (?,'fixture','partial.txt',?,?,'fixture')",
            (file.clone(), sha256_hex(&bytes), bytes.clone()),
        )?;
        f.db().execute(
            "INSERT INTO generated_files(turn,file,call_id,call,after_action) VALUES (?,?,'partial',?,0)",
            [task.id.clone(), file.clone(), json!({"function": {"name": "create_text_file"}}).to_string()],
        )?;
        f.db().execute(
            "INSERT INTO record_scopes VALUES ('files',?,?,?,'owner','agent',?)",
            [
                json!([file]).to_string(),
                f.member.account_id.clone(),
                f.project.clone(),
                f.agent.clone(),
            ],
        )?;
        let reason = "r".repeat(2000);
        let command = stage(&f, &mut task, &json!({"reason": reason}), name).await?;
        let before = field(
            &f,
            "SELECT revision FROM tasks WHERE id=?",
            [&task.id],
            "revision",
        )?;
        f.db().execute_batch("CREATE TRIGGER fail_outcome_receipt BEFORE INSERT ON receipts WHEN NEW.scope LIKE 'tasks:context-mutations:%' BEGIN SELECT RAISE(ABORT,'outcome receipt failed'); END")?;
        command.run(&f).await?.expect_code("storage_failed")?;
        ensure!(
            outcome_state(&f, &task.id).await? == (json!("running"), json!(0), json!(0)),
            "{name}: failed receipt changed state"
        );
        ensure!(
            field(
                &f,
                "SELECT revision FROM tasks WHERE id=?",
                [&task.id],
                "revision"
            )? == before,
            "{name}: revision moved"
        );
        ensure!(
            field(
                &f,
                "SELECT 1 AS x FROM task_results WHERE action=?",
                [command.action()],
                "x"
            )?
            .is_null(),
            "{name}: result kept"
        );
        ensure!(
            field(
                &f,
                "SELECT 1 AS x FROM task_reports WHERE action=?",
                [command.action()],
                "x"
            )?
            .is_null(),
            "{name}: report kept"
        );
        f.db().execute_batch("DROP TRIGGER fail_outcome_receipt")?;
        let saved = command.run(&f).await?.expect_ok()?;
        ensure!(
            saved.data()["resultContent"]["reason"] == reason.as_str(),
            "{name}: saved reason"
        );
        ensure!(
            f.db().blob("SELECT bytes FROM files WHERE id=?", [&file])? == bytes,
            "{name}: evidence bytes"
        );
        ensure!(
            field(
                &f,
                "SELECT file FROM generated_files WHERE turn=?",
                [&task.id],
                "file"
            )? == file.as_str(),
            "{name}: evidence file"
        );
        ensure!(
            command.run(&f).await?.body == saved.body,
            "{name}: exact retry"
        );
        let (step, state) = if name == "no_update" {
            ("skipped", "done")
        } else {
            ("failed", "failed")
        };
        f.db().execute(
            "UPDATE routine_steps SET state=? WHERE occurrence=?",
            [step, occurrence.as_str()],
        )?;
        f.db().execute(
            "UPDATE routine_occurrences SET state=? WHERE id=?",
            [state, occurrence.as_str()],
        )?;
        ensure!(
            command.run(&f).await?.body == saved.body,
            "{name}: settlement blocked recovery"
        );
        let execution = f
            .task_op(
                "execution",
                &task.id,
                json!({"requestId": new_id(), "ownership": task.ownership}),
                &task.token,
            )
            .await?
            .expect_ok()?;
        let terminal = if name == "no_update" {
            "completed"
        } else {
            "failed"
        };
        ensure!(
            execution.data()["state"] == terminal,
            "{name}: execution {}",
            execution.body
        );
        f.db().execute(
            "UPDATE collaborator_agents SET enabled=0,revision=revision+1 WHERE project=? AND account=? AND agent=?",
            [&f.project, &f.member.account_id, &f.agent],
        )?;
        command.run(&f).await?.expect_code("execution_denied")?;
    }
    Ok(())
}

#[tokio::test]
async fn canonical_routine_outcomes_deny_forced_ordinary_chat_and_descendant_calls() -> Result<()> {
    for name in ["no_update", "report_failure"] {
        let f = TaskFixture::new(&["no_update", "report_failure"], None).await?;
        let (task, _) = routine_task(&f).await?;
        let direct = start(&f, &f.owner, None).await?;
        let descendant = start(&f, &f.member, None).await?;
        f.db().execute(
            "UPDATE turns SET parent=? WHERE id=?",
            [&task.id, &descendant.id],
        )?;
        let side = new_id();
        let channel = new_id();
        f.db().execute(
            "INSERT INTO threads(id,agent,name) VALUES (?,?,'Side')",
            [&side, &f.agent],
        )?;
        f.db().execute(
            "INSERT INTO record_scopes VALUES ('threads',?,?,?,'owner','thread',?)",
            [
                json!([side]).to_string(),
                f.owner.account_id.clone(),
                f.project.clone(),
                side.clone(),
            ],
        )?;
        f.db().execute(
            "INSERT INTO channels(id,name,instructions) VALUES (?,'Room','Help')",
            [&channel],
        )?;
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
        let side_task = start(&f, &f.owner, Some(json!({"v": 1, "kind": "side", "threadId": side, "message": {"text": "Ordinary side chat", "files": []}}))).await?;
        let channel_task = start(&f, &f.owner, Some(json!({"v": 1, "kind": "channel", "channelId": channel, "routing": "assigned", "message": {"text": "Ordinary channel", "files": []}}))).await?;
        for mut task in [direct, descendant, side_task, channel_task] {
            let revision = task_revision(&f, &task).await?;
            let context = f
                .task_op("context", &task.id, json!({"requestId": new_id(), "ownership": task.ownership, "expectedTaskRevision": revision}), &task.token)
                .await?
                .expect_ok()?;
            let offered = context.data()["snapshot"]["tools"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            ensure!(
                !offered.iter().any(|tool| ["no_update", "report_failure"]
                    .contains(&tool["function"]["name"].as_str().unwrap_or_default())),
                "{name}: outcome tools offered to an ordinary task"
            );
            let command = stage(
                &f,
                &mut task,
                &json!({"reason": "Forced terminal call"}),
                name,
            )
            .await?;
            command.run(&f).await?.expect_code("execution_denied")?;
            ensure!(
                field(
                    &f,
                    "SELECT state FROM tasks WHERE id=?",
                    [&task.id],
                    "state"
                )? == "running",
                "{name}: state changed"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn canonical_routine_outcomes_reject_late_results_after_pause_cancel_revoke_or_context_change(
) -> Result<()> {
    for change in [
        "pause",
        "cancel",
        "revoke",
        "capability",
        "scope",
        "rules",
        "setup",
        "unknown-field",
    ] {
        let f = TaskFixture::new(&["no_update", "report_failure"], None).await?;
        let (mut task, _) = routine_task(&f).await?;
        let args = if change == "unknown-field" {
            json!({"reason": "No changes", "taskId": task.id})
        } else {
            json!({"reason": "No changes"})
        };
        let command = stage(&f, &mut task, &args, "no_update").await?;
        match change {
            "pause" | "cancel" => {
                f.control(&task.actor, &task.id, json!({"requestId": new_id(), "expectedRevision": command.request["expectedRevision"], "operation": change}))
                    .await?;
            }
            "revoke" => {
                f.db().execute(
                    "UPDATE collaborator_agents SET enabled=0,revision=revision+1 WHERE project=? AND account=? AND agent=?",
                    [&f.project, &f.member.account_id, &f.agent],
                )?;
            }
            "scope" => {
                f.db().execute(
                    "DELETE FROM record_scopes WHERE table_name='routine_occurrences'",
                    [],
                )?;
            }
            "capability" => {
                f.db().execute(
                    "UPDATE agent_projects SET capabilities_json=?,revision=revision+1 WHERE project=? AND agent=?",
                    [json!({"v": 1, "tools": [], "resources": []}).to_string(), f.project.clone(), f.agent.clone()],
                )?;
            }
            "rules" => {
                f.db().execute("UPDATE agent_projects SET rules='Changed',revision=revision+1 WHERE project=? AND agent=?", [&f.project, &f.agent])?;
            }
            "setup" => {
                f.db()
                    .execute("UPDATE turns SET profile_setup=1 WHERE id=?", [&task.id])?;
            }
            _ => {}
        }
        let refused = command.run(&f).await?;
        ensure!(
            !refused.ok()
                && [
                    "execution_denied",
                    "task_not_runnable",
                    "stale_revision",
                    "context_stale",
                    "unknown_field",
                    "ownership_conflict"
                ]
                .contains(&refused.code().unwrap_or_default()),
            "{change}: {}",
            refused.body
        );
        ensure!(
            field(
                &f,
                "SELECT no_update FROM turns WHERE id=?",
                [&task.id],
                "no_update"
            )? == 0,
            "{change}: no_update set"
        );
        ensure!(
            field(
                &f,
                "SELECT 1 AS x FROM task_results WHERE action=?",
                [command.action()],
                "x"
            )?
            .is_null(),
            "{change}: result saved"
        );
        ensure!(
            field(
                &f,
                "SELECT state FROM tasks WHERE id=?",
                [&task.id],
                "state"
            )? != "completed",
            "{change}: completed"
        );
    }
    Ok(())
}
