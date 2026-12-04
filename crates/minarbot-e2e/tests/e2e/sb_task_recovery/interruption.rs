//! Interrupting tasks across senders, humans and projects.

use super::support::{
    admit_for, agent_body, begin, children, lead_channel, lookup_data, new_project, offered_tools,
    result_content, run_tool, side_thread, status_of, task_state, with,
};
use crate::sb_task_support::{field, one, stage, task_revision, Task};
use minarbot_testkit::prelude::*;
use minarbot_testkit::protocol::canonical_json;
use minarbot_testkit::task_bridge::TaskFixture;

async fn send(
    f: &TaskFixture,
    task: &mut Task,
    recipients: &[&str],
    expects_reply: bool,
) -> Result<Vec<String>> {
    let sent = run_tool(
        f,
        task,
        "send_message",
        json!({"recipients": recipients, "text": "Explicit work", "expects_reply": expects_reply}),
    )
    .await?;
    children(f, &sent["request"])
}

#[tokio::test]
async fn canonical_interruption_isolates_sender_human_and_project_while_preserving_terminal_outcomes_and_atomic_notice_rollback(
) -> Result<()> {
    let f = TaskFixture::new(&["send_message", "interrupt_agent"], None).await?;
    let (beta, gamma, delta, epsilon) = (new_id(), new_id(), new_id(), new_id());
    for agent in [&beta, &gamma, &delta, &epsilon] {
        f.human(
            minarbot_testkit::http::Method::POST,
            "/api/agents",
            Some(with(
                agent_body(agent, agent, &f),
                json!({"instructions": "Teammate"}),
            )),
            &f.owner,
        )
        .await?
        .expect_ok()?;
    }
    for agent in [&f.agent, &beta, &gamma, &delta, &epsilon] {
        f.db().execute(
            "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
            [&f.project, &f.member.account_id, agent],
        )?;
    }
    let channel = lead_channel(&f, &[&f.agent, &beta])?;
    let other = new_project(&f, "Other").await?;
    f.db().execute(
        "INSERT INTO project_members VALUES (?,?,'member',1,0)",
        [&other, &f.member.account_id],
    )?;
    for agent in [&f.agent, &beta] {
        f.db().execute(
            "INSERT INTO agent_projects SELECT ?,agent,rules,capabilities_json,1,0 FROM agent_projects WHERE project=? AND agent=?",
            [&other, &f.project, agent],
        )?;
        f.db().execute(
            "INSERT INTO collaborator_agents VALUES (?,?,?,1,1)",
            [&other, &f.member.account_id, agent],
        )?;
    }
    let (owner, member, me) = (f.owner.clone(), f.member.clone(), f.agent.clone());
    let main_id = admit_for(&f, &me, &member, &f.project, "direct", "", "Task").await?;
    let mut main = begin(&f, &main_id, &member).await?;
    let own_id = send(&f, &mut main, &[&beta], true).await?[0].clone();
    let mut own = begin(&f, &own_id, &member).await?;
    ensure!(
        status_of(
            &f,
            &mut own,
            json!({"recipient": me, "reason": "Cannot interrupt requester"}),
            "interrupt_agent"
        )
        .await?
            == 409,
        "requester interrupted"
    );
    let nested = send(&f, &mut own, &[&gamma, &delta, &epsilon], false).await?;
    let mut by_agent = std::collections::HashMap::new();
    for turn in &nested {
        by_agent.insert(
            field(&f, "SELECT agent FROM tasks WHERE id=?", [turn], "agent")?
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            turn.clone(),
        );
    }
    let finished = by_agent.get(&gamma).ok_or("gamma child")?.clone();
    let failed = by_agent.get(&epsilon).ok_or("epsilon child")?.clone();
    let unfinished = by_agent.get(&delta).ok_or("delta child")?.clone();
    f.db()
        .execute("UPDATE tasks SET state='completed' WHERE id=?", [&finished])?;
    f.db().execute(
        "UPDATE turns SET status='done',reply='Preserved outcome' WHERE id=?",
        [&finished],
    )?;
    f.db()
        .execute("UPDATE tasks SET state='failed' WHERE id=?", [&failed])?;
    f.db().execute(
        "UPDATE turns SET status='failed',error='Preserved failure' WHERE id=?",
        [&failed],
    )?;
    let revision = lookup_data(&f, &member, &own_id).await?["revision"].clone();
    f.control(
        &member,
        &own_id,
        json!({"requestId": new_id(), "expectedRevision": revision, "operation": "pause"}),
    )
    .await?
    .expect_ok()?;
    let delta_task = admit_for(&f, &delta, &member, &f.project, "direct", "", "Task").await?;
    let sender_other = send(
        &f,
        &mut begin(&f, &delta_task, &member).await?,
        &[&beta],
        false,
    )
    .await?[0]
        .clone();
    let owner_task = admit_for(&f, &me, &owner, &f.project, "direct", "", "Task").await?;
    let human_other = send(
        &f,
        &mut begin(&f, &owner_task, &owner).await?,
        &[&beta],
        false,
    )
    .await?[0]
        .clone();
    let other_task = admit_for(&f, &me, &member, &other, "direct", "", "Task").await?;
    let project_other = send(
        &f,
        &mut begin(&f, &other_task, &member).await?,
        &[&beta],
        false,
    )
    .await?[0]
        .clone();
    let user_work = admit_for(&f, &beta, &member, &f.project, "direct", "", "Task").await?;
    let room_id = admit_for(&f, &me, &member, &f.project, "channel", &channel, "Task").await?;
    let channel_child =
        send(&f, &mut begin(&f, &room_id, &member).await?, &[&beta], true).await?[0].clone();
    let mut room_child = begin(&f, &channel_child, &member).await?;
    let child_tools = offered_tools(&f, &room_child).await?;
    ensure!(
        !child_tools.as_array().is_some_and(|tools| tools
            .iter()
            .any(|tool| tool["function"]["name"] == "interrupt_agent")),
        "channel child offered interrupt_agent"
    );
    stage(
        &f,
        &mut room_child,
        &json!({"recipient": gamma, "reason": "Private only"}),
        "interrupt_agent",
    )
    .await?
    .run(&f)
    .await?
    .expect_code("execution_denied")?;
    let caller_id = admit_for(&f, &me, &member, &f.project, "channel", &channel, "Task").await?;
    let mut room_caller = begin(&f, &caller_id, &member).await?;
    stage(
        &f,
        &mut room_caller,
        &json!({"recipient": beta, "reason": "Private only"}),
        "interrupt_agent",
    )
    .await?
    .run(&f)
    .await?
    .expect_code("execution_denied")?;
    let mut no_reply = begin(&f, &sender_other, &member).await?;
    stage(
        &f,
        &mut no_reply,
        &json!({"recipient": gamma, "reason": "No notification loops"}),
        "interrupt_agent",
    )
    .await?
    .run(&f)
    .await?
    .expect_code("execution_denied")?;
    let thread = side_thread(&f, &me, &member.account_id, &f.project)?;
    let stopper_id = admit_for(&f, &me, &member, &f.project, "side", &thread, "Task").await?;
    let mut stopper = begin(&f, &stopper_id, &member).await?;
    for args in [
        json!({"recipient": beta, "reason": ""}),
        json!({"recipient": beta, "reason": "x".repeat(2001)}),
        json!({"recipient": beta, "reason": "\u{0}"}),
        json!({"recipient": "bad", "reason": "Invalid ID"}),
        json!({"recipient": new_id(), "reason": "Unavailable"}),
        json!({"recipient": me, "reason": "Self"}),
    ] {
        ensure!(
            status_of(&f, &mut stopper, args.clone(), "interrupt_agent")
                .await?
                .is_number(),
            "no error status for {args}"
        );
    }
    let key = json!([own_id]).to_string();
    let scope = one(&f, "SELECT table_name,key_json,account,project,visibility,root_kind,root_id FROM record_scopes WHERE table_name='agent_deliveries' AND key_json=?", [&key])?;
    f.db().execute(
        "DELETE FROM record_scopes WHERE table_name='agent_deliveries' AND key_json=?",
        [&key],
    )?;
    ensure!(
        status_of(
            &f,
            &mut stopper,
            json!({"recipient": beta, "reason": "Scope required"}),
            "interrupt_agent"
        )
        .await?
            == 403,
        "unscoped delivery"
    );
    let values: Vec<String> = [
        "table_name",
        "key_json",
        "account",
        "project",
        "visibility",
        "root_kind",
        "root_id",
    ]
    .iter()
    .map(|column| scope[*column].as_str().unwrap_or_default().to_owned())
    .collect();
    let values: [String; 7] = values.try_into().map_err(|_| "scope row")?;
    f.db()
        .execute("INSERT INTO record_scopes VALUES (?,?,?,?,?,?,?)", values)?;
    let interrupt = stage(
        &f,
        &mut stopper,
        &json!({"recipient": beta.to_uppercase(), "reason": "Changed direction"}),
        "interrupt_agent",
    )
    .await?;
    let before = field(&f, "SELECT count(*) n FROM tasks", [], "n")?;
    f.db().execute_batch("CREATE TRIGGER fail_interrupt_notice BEFORE INSERT ON threads BEGIN SELECT RAISE(ABORT,'notice failed'); END")?;
    interrupt.run(&f).await?.expect_code("storage_failed")?;
    f.db().execute_batch("DROP TRIGGER fail_interrupt_notice")?;
    ensure!(
        task_state(&f, &member, &own_id).await? == "paused",
        "notice failure kept the cancellation"
    );
    ensure!(
        field(&f, "SELECT count(*) n FROM tasks", [], "n")? == before,
        "notice failure kept tasks"
    );
    f.db().execute_batch("CREATE TRIGGER fail_interrupt_result BEFORE INSERT ON task_results BEGIN SELECT RAISE(ABORT,'result journal failed'); END")?;
    interrupt.run(&f).await?.expect_code("storage_failed")?;
    f.db().execute_batch("DROP TRIGGER fail_interrupt_result")?;
    ensure!(
        field(&f, "SELECT count(*) n FROM tasks", [], "n")? == before,
        "result failure kept tasks"
    );
    ensure!(
        task_state(&f, &member, &own_id).await? == "paused",
        "result failure kept the cancellation"
    );
    ensure!(
        task_state(&f, &member, &unfinished).await? != "cancelled",
        "result failure cancelled the descendant"
    );
    let result = interrupt.run(&f).await?.expect_ok()?;
    let content = result_content(&result);
    ensure!(content["status"] == "interrupted", "status: {content}");
    ensure!(
        content["recipient"] == beta.as_str(),
        "recipient: {content}"
    );
    let mut cancelled = vec![own_id.clone(), unfinished.clone()];
    cancelled.sort();
    ensure!(
        content["cancelled"] == json!(cancelled),
        "cancelled: {content}"
    );
    ensure!(
        canonical_json(&interrupt.run(&f).await?.expect_ok()?.body) == canonical_json(&result.body),
        "replay changed"
    );
    for task in [&own_id, &unfinished] {
        ensure!(
            task_state(&f, &member, task).await? == "cancelled",
            "{task} not cancelled"
        );
    }
    for task in [
        &sender_other,
        &human_other,
        &project_other,
        &user_work,
        &channel_child,
    ] {
        ensure!(
            field(&f, "SELECT state FROM tasks WHERE id=?", [task], "state")? != "cancelled",
            "{task} cancelled"
        );
    }
    ensure!(
        task_state(&f, &member, &failed).await? == "failed",
        "failed outcome"
    );
    ensure!(
        field(&f, "SELECT error FROM turns WHERE id=?", [&failed], "error")? == "Preserved failure",
        "failure text"
    );
    ensure!(
        task_state(&f, &member, &finished).await? == "completed",
        "completed outcome"
    );
    ensure!(
        field(
            &f,
            "SELECT reply FROM turns WHERE id=?",
            [&finished],
            "reply"
        )? == "Preserved outcome",
        "reply text"
    );
    let notice = children(&f, &content["request"])?;
    ensure!(notice.len() == 1, "notice deliveries: {notice:?}");
    ensure!(
        field(
            &f,
            "SELECT expects_reply FROM agent_requests WHERE id=?",
            [content["request"].as_str().unwrap_or_default()],
            "expects_reply"
        )? == 0,
        "notice expects a reply"
    );
    ensure!(
        field(
            &f,
            "SELECT text FROM turns WHERE id=?",
            [&notice[0]],
            "text"
        )?
        .as_str()
        .is_some_and(|text| text.contains("Changed direction")),
        "notice text"
    );
    let revision = task_revision(&f, &main).await?;
    f.task_op("context", &main.id, json!({"requestId": new_id(), "ownership": main.ownership, "expectedTaskRevision": revision}), &main.token)
        .await?
        .expect_ok()?;
    Ok(())
}
