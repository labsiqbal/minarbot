//! Which browser an agent's `browser_*` tools drive. An agent with Web access
//! browses in the Browser panel; an agent with Computer also has Chrome there,
//! for pages that need a sign-in, the Vault or private details.

use super::super::{
    actions, browser_actions::Action, browser_actions::Request, browser_preview::find_browser,
    control, desktop_supervisor::cdp::Error, dev, error, vault, Result,
};
use crate::{data::exists, files::text as string, web::Failure, AppState};
use base64::Engine as _;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{sync::atomic::Ordering, time::Duration};

/// An agent action gets this long before its outcome counts as uncertain.
const ACTION_TIMEOUT: Duration = Duration::from_secs(10);

const WHERE: &str = "browser";

fn computer(state: &AppState, db: &Connection, agent: &str) -> Result<bool> {
    Ok(state.computer.enabled()
        && exists(
            db,
            "SELECT 1 FROM agent_computers WHERE agent=? AND enabled=1",
            [agent],
        )?)
}

/// The agent may browse in the Browser panel: it has Web access, this host
/// has Chrome, and the owner runs Minarbot themselves.
fn panel(state: &AppState, db: &Connection, agent: &str) -> Result<bool> {
    Ok(state.auth.is_none()
        && crate::turns::web::access(db, agent)?.offered("web_fetch")
        && find_browser().is_some())
}

/// When a local agent has Web access (and not Computer) but this host lacks a
/// supported browser, returns the explanation and install hint so the agent
/// knows browser checks are unavailable rather than silently missing tools.
pub(crate) fn unavailable_reason(
    state: &AppState,
    db: &Connection,
    agent: &str,
) -> Result<Option<String>> {
    if state.auth.is_some()
        || computer(state, db, agent)?
        || !crate::turns::web::access(db, agent)?.offered("web_fetch")
        || find_browser().is_some()
    {
        return Ok(None);
    }
    Ok(crate::host_prerequisites::check_cached().browser_unavailable_note())
}

/// Adds the Computer and browser tools this turn's agent can use. With both
/// Computer and the Browser panel, each browser tool takes `browser`.
pub(crate) fn extend_specs(
    state: &AppState,
    db: &Connection,
    turn: &Value,
    specs: &mut Vec<Value>,
) -> Result<()> {
    let agent = string(turn, "agent");
    let computer = computer(state, db, agent)?;
    let panel = panel(state, db, agent)?;
    let mut offered = if computer {
        actions::tools(state.computer.width, state.computer.height)
            .as_array()
            .cloned()
            .ok_or_else(Failure::storage)?
    } else if panel {
        super::super::browser_actions::tools()
    } else {
        Vec::new()
    };
    if computer && dev::enabled(db, agent)? {
        offered.retain(|spec| !dev::withheld(string(&spec["function"], "name")));
        offered.extend(dev::shell::tools());
    }
    if computer && panel {
        for spec in offered
            .iter_mut()
            .filter(|spec| string(&spec["function"], "name").starts_with("browser_"))
        {
            spec["function"]["parameters"]["properties"][WHERE] = json!({
                "type": "string",
                "enum": ["panel", "computer"],
                "description": "panel (default): the Browser panel, a fresh profile without sign-ins that the owner watches. computer: Chrome on your Computer, for pages that need a sign-in, the Vault or private details. Tabs and refs belong to one browser."
            });
        }
    }
    specs.extend(offered);
    Ok(())
}

/// Removes the Computer and browser tools the agent cannot use from `specs`.
pub(crate) fn strip_unavailable(
    state: &AppState,
    db: &Connection,
    agent: &str,
    specs: &mut Vec<Value>,
) -> Result<()> {
    if computer(state, db, agent)? {
        return Ok(());
    }
    let panel = panel(state, db, agent)?;
    specs.retain(|spec| {
        let name = string(&spec["function"], "name");
        !name.starts_with("computer_") && (panel || !name.starts_with("browser_"))
    });
    Ok(())
}

