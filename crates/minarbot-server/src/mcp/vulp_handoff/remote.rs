use super::{guide, save_in_db, strip_swarm_prefix, summarize, wants_swarm, HandoffRecord, Result};
use crate::{
    computer::{machines, remote},
    data::{self, error, one, string, transaction},
    web::Failure,
    AppState,
};
use rusqlite::params;
use serde_json::{json, Value};

pub(super) async fn dispatch(
    state: &AppState,
    turn_id: &str,
    request: &str,
    args: &Value,
    machine_arg: Option<&str>,
) -> Result<Value> {
    let agent_arg = string(args, "agent").trim();
    let task = string(args, "task").trim();
    let swarm = wants_swarm(args, task);
    let clean_task = strip_swarm_prefix(task);
    let wake_on_complete = args["wakeOnComplete"] == true;
    let now = state.config.now();

    let (
        machine_id,
        machine_name,
        remote_agent_id,
        display_agent_name,
        has_agent_access,
        chief_name,
        local_machine_name,
    ) = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let resolved = remote::resolve_flexible(db, agent_arg, machine_arg)?;
        let Some(resolved) = resolved else {
            if machine_arg.is_none() && remote::has_ambiguous_online_name(db, agent_arg)? {
                return Err(error(
                    409,
                    format!(
                        "Multiple paired machines have an agent named '{agent_arg}'. Specify 'machine' or '<agent>@<machine>'."
                    ),
                ));
            }
            if agent_arg == guide::ID
                || agent_arg
                    .split('@')
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case(guide::NAME))
            {
                return Err(error(
                    400,
                    "Choose a specialist agent on the paired machine, not its Chief of Staff.",
                ));
            }
            return Err(error(
                404,
                "Target specialist agent was not found on this machine or any online paired machine.",
            ));
        };
        let machine_id = string(&resolved, "machine").to_owned();
        let remote_agent_id = string(&resolved, "agent").to_owned();
        let machine = one(
            db,
            "SELECT name,status,agents,local_token_id FROM paired_machines WHERE environment_id=? AND state='paired'",
            [&machine_id],
        )?
        .ok_or_else(|| error(404, "Paired machine not found."))?;
        let machine_name = string(&machine, "name").to_owned();
        let status = string(&machine, "status");
        if status != "online" {
            return Err(error(
                409,
                format!("Paired machine {machine_name} is {status}. Bring it online before handing off work."),
            ));
        }
        let token_id = string(&machine, "local_token_id");
        if data::table(db, "computer_peer_messaging")?
            && one(
                db,
                "SELECT allowed FROM computer_peer_messaging WHERE token_id=?",
                [token_id],
            )?
            .is_some_and(|row| row["allowed"] == 0)
        {
            return Err(error(
                409,
                format!(
                    "Incoming agent messages are disabled on {machine_name}. Enable Incoming messages in Settings > Machines on {machine_name} first."
                ),
            ));
        }
        if let Some(reason) = machines::agent_provider_block(db, &machine_id, &remote_agent_id)? {
            return Err(error(409, reason));
        }
        if data::table(db, "remote_agent_calls")? {
            let open: i64 = db.query_row(
                "SELECT count(*) FROM remote_agent_calls WHERE machine=? AND state IN('intent','sending','sent')",
                [&machine_id],
                |r| r.get(0),
            )?;
            if open >= 100 {
                return Err(error(
                    429,
                    "Remote message queue is full. Wait for current work.",
                ));
            }
        }
        let has_agent_access = data::table(db, "computer_peer_access")?
            && one(
                db,
                "SELECT allowed FROM computer_peer_access WHERE token_id=?",
                [token_id],
            )?
            .is_some_and(|row| row["allowed"] == 1);
        let agents: Vec<Value> =
            serde_json::from_str(string(&machine, "agents")).map_err(|_| Failure::storage())?;
        let remote_agent_name = agents
            .iter()
            .find(|item| item["id"] == remote_agent_id)
            .map(|item| string(item, "name").to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| remote_agent_id.clone());
        let display_agent_name = format!("{remote_agent_name} on {machine_name}");
        let local_machine_name = one(
            db,
            "SELECT name FROM environment_identity WHERE singleton=1",
            [],
        )?
        .map(|row| string(&row, "name").to_owned())
        .unwrap_or_default();
        (
            machine_id,
            machine_name,
            remote_agent_id,
            display_agent_name,
            has_agent_access,
            guide::display_name(db),
            local_machine_name,
        )
    };

    let prefix = if swarm { "/swarm " } else { "" };
    let outbound_text = if local_machine_name.is_empty() {
        format!("{prefix}[Handoff from {chief_name}]\n{clean_task}")
    } else {
        format!("{prefix}[Handoff from {chief_name} on {local_machine_name}]\n{clean_task}")
    };
    let call_id = ::uuid::Uuid::new_v4().to_string();
    let sent = machines::call_tool(
        state,
        &machine_id,
        "send_message",
        &json!({
            "requestId": call_id,
            "recipient": remote_agent_id,
            "text": outbound_text,
            "metadata": {"depth": 1},
        }),
    )
    .await?;
    if sent["requestId"] != call_id || !sent["turn"].is_string() {
        return Err(error(502, "Invalid remote handoff receipt."));
    }
    let remote_turn = string(&sent, "turn").to_owned();
    let remote_thread = string(&sent, "thread").to_owned();
    let url = if has_agent_access && !remote_thread.is_empty() {
        format!("/machines/{machine_id}/agents/{remote_agent_id}/conversations/{remote_thread}")
    } else {
        format!("/machines/{machine_id}/agents/{remote_agent_id}")
    };

    let tracking_thread_id = ::uuid::Uuid::new_v4().to_string();
    let local_tracking_turn = ::uuid::Uuid::new_v4().to_string();
    let agent_key = format!("{remote_agent_id}@{machine_id}");
    let summary = summarize(clean_task);

    let saved = {
        let lock = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        let created_iso = data::iso(db, now)?;
        let sender_name = display_agent_name
            .strip_suffix(&format!(" on {machine_name}"))
            .unwrap_or(&display_agent_name);
        transaction(db, || {
            db.execute(
                "INSERT INTO threads(id,agent,name,archived,deleted) VALUES(?,?,?,1,1)",
                params![tracking_thread_id, guide::ID, display_agent_name],
            )?;
            db.execute(
                "INSERT INTO delivery_conversations(thread,sender,machine,activity,settled_at) VALUES(?,?,?,?,NULL)",
                params![tracking_thread_id, sender_name, machine_name, now],
            )?;
            db.execute(
                "INSERT INTO turns(id,agent,thread,parent,text,status,created,message_depth,paused) VALUES(?,?,?,?,?,'queued',?,1,1)",
                params![
                    local_tracking_turn,
                    guide::ID,
                    tracking_thread_id,
                    turn_id,
                    clean_task,
                    created_iso,
                ],
            )?;
            db.execute(
                "INSERT INTO remote_agent_calls(id,machine,agent,name,text,depth,delivery,state,remote_turn,next_poll,attempts,created,status) VALUES(?,?,?,?,?,?,?,'sent',?,?,0,?,'queued')",
                params![
                    call_id,
                    machine_id,
                    remote_agent_id,
                    display_agent_name,
                    outbound_text,
                    1_i64,
                    local_tracking_turn,
                    remote_turn,
                    now,
                    now,
                ],
            )?;
            save_in_db(
                db,
                now,
                HandoffRecord {
                    turn_id,
                    request,
                    kind: "agent_thread",
                    project: None,
                    project_name: "",
                    section: None,
                    section_name: "",
                    thread: (!remote_thread.is_empty()).then_some(remote_thread.as_str()),
                    agent: &agent_key,
                    agent_name: &display_agent_name,
                    target_turn: &local_tracking_turn,
                    summary: &summary,
                    url: &url,
                    wake_on_complete,
                },
            )
        })?
    };
    state.events.publish("database".to_owned());
    Ok(saved)
}
