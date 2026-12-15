//! Private replies share the conversation's wait and expiry lifecycle. Only
//! the prompt and the outcome enter the journal. Submitted fields use a
//! separate endpoint and never pass through the form or approval serializers.
mod once;
pub(crate) use once::{is_reference, Inputs};

use super::*;
use crate::{data, files::components};

/// Only a directly authored turn can ask its owner for credentials.
pub(crate) fn available(db: &Connection, turn: &Value) -> Result<bool> {
    if ["channel", "parent", "origin", "workflow_run"]
        .iter()
        .any(|field| !turn[field].is_null())
        || turn["profile_setup"] == 1
    {
        return Ok(false);
    }
    let id = string(turn, "id");
    Ok(!exists(
        db,
        "SELECT 1 FROM goal_turns WHERE turn=?1
         UNION ALL SELECT 1 FROM routine_runs WHERE turn=?1
         UNION ALL SELECT 1 FROM workflow_steps WHERE turn=?1
         UNION ALL SELECT 1 FROM agent_deliveries WHERE turn=?1
         UNION ALL SELECT 1 FROM room_turns WHERE turn=?1
         UNION ALL SELECT 1 FROM mcp_server_messages WHERE turn=?1",
        [id],
    )? && !crate::swarm::is_worker_turn(db, id)?)
}

