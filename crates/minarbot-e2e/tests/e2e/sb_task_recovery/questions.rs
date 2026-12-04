//! Questions asked by tasks and the answers humans give them.

use super::support::{
    channel_payload, insert_channel, insert_thread, lookup_data, result_content, side_payload,
    status_of,
};
use crate::sb_task_support::{stage, start};
use minarbot_testkit::prelude::*;
use minarbot_testkit::task_bridge::TaskFixture;

#[tokio::test]
async fn canonical_questions_validate_limits_and_atomically_pause_answer_and_retain_cancellation(
) -> Result<()> {
    let f = TaskFixture::new(&["ask_user"], None).await?;
    let _stream = f.connect("Asia/Jakarta", 1).await?;
    let mut task = start(&f, &f.owner, None).await?;
    for args in [
        json!({"question": "?", "choices": ["Yes", " Yes "]}),
        json!({"question": "", "choices": []}),
        json!({"question": "?", "choices": vec!["x"; 9]}),
        json!({"question": "?", "choices": [2]}),
        json!({"question": "x".repeat(2001), "choices": []}),
    ] {
        ensure!(
            status_of(&f, &mut task, args.clone(), "ask_user").await? == 400,
            "{args} accepted"
        );
    }
    ensure!(
        lookup_data(&f, &f.owner, &task.id).await?["questions"] == json!([]),
        "invalid question stored"
    );
    let ask = stage(
        &f,
        &mut task,
        &json!({"question": " Continue? ", "choices": [" Yes ", "No"]}),
        "ask_user",
    )
    .await?;
    f.db().execute_batch("CREATE TRIGGER fail_question_result BEFORE INSERT ON task_results BEGIN SELECT RAISE(ABORT,'question result failed'); END")?;
    ask.run(&f).await?.expect_code("storage_failed")?;
    let unchanged = lookup_data(&f, &f.owner, &task.id).await?;
    ensure!(
        unchanged["questions"] == json!([]) && unchanged["state"] == "running",
        "failed question changed the task: {unchanged}"
    );
    f.db().execute_batch("DROP TRIGGER fail_question_result")?;
    let saved = ask.run(&f).await?.expect_ok()?;
    let question = result_content(&saved)["id"]
        .as_str()
        .ok_or("question id")?
        .to_owned();
    ensure!(ask.run(&f).await?.body == saved.body, "question receipt");
    ensure!(
        lookup_data(&f, &f.owner, &task.id).await?["state"] == "paused",
        "question did not pause"
    );
    f.control(
        &f.owner,
        &task.id,
        json!({"requestId": new_id(), "expectedRevision": saved.receipt()["recordRevision"],
        "operation": "reassign", "recipientAgentId": f.agent}),
    )
    .await?
    .expect_code("question_pending")?;
    let answer = json!({"requestId": new_id(), "expectedRevision": saved.receipt()["recordRevision"], "text": "Yes"});
    f.db().execute_batch("CREATE TRIGGER fail_question_answer BEFORE INSERT ON question_answers BEGIN SELECT RAISE(ABORT,'answer failed'); END")?;
    f.answer(&f.owner, &task.id, &question, answer.clone())
        .await?
        .expect_code("storage_failed")?;
    let unchanged = lookup_data(&f, &f.owner, &task.id).await?;
    ensure!(
        unchanged["state"] == "paused",
        "failed answer resumed: {unchanged}"
    );
    ensure!(
        unchanged["revision"] == answer["expectedRevision"],
        "failed answer revision: {unchanged}"
    );
    ensure!(
        unchanged["questions"][0]["answer"].is_null(),
        "failed answer stored: {unchanged}"
    );
    f.db().execute_batch("DROP TRIGGER fail_question_answer")?;
    let answered = f
        .answer(&f.owner, &task.id, &question, answer.clone())
        .await?
        .expect_ok()?;
    ensure!(
        answered.data()["state"] == "running",
        "answer: {}",
        answered.body
    );
    ensure!(
        f.answer(&f.owner, &task.id, &question, answer.clone())
            .await?
            .body
            == answered.body,
        "answer receipt"
    );
    let mut late = answer.clone();
    late["requestId"] = json!(new_id());
    late["expectedRevision"] = answered.receipt()["recordRevision"].clone();
    f.answer(&f.owner, &task.id, &question, late)
        .await?
        .expect_code("question_closed")?;
    for n in 1..8 {
        let asked = stage(
            &f,
            &mut task,
            &json!({"question": format!("Question {n}"), "choices": []}),
            "ask_user",
        )
        .await?
        .run(&f)
        .await?
        .expect_ok()?;
        let id = result_content(&asked)["id"]
            .as_str()
            .ok_or("question")?
            .to_owned();
        f.answer(&f.owner, &task.id, &id, json!({"requestId": new_id(), "expectedRevision": asked.receipt()["recordRevision"], "text": "Free text"}))
            .await?
            .expect_ok()?;
    }
    ensure!(
        status_of(
            &f,
            &mut task,
            json!({"question": "Ninth question", "choices": []}),
            "ask_user"
        )
        .await?
            == 409,
        "ninth question"
    );
    ensure!(
        lookup_data(&f, &f.owner, &task.id).await?["questions"]
            .as_array()
            .map(Vec::len)
            == Some(8),
        "question count"
    );
    let mut cancelled = start(&f, &f.owner, None).await?;
    let pending = stage(
        &f,
        &mut cancelled,
        &json!({"question": "Stop?", "choices": []}),
        "ask_user",
    )
    .await?;
    let pending_result = pending.run(&f).await?.expect_ok()?;
    let pending_id = result_content(&pending_result)["id"]
        .as_str()
        .ok_or("question")?
        .to_owned();
    let stopped = f
        .control(&f.owner, &cancelled.id, json!({"requestId": new_id(), "expectedRevision": pending_result.receipt()["recordRevision"], "operation": "cancel"}))
        .await?
        .expect_ok()?;
    ensure!(
        pending.run(&f).await?.body == pending_result.body,
        "question receipt after cancel"
    );
    f.answer(&f.owner, &cancelled.id, &pending_id, json!({"requestId": new_id(), "expectedRevision": stopped.receipt()["recordRevision"], "text": "Late"}))
        .await?
        .expect_code("question_closed")?;
    ensure!(
        lookup_data(&f, &f.owner, &cancelled.id).await?["state"] == "cancelled",
        "cancelled task resumed"
    );
    Ok(())
}

