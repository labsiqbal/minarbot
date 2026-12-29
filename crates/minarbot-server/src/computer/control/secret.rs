//! The owner's answer to a Computer's request for a private value.
use super::*;

pub(in crate::computer) async fn respond_secret(
    s: &AppState,
    peer: Option<&crate::computer::Forwarded>,
    body: &Value,
) -> Result<()> {
    let (agent, turn, call, value) = (
        text(body, "agent"),
        text(body, "turn"),
        text(body, "call"),
        text(body, "value"),
    );
    if !keys(body, &["agent", "turn", "call", "value"])
        || crate::web::id(agent).is_none()
        || crate::web::id(turn).is_none()
        || !(1..=200).contains(&call.len())
        || !vault::value(value)
    {
        return Err(error(400, "Enter a valid value."));
    }
    let _gate = s.computer.control_gate(agent)?.lock_owned().await;
    assert_enabled(s, agent)?;
    let key = vault::load_key_async(s, true).await?;
    let wait = db(s, |c| {
        crate::computer::require_owner_review(
            peer,
            c,
            s.config.now(),
            "Answer this request on the agent’s machine.",
        )?;
        let wait = one(
            c,
            "SELECT v.*,w.pause_revision FROM vault_requests v
            JOIN computer_waits w ON w.turn=v.turn AND w.call_id=v.call_id
            JOIN turns t ON t.id=w.turn
            WHERE w.turn=? AND w.agent=? AND w.call_id=? AND w.state='waiting'
            AND t.status='queued' AND t.paused=1 AND t.revision=w.pause_revision",
            [turn, agent, call],
        )?
        .ok_or_else(|| error(409, "This secure request is no longer active."))?;
        if control(c, agent, s.config.now())?["mode"] != "agent" {
            return Err(error(409, "Hand control back before filling this value."));
        }
        assert_recoverable(c, turn)?;
        crate::computer::transaction(c, |c| {
            vault::store_requested(
                c,
                &key,
                text(&wait, "entry"),
                agent,
                text(&wait, "origin"),
                value,
            )?;
            mark_uncertain(c, turn, call)?;
            c.execute(
                "UPDATE flow_tool_calls SET result=? WHERE turn=? AND call_id=?",
                params![
                    json!({"error":"Secure fill outcome is uncertain. Do not repeat this input."})
                        .to_string(),
                    turn,
                    call
                ],
            )?;
            Ok(())
        })?;
        Ok(wait)
    })?;
    let filled = s
        .computer
        .secure_fill(
            agent,
            text(&wait, "origin"),
            Some((text(&wait, "desktop"), text(&wait, "target"))),
            None,
            value.to_owned(),
        )
        .await;
    let uncertain = filled.is_err();
    tx(s, |c| {
        if let Ok(filled) = filled {
            complete_secret(
                c,
                turn,
                call,
                &secret_result(text(&wait, "entry"), "value", filled, true),
            )?;
        }
        c.execute("UPDATE computer_waits SET state='returned' WHERE turn=? AND call_id=? AND state='waiting'", [turn,call])?;
        if uncertain {
            c.execute("UPDATE turns SET status='interrupted',error='Value saved. Secure fill outcome is uncertain. Check Computer before starting a new task.',paused=0,revision=revision+1 WHERE id=? AND status='queued' AND paused=1 AND revision=?", params![turn,wait["pause_revision"].as_i64()])?;
        } else {
            c.execute("UPDATE turns SET paused=0,revision=revision+1,error=NULL WHERE id=? AND status='queued' AND paused=1 AND revision=?", params![turn,wait["pause_revision"].as_i64()])?;
        }
        Ok(())
    })?;
    if uncertain {
        return Err(error(
            503,
            "Value saved. Secure fill outcome is uncertain. Check Computer before trying again.",
        ));
    }
    Ok(())
}