pub(crate) fn spec(shell: bool) -> Value {
    let mut properties = json!({
        "kind": {"type":"string","enum":["login","secret","code"]},
        "reason": {"type":"string","minLength":1,"maxLength":240,"description":"Tell the owner what needs access. Never include values."},
        "origin": {"type":"string","minLength":1,"maxLength":2000,"description":"Exact HTTPS site origin, without a path or query. Required for browser use and for Vault."},
        "entry": {"type":"string","pattern":"^[a-z0-9-]{1,64}$","description":"Optional default name for a new Vault entry, such as example-org. The owner can change it. Never include a username, password or token."},
        "suggestSave": {"type":"boolean","description":"Set only when the owner asks to reuse these details. Only the owner can choose to save."}
    });
    let mut description = "Ask the owner privately in this chat. Use login for username and password together, secret for one hidden value, code for a one-time code that cannot be saved. No Computer window or focused field is needed to ask. Wait for a decision. For browser sign-in, pass the returned secretRef as computer_fill_secret.entry on the requested origin, with one attempt per field during this task. A saved entry can be used later with its granted tools. Stop on decline or expiry.".to_owned();
    if shell {
        properties["command"] = json!({"type":"string","minLength":1,"maxLength":2000,
            "description":"Only for a specific offline workspace command. Use /tmp/private/username and /tmp/private/password, or /tmp/private/value. The owner sees the command. Never copy, echo or persist these files."});
        description.push_str(" For a workspace command, include command and then call run_shell with the exact command and secretRef from the workspace root. The files exist for that command only. Its output is hidden. No host credentials or network.");
    }
    let required = if shell {
        json!(["kind", "reason"])
    } else {
        json!(["kind", "reason", "origin"])
    };
    json!({"type":"function","function":{"name":"request_secret","description":description,
        "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}})
}

/// Chief of Staff `request_secret` schema: supports site secrets and one-time
/// sudo passwords bound to a fixed server-chosen host prerequisite repair command.
pub(crate) fn guide_spec() -> Value {
    let mut tool = spec(false);
    tool["function"]["parameters"]["properties"]["command"] = json!({
        "type": "string",
        "minLength": 1,
        "maxLength": 2000,
        "description": "Only for a fixed host-prerequisite install command returned by read_host_prerequisites when sudoNeedsPassword is true. Omit origin so the password is used once and never saved."
    });
    tool["function"]["parameters"]["required"] = json!(["kind", "reason"]);
    let desc = tool["function"]["description"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    tool["function"]["description"] = json!(format!(
        "{desc} For host prerequisite repair requiring sudo, call request_secret with kind \"secret\", omit origin, and pass the exact command from read_host_prerequisites, then pass the returned secretRef to repair_host_prerequisite."
    ));
    tool
}

/// Lowercase letters, digits and single hyphens, as Vault names require.
fn slug(raw: &str) -> String {
    let mut name = String::new();
    for c in raw.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    name.truncate(64);
    name.trim_end_matches('-').to_owned()
}

/// Each refusal names the field to change, so the model can retry the call.
fn public_prompt(args: &Value) -> Result<Value> {
    const FIELDS: [&str; 6] = [
        "kind",
        "reason",
        "origin",
        "entry",
        "suggestSave",
        "command",
    ];
    let refuse = |message: String| Err(error(400, message));
    let Some(object) = args.as_object() else {
        return refuse("Pass request_secret arguments as an object.".into());
    };
    let unknown = object
        .keys()
        .filter(|key| !FIELDS.contains(&key.as_str()))
        .map(String::as_str)
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        return refuse(format!(
            "Remove {}. request_secret accepts only {}.",
            unknown.join(", "),
            FIELDS.join(", ")
        ));
    }
    let kind = string(args, "kind");
    if !matches!(kind, "login" | "secret" | "code") {
        return refuse("Set kind to login, secret or code.".into());
    }
    let reason = data::field(args, "reason", 240)?;
    let public = |s: &str| {
        !s.chars().any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    };
    if !public(&reason) {
        return refuse("Write reason on one line without control characters.".into());
    }
    let site = match args.get("origin") {
        None => None,
        Some(Value::String(url)) => {
            let site = origin(url)?;
            let exact = url.trim_end_matches('/');
            if !exact.eq_ignore_ascii_case(&site) || url.len() > site.len() + 1 {
                return refuse(format!(
                    "Set origin to the exact site origin {site}, without a path, query or fragment."
                ));
            }
            Some(site)
        }
        _ => return refuse("Set origin to a site origin such as https://example.org.".into()),
    };
    let command = match args.get("command") {
        None => None,
        Some(Value::String(c))
            if !c.trim().is_empty() && public(c) && c.encode_utf16().count() <= 2000 =>
        {
            Some(c.clone())
        }
        _ => return refuse("Set command to one line of at most 2000 characters.".into()),
    };
    let save = match args.get("suggestSave") {
        None => false,
        Some(Value::Bool(save)) => *save,
        _ => return refuse("Set suggestSave to true or false.".into()),
    };
    if site.is_none() && command.is_none() {
        return refuse("Set origin to the HTTPS site that needs these details.".into());
    }
    if site.is_none() && save {
        return refuse("Vault needs a site. Set origin or leave out suggestSave.".into());
    }
    // One-time codes are never saved, so a suggested name has no use.
    let save = save && kind != "code";
    let entry = match args.get("entry") {
        None => String::new(),
        Some(Value::String(name)) => slug(name),
        _ => return refuse("Set entry to a short public name, or leave it out.".into()),
    };
    // The owner chooses the final name on the card; this is only its default.
    let entry = if entry.is_empty() || !valid_name(&entry) {
        site.as_deref()
            .and_then(|s| s.split_once("://"))
            .map_or_else(String::new, |(_, host)| slug(host))
    } else {
        entry
    };
    Ok(
        json!({"kind":kind,"reason":reason,"origin":site,"command":command,"entry":entry,"suggestSave":save}),
    )
}

pub(crate) async fn run(
    state: &AppState,
    turn: &Value,
    call: &Value,
    args: &Value,
) -> Result<Value> {
    if !crate::files::rich_html::available(state, turn) {
        return Err(error(
            403,
            "Private requests require a direct conversation.",
        ));
    }
    let mut prompt = public_prompt(args)?;
    let title = if prompt["kind"] == "login" {
        "Sign-in details"
    } else {
        "Private value"
    };
    components::deliver(state, turn, call, args, Some(("secret", title)), |db, _| {
        if !available(db, turn)? {
            return Err(error(
                403,
                "Private requests require a direct conversation.",
            ));
        }
        let agent = string(turn, "agent");
        if let Some(cmd) = prompt["command"].as_str() {
            if agent == crate::mcp::guide::ID {
                if prompt["kind"] != "secret" || !prompt["origin"].is_null() {
                    return Err(error(
                        400,
                        "Host repair sudo requests must use kind secret without a site origin.",
                    ));
                }
                if !crate::host_prerequisites::is_allowed_sudo_command(cmd) {
                    return Err(error(
                        403,
                        "This chat can only request a password for a server-chosen host repair command.",
                    ));
                }
            } else if !crate::platform::LINUX_SANDBOX
                || crate::turns::tools::workspace(state, db, turn)?.is_none()
            {
                return Err(error(403, "This chat does not have a workspace shell."));
            }
        }
        prompt["agentName"] = db
            .query_row("SELECT name FROM agents WHERE id=?", [agent], |r| {
                r.get::<_, String>(0)
            })?
            .into();
        Ok(prompt)
    })
    .await
}

fn fields(body: &Value, kind: &str) -> Result<once::Fields> {
    let read = |field: &str| {
        body[field]
            .as_str()
            .filter(|s| value(s))
            .map(str::to_owned)
            .ok_or_else(|| error(400, "Enter the requested details without line breaks."))
    };
    match kind {
        "login" if body.get("value").is_none() => {
            Ok(once::Fields::login(read("username")?, read("password")?))
        }
        "secret" | "code" if body.get("username").is_none() && body.get("password").is_none() => {
            Ok(once::Fields::single(read("value")?))
        }
        _ => Err(error(400, "The details don’t match this request.")),
    }
}

pub(super) async fn respond(
    state: &AppState,
    peer: Option<&crate::computer::Forwarded>,
    body: &Value,
) -> Result<Value> {
    let decision = string(body, "decision");
    if !closed(
        body,
        &[
            "id", "turn", "approval", "revision", "decision", "entry", "username", "password",
            "value",
        ],
    ) || !["id", "turn", "approval"]
        .iter()
        .all(|k| data::uuid(string(body, k)))
        || !matches!(decision, "once" | "save" | "deny")
        || (decision == "deny"
            && !closed(body, &["id", "turn", "approval", "revision", "decision"]))
        || (decision == "save" && !valid_name(string(body, "entry")))
        || (decision != "save" && body.get("entry").is_some())
    {
        return Err(error(400, "Invalid private reply."));
    }
    if let Some(reply) = attempt(state, peer, body, None)? {
        return Ok(reply);
    }
    // Do not unlock or create a key for stale cards, retries or one-time codes.
    let key = load_key_async(state, true).await?;
    attempt(state, peer, body, Some(&key))?.ok_or_else(Failure::storage)
}

fn attempt(
    state: &AppState,
    peer: Option<&crate::computer::Forwarded>,
    body: &Value,
    key: Option<&LessSafeKey>,
) -> Result<Option<Value>> {
    let decision = string(body, "decision");
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let turn_id = string(body, "turn");
    let approval_id = string(body, "approval");
    let mut pending = None;
    let result = data::transaction(db, || {
        if let Some(peer) = peer {
            if !peer.owner_active(db, state.config.now())? {
                return Err(error(403, "Answer this request on the agent’s machine."));
            }
        }
        let missing = || error(404, "Private request not found.");
        let turn = one(db, "SELECT * FROM turns WHERE id=?", [turn_id])?.ok_or_else(missing)?;
        let agent = string(&turn, "agent");
        let approval = one(
            db,
            "SELECT * FROM harness_approvals WHERE id=? AND turn=? AND agent=? AND kind='secret'",
            [approval_id, turn_id, agent],
        )?
        .ok_or_else(missing)?;
        if !available(db, &turn)? {
            return Err(missing());
        }
        // Keep even a digest of a low-entropy code out of the receipt.
        let public = json!({"id":body["id"],"revision":body["revision"],"decision":decision,"entry":body["entry"]});
        components::try_settle(db, &turn, &approval, &public, "request_secret", |prompt| {
            if decision == "deny" {
                return Ok(Some(json!({"status":"declined"})));
            }
            let kind = string(prompt, "kind");
            let fields = fields(body, kind)?;
            let site = string(prompt, "origin");
            let command = prompt["command"].as_str();
            let mut output = json!({"status":"provided","kind":kind});
            if decision == "save" {
                let name = string(body, "entry");
                if kind == "code" {
                    return Err(error(400, "One-time codes can’t be saved."));
                }
                if fields.iter().any(|(_, value)| value == name) {
                    return Err(error(
                        400,
                        "Choose a public Vault name that does not contain the private details.",
                    ));
                }
                if site.is_empty() {
                    return Err(error(400, "Vault needs a site to save these details."));
                }
                if exists(db, "SELECT 1 FROM vault_entries WHERE name=?", [name])? {
                    return Err(error(
                        409,
                        "That name is already in Vault. Choose another name.",
                    ));
                }
                let Some(key) = key else {
                    return Ok(None);
                };
                let mut entry =
                    json!({"name":name,"revision":0,"url":site,"agents":[agent],"kind":kind});
                for (label, value) in fields.iter() {
                    entry[label] = json!(value);
                }
                save(db, key, &entry)?;
                output["status"] = json!("saved");
                output["entry"] = json!(name);
            }
            if decision == "once" || command.is_some() {
                let inputs = state.turns.private_inputs(turn_id)?;
                let reference = format!("once:{}", uuid::Uuid::new_v4());
                output["secretRef"] = json!(reference);
                pending = Some((
                    inputs,
                    reference,
                    once::Item::new(agent, site, command, fields),
                ));
            } else {
                output["secretRef"] = body["entry"].clone();
            }
            Ok(Some(output))
        })
    })?;
    // Commit and install before releasing the DB lock to the waiting tool.
    if let Some((inputs, reference, item)) = pending {
        inputs.install(reference, item);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_pin_the_site_and_reject_ambiguous_destinations() -> Result<()> {
        let mut args = json!({"kind":"login","reason":"Sign in.","origin":"https://example.org/","suggestSave":true});
        let prompt = public_prompt(&args)?;
        assert_eq!(prompt["origin"], "https://example.org");
        assert_eq!(prompt["entry"], "example-org");
        for url in [
            "http://example.org",
            "https://example.org/sites",
            "https://example.org?site=other",
            "https://example.org#details",
            "https://name@example.org",
            "https://example.org\\other",
        ] {
            args["origin"] = json!(url);
            assert!(public_prompt(&args).is_err());
        }
        for bad in [
            json!({"kind":"login","reason":"Sign in."}),
            json!({"kind":"secret","reason":"Check.","command":"read\nmore"}),
            json!({"kind":"secret","reason":"Check.","command":"cat\u{202e}test"}),
            json!({"kind":"secret","reason":"Check.","command":"verify","suggestSave":true}),
            json!({"kind":"login","reason":"Sign in.","origin":"https://example.org","password":"no"}),
            json!({"kind":"login","reason":"Sign in.","origin":"https://example.org","entry":7}),
        ] {
            assert!(public_prompt(&bad).is_err());
        }
        Ok(())
    }

    #[test]
    fn loose_names_become_vault_names_and_refusals_name_the_field() -> Result<()> {
        let login = |entry: &str| json!({"kind":"login","reason":"Sign in.","origin":"https://Example.org/","suggestSave":true,"entry":entry});
        for (entry, expected) in [
            ("Login example.org", "login-example-org"),
            ("example.org", "example-org"),
            ("  --  ", "example-org"),
            ("bookings", "bookings"),
        ] {
            assert_eq!(public_prompt(&login(entry))?["entry"], expected);
        }
        let code = json!({"kind":"code","reason":"Verify.","origin":"https://example.org","suggestSave":true,"entry":"otp"});
        assert_eq!(public_prompt(&code)?["suggestSave"], false);
        let refusal = |args: Value| {
            public_prompt(&args)
                .err()
                .map(|failure| failure.message)
                .unwrap_or_default()
        };
        assert!(refusal(json!({"kind":"login","reason":"Sign in.","origin":"https://example.org","username":"x"}))
            .starts_with("Remove username."));
        assert!(refusal(
            json!({"kind":"login","reason":"Sign in.","origin":"https://example.org/login"})
        )
        .contains("https://example.org, without a path"));
        assert!(refusal(json!({"kind":"login","reason":"Sign in."})).contains("origin"));
        assert!(refusal(
            json!({"kind":"password","reason":"Sign in.","origin":"https://example.org"})
        )
        .contains("kind"));
        Ok(())
    }

    #[test]
    fn private_fields_accept_only_the_requested_shape() -> Result<()> {
        let login = json!({"username":"test","password":"sample"});
        let single = json!({"value":"sample"});
        assert!(fields(&login, "secret").is_err());
        assert!(fields(&single, "login").is_err());
        assert!(fields(
            &json!({"username":"test","password":"sample","value":"extra"}),
            "login"
        )
        .is_err());
        assert!(fields(&json!({"value":"a\nb"}), "code").is_err());
        assert!(fields(&json!({"value":""}), "secret").is_err());
        assert_eq!(fields(&login, "login")?.iter().count(), 2);
        assert_eq!(
            fields(&single, "code")?.iter().next(),
            Some(("value", "sample"))
        );
        Ok(())
    }
}