#[tokio::test]
async fn canonical_question_answers_enforce_private_human_conversation_project_and_current_collaborator_access(
) -> Result<()> {
    let f = TaskFixture::new(&["ask_user"], None).await?;
    f.db().execute(
        "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
        [&f.project, &f.member.account_id, &f.agent],
    )?;
    f.db().execute(
        "INSERT INTO response_policies VALUES (?,?,?,1,1)",
        [&f.project, &f.member.account_id, &f.agent],
    )?;
    let mut task = start(&f, &f.member, None).await?;
    let asked = stage(
        &f,
        &mut task,
        &json!({"question": "Member private?", "choices": ["Yes"]}),
        "ask_user",
    )
    .await?
    .run(&f)
    .await?
    .expect_ok()?;
    let question = result_content(&asked)["id"]
        .as_str()
        .ok_or("question")?
        .to_owned();
    let answer = json!({"requestId": new_id(), "expectedRevision": asked.receipt()["recordRevision"], "text": "Yes"});
    f.answer(&f.owner, &task.id, &question, answer.clone())
        .await?
        .expect_code("resource_not_found")?;
    f.answer(&f.foreign, &task.id, &question, answer.clone())
        .await?
        .expect_code("resource_not_found")?;
    f.answer(&f.member, &task.id, &new_id(), answer.clone())
        .await?
        .expect_code("resource_not_found")?;
    let other = start(&f, &f.member, None).await?;
    f.answer(&f.member, &other.id, &question, answer.clone())
        .await?
        .expect_code("resource_not_found")?;
    let answered = f
        .answer(&f.member, &task.id, &question, answer.clone())
        .await?
        .expect_ok()?;
    ensure!(
        answered.receipt()["actorId"] == f.member.account_id.as_str(),
        "answer actor: {}",
        answered.body
    );
    f.db().execute(
        "UPDATE collaborator_agents SET enabled=0 WHERE account=?",
        [&f.member.account_id],
    )?;
    f.answer(&f.member, &task.id, &question, answer.clone())
        .await?
        .expect_code("execution_denied")?;
    f.db().execute(
        "UPDATE collaborator_agents SET enabled=1 WHERE account=?",
        [&f.member.account_id],
    )?;
    let thread = insert_thread(&f, &f.member.account_id)?;
    let mut side = start(&f, &f.member, Some(side_payload(&thread, "Side question"))).await?;
    let side_result = stage(
        &f,
        &mut side,
        &json!({"question": "Side?", "choices": []}),
        "ask_user",
    )
    .await?
    .run(&f)
    .await?
    .expect_ok()?;
    let side_question = result_content(&side_result)["id"]
        .as_str()
        .ok_or("question")?
        .to_owned();
    f.db().execute(
        "UPDATE threads SET archived=1,revision=revision+1 WHERE id=?",
        [&thread],
    )?;
    f.answer(&f.member, &side.id, &side_question, json!({"requestId": new_id(), "expectedRevision": side_result.receipt()["recordRevision"], "text": "Late"}))
        .await?
        .expect_code("execution_denied")?;
    let channel = insert_channel(&f)?;
    let mut room = start(
        &f,
        &f.owner,
        Some(channel_payload(&channel, "Shared question")),
    )
    .await?;
    let room_result = stage(
        &f,
        &mut room,
        &json!({"question": "Room?", "choices": []}),
        "ask_user",
    )
    .await?
    .run(&f)
    .await?
    .expect_ok()?;
    let room_question = result_content(&room_result)["id"]
        .as_str()
        .ok_or("question")?
        .to_owned();
    f.answer(&f.member, &side.id, &room_question, json!({"requestId": new_id(), "expectedRevision": side_result.receipt()["recordRevision"], "text": "Wrong conversation"}))
        .await?
        .expect_code("resource_not_found")?;
    let shared = f
        .answer(&f.member, &room.id, &room_question, json!({"requestId": new_id(), "expectedRevision": room_result.receipt()["recordRevision"], "text": "Shared answer"}))
        .await?
        .expect_ok()?;
    ensure!(
        shared.data()["answer"] == "Shared answer",
        "shared answer: {}",
        shared.body
    );
    f.db().execute(
        "UPDATE project_members SET deleted=1 WHERE account=?",
        [&f.member.account_id],
    )?;
    f.answer(&f.member, &task.id, &question, answer)
        .await?
        .expect_code("resource_not_found")?;
    Ok(())
}