/// Runs a `computer_*` or `browser_*` call in Computer or the Browser panel.
pub(crate) async fn run(
    state: &AppState,
    turn: &Value,
    call: &Value,
    mut args: Value,
) -> Result<Value> {
    let agent = string(turn, "agent");
    let id = string(turn, "id");
    let name = string(&call["function"], "name");
    let requested = args
        .as_object_mut()
        .and_then(|args| args.remove(WHERE))
        .map(|value| value.as_str().map(str::to_owned).ok_or_else(invalid))
        .transpose()?;
    let (computer, panel, outputs, actions) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let count = |table: &str| {
            db.query_row(
                &format!("SELECT count(*) FROM {table} WHERE turn=?"),
                [id],
                |r| r.get::<_, i64>(0),
            )
        };
        (
            computer(state, db, agent)?,
            panel(state, db, agent)?,
            count("generated_files")?,
            count("coordination")?,
        )
    };
    if dev::shell::is_tool(name) {
        if !computer {
            return Err(error(403, "Computer tools are disabled for this agent."));
        }
        return dev::shell::run(state, turn, call, &args).await;
    }
    let in_panel = name.starts_with("browser_")
        && match requested.as_deref() {
            None => panel || !computer,
            Some("panel") => true,
            Some("computer") => false,
            Some(_) => return Err(invalid()),
        };
    if !in_panel {
        if !computer && requested.is_some() {
            return Err(error(
                409,
                "Computer is off for this agent. Use the Browser panel.",
            ));
        }
        return control::action(state, agent, id, call, &args, outputs, actions).await;
    }
    if !panel {
        let message = crate::host_prerequisites::check_cached()
            .browser_unavailable_note()
            .unwrap_or_else(|| {
                "The Browser panel needs Web access for this agent and Chrome on this host.".into()
            });
        return Err(error(409, message));
    }
    let action = Action::parse(name, &args)?;
    panel_action(state, agent, id, call, action, (outputs, actions)).await
}

fn invalid() -> Failure {
    error(400, "Invalid browser arguments. Check the tool parameters.")
}

async fn panel_action(
    state: &AppState,
    agent: &str,
    turn: &str,
    call: &Value,
    action: Action,
    (after_output, after_action): (i64, i64),
) -> Result<Value> {
    {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        control::assert_recoverable(&guard.connection, turn)?;
    }
    let browser = state.turns.panel_browsers.open(state, agent).await?;
    let call_id = string(call, "id");
    let read_only = action.read_only();
    let uncertain =
        json!({"error":"Browser action outcome is uncertain. Do not repeat this input."});
    write(state, |c| {
        c.execute(
            "INSERT INTO computer_actions VALUES(?,?,'uncertain',NULL)",
            params![turn, call_id],
        )?;
        c.execute("INSERT INTO flow_tool_calls(turn,call_id,call,result,after_output,after_action) VALUES(?,?,?,?,?,?)",params![turn,call_id,call.to_string(),uncertain.to_string(),after_output,after_action])?;
        Ok(())
    })?;
    let outcome = {
        let mut engine = browser.engine.lock().await;
        let outcome =
            tokio::time::timeout(ACTION_TIMEOUT, engine.run(Request { action, epoch: 0 }))
                .await
                .unwrap_or(Err(Error::Transport));
        browser.refresh_page(&mut engine).await;
        outcome
    };
    browser.used.store(crate::config::now(), Ordering::SeqCst);
    browser.changed.send_modify(|n| *n = n.wrapping_add(1));
    let (image, mut result) = match outcome {
        Ok(reply) => (
            reply
                .image
                .map(|image| base64::engine::general_purpose::STANDARD.decode(image))
                .transpose()
                .map_err(|_| Failure::storage())?,
            reply.result,
        ),
        Err(Error::Rejected(message)) => (
            None,
            json!({"status":"error","error":panel_message(message)}),
        ),
        Err(_) if read_only => (
            None,
            json!({"status":"error","error":"Chrome could not finish the read. Try a fresh snapshot."}),
        ),
        Err(_) => {
            return Err(error(
                502,
                "Browser action outcome is uncertain. Do not repeat this input.",
            ))
        }
    };
    write(state, |c| {
        crate::mcp::secrets::redact_content(&mut result, &vault::redactions(state, c)?);
        c.execute(
            "UPDATE computer_actions SET state='done',image=? WHERE turn=? AND call_id=?",
            params![image, turn, call_id],
        )?;
        c.execute(
            "UPDATE flow_tool_calls SET result=? WHERE turn=? AND call_id=?",
            params![result.to_string(), turn, call_id],
        )?;
        Ok(())
    })?;
    Ok(result)
}

/// Computer's browser engine words its refusals for Computer; in the Browser
/// panel, the way out of a page it cannot drive is Computer itself.
fn panel_message(message: &str) -> String {
    message
        .replace("requires Computer pixel tools", "needs Computer")
        .replace(" or use Computer pixels", "")
        .replace("Close tabs in Computer.", "Close some tabs.")
}

fn write<T>(state: &AppState, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    super::super::transaction(&guard.connection, work)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_point_to_computer_instead_of_its_pixel_tools() {
        assert_eq!(
            panel_message("This Chrome page requires Computer pixel tools."),
            "This Chrome page needs Computer."
        );
        assert_eq!(
            panel_message(
                "Browser element is unavailable. Refresh the snapshot or use Computer pixels."
            ),
            "Browser element is unavailable. Refresh the snapshot."
        );
        assert_eq!(
            panel_message("Too many Chrome tabs. Close tabs in Computer."),
            "Too many Chrome tabs. Close some tabs."
        );
    }
}
