//! An optional decision model (Jev) that answers small yes/no and pick-one
//! questions in place of a full model call. It is reached through TypeSafe or
//! OpenRouter, whichever key the owner saved, and every caller keeps its usual
//! path when the decision model is off, unreachable or unsure.

use super::*;
use std::time::Duration;

mod settings;
#[cfg(test)]
mod tests;
mod vulp;

pub(crate) use settings::route;
pub(crate) use vulp::{route_vulp, vulp_route_for_turn, vulp_route_hint};

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("schema.sql"))?;
    // Tables created before the reply format switch lack its column.
    if !exists(
        db,
        "SELECT 1 FROM pragma_table_info('decision_settings') WHERE name='ui'",
        [],
    )? {
        db.execute_batch(
            "ALTER TABLE decision_settings ADD COLUMN ui INTEGER NOT NULL DEFAULT 1 CHECK(ui IN(0,1))",
        )?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    TypeSafe,
    OpenRouter,
}

impl Provider {
    /// In the order an unset preference picks them.
    const ALL: [Provider; 2] = [Provider::TypeSafe, Provider::OpenRouter];

    fn id(self) -> &'static str {
        match self {
            Provider::TypeSafe => "typesafe",
            Provider::OpenRouter => "openrouter",
        }
    }

    /// The private Vault secret holding the provider's API key.
    fn vault_name(self) -> &'static str {
        match self {
            Provider::TypeSafe => "typesafe-api-key",
            Provider::OpenRouter => "openrouter-api-key",
        }
    }

    fn site(self) -> &'static str {
        match self {
            Provider::TypeSafe => "https://api.typesafe.ai",
            Provider::OpenRouter => "https://openrouter.ai",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Provider::TypeSafe => "/v1/systemone",
            Provider::OpenRouter => "/api/alpha/decisions",
        }
    }

    fn default_model(self) -> &'static str {
        match self {
            Provider::TypeSafe => "jev-latest",
            Provider::OpenRouter => "~typesafe/jev-latest",
        }
    }
}

/// What a decision is for; the owner switches each on or off.
#[derive(Clone, Copy)]
pub(crate) enum Use {
    Memory,
    Routing,
    Ui,
}

pub(crate) struct Decider {
    provider: Provider,
    key: String,
    model: String,
    origin: String,
}

/// The provider call a decision is recorded under.
pub(crate) struct Call<'a> {
    pub(crate) turn: &'a str,
    pub(crate) agent: &'a str,
    pub(crate) phase: &'a str,
    pub(crate) purpose: &'a str,
}

struct Reply {
    answers: Value,
    usage: [Option<i64>; 2],
}

const TIMEOUT: Duration = Duration::from_secs(8);

/// The decider for `purpose`, when the owner turned it on and saved a key.
pub(crate) fn decider(state: &AppState, db: &Connection, purpose: Use) -> Result<Option<Decider>> {
    let Some(row) = one(
        db,
        "SELECT * FROM decision_settings WHERE id=1 AND enabled=1",
        [],
    )?
    else {
        return Ok(None);
    };
    let column = match purpose {
        Use::Memory => "memory",
        Use::Routing => "routing",
        Use::Ui => "ui",
    };
    if row[column] != 1 {
        return Ok(None);
    }
    Ok(settings::key(state, db, string(&row, "provider"))?
        .map(|(provider, key)| Decider::new(state, provider, key, string(&row, "model"))))
}

impl Decider {
    fn new(state: &AppState, provider: Provider, key: String, model: &str) -> Self {
        let model = if model.is_empty() {
            provider.default_model()
        } else {
            model
        };
        let origin = state
            .config
            .turns
            .decision_origin
            .as_deref()
            .unwrap_or(provider.site());
        Decider {
            provider,
            key,
            model: model.to_owned(),
            origin: origin.trim_end_matches('/').to_owned(),
        }
    }

    async fn request(
        &self,
        situation: &Value,
        questions: &Value,
    ) -> std::result::Result<Reply, String> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .map_err(|_| "client unavailable".to_owned())?;
        let response = client
            .post(format!("{}{}", self.origin, self.provider.path()))
            .bearer_auth(&self.key)
            .json(&json!({"model": self.model, "state": situation, "questions": questions}))
            .send()
            .await
            .map_err(|_| "unreachable".to_owned())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|_| "invalid JSON".to_owned())?;
        if !body["answers"].is_object() {
            return Err("no answers".to_owned());
        }
        let usage = ["input_tokens", "output_tokens"].map(|key| body["usage"][key].as_i64());
        Ok(Reply {
            answers: body["answers"].clone(),
            usage,
        })
    }

    /// Asks `questions` about `situation` and records the call in usage.
    /// Returns the answers, or none when the call failed.
    pub(crate) async fn decide(
        &self,
        state: &AppState,
        call: Call<'_>,
        situation: &Value,
        questions: &Value,
    ) -> Option<Value> {
        let created = state.config.now();
        let result = self.request(situation, questions).await;
        let _ = self.record(state, &call, created, &result);
        result.ok().map(|reply| reply.answers)
    }

    fn record(
        &self,
        state: &AppState,
        call: &Call<'_>,
        created: i64,
        result: &std::result::Result<Reply, String>,
    ) -> Result<()> {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let usage = result.as_ref().map_or([None, None], |reply| reply.usage);
        db.execute(
            "INSERT INTO provider_calls(turn,agent,model,origin,purpose,phase,family,account,status,created,finished,input_tokens,output_tokens,total_tokens)
             VALUES(?,?,?,?,?,?,?,'',?,?,?,?,?,?)",
            params![
                call.turn,
                call.agent,
                self.model,
                self.provider.site(),
                call.purpose,
                call.phase,
                self.provider.id(),
                if result.is_ok() { "received" } else { "failed" },
                iso(db, created)?,
                iso(db, state.config.now())?,
                usage[0],
                usage[1],
                usage[0].zip(usage[1]).map(|(a, b)| a + b),
            ],
        )?;
        Ok(())
    }
}

/// P(yes) of a yes/no answer.
pub(crate) fn yes(answer: &Value) -> Option<f64> {
    (answer["type"] == "noul")
        .then(|| answer["noul"].as_f64())
        .flatten()
}

/// The chosen option of a pick-one answer and its probability.
pub(crate) fn chosen(answer: &Value) -> Option<(&str, f64)> {
    if answer["type"] != "choice" {
        return None;
    }
    let choice = answer["choice"].as_str()?;
    Some((choice, answer["probabilities"][choice].as_f64()?))
}

/// Learning runs unless the decision model is fairly sure there is nothing
/// to learn: extracting facts is a full model call per message.
const MEMORY_SKIP_BELOW: f64 = 0.3;
const MEMORY_QUESTION: &str = "Does this message contain something worth remembering in later conversations: a fact about the user, their work, people, plans, preferences or decisions, or a standing instruction? Greetings, thanks, small talk, one-off questions and routine tool output are not.";

/// Whether one conversation message may hold something worth learning.
/// `source` is the memory work's source (its turn `id` and `agent`).
pub(crate) async fn worth_learning(
    state: &AppState,
    source: &Value,
    role: &str,
    text: &str,
) -> bool {
    let decider = {
        let Ok(guard) = state.database.lock() else {
            return true;
        };
        decider(state, &guard.connection, Use::Memory)
            .ok()
            .flatten()
    };
    let Some(decider) = decider else { return true };
    let call = Call {
        turn: string(source, "id"),
        agent: string(source, "agent"),
        phase: "decision_memory",
        purpose: "completion",
    };
    let situation = json!({"speaker": role, "message": clip(text, 24_000)});
    let questions = json!({"remember": {"type": "noul", "instructions": MEMORY_QUESTION}});
    let answers = decider.decide(state, call, &situation, &questions).await;
    answers
        .as_ref()
        .and_then(|answers| yes(&answers["remember"]))
        .is_none_or(|p| p >= MEMORY_SKIP_BELOW)
}

/// A room request goes straight to the chosen member only when the decision
/// model is this sure; otherwise the routing model decides, and may ask.
const ROUTE_AT_LEAST: f64 = 0.6;

/// The member of `roster` to hand `request` to, when the decision model is
/// sure enough. `recent` holds earlier requests and who handled them.
pub(crate) async fn pick_member(
    state: &AppState,
    turn: &Value,
    channel: &Value,
    roster: &[Value],
    request: &str,
    recent: &[Value],
) -> Option<String> {
    if roster.len() < 2 {
        return None;
    }
    let decider = {
        let guard = state.database.lock().ok()?;
        decider(state, &guard.connection, Use::Routing)
            .ok()
            .flatten()?
    };
    let criteria: serde_json::Map<String, Value> = roster
        .iter()
        .enumerate()
        .map(|(index, member)| {
            let about = format!(
                "{}. Role: {}. Focus: {}",
                string(member, "name"),
                string(member, "role"),
                string(member, "description")
            );
            (format!("member_{}", index + 1), json!(clip(&about, 600)))
        })
        .collect();
    let situation = json!({
        "room": channel["name"],
        "purpose": clip(string(channel, "instructions"), 2000),
        "recent": recent.iter().rev().take(6).rev().collect::<Vec<_>>(),
        "request": clip(request, 8000),
    });
    let questions = json!({"member": {"type": "choice",
        "instructions": "Which room member should handle the latest request? Pick the member whose role and focus fit it best.",
        "criteria": criteria}});
    let call = Call {
        turn: string(turn, "id"),
        agent: string(turn, "agent"),
        phase: "decision_routing",
        purpose: "routing",
    };
    let answers = decider.decide(state, call, &situation, &questions).await?;
    let (choice, probability) = chosen(&answers["member"])?;
    let index = choice
        .strip_prefix("member_")?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)?;
    if probability < ROUTE_AT_LEAST {
        return None;
    }
    roster
        .get(index)
        .map(|member| string(member, "id").to_owned())
}

/// A reply format is followed only when the decision model is this sure.
const FORMAT_AT_LEAST: f64 = 0.6;
const FORMAT_QUESTION: &str =
    "How should the assistant answer this message so the user gets what they need fastest?";

/// The reply formats Jev picks between, each with its hint for the agent.
const FORMATS: [(&str, &str, &str); 3] = [
    (
        "text",
        "A written reply: explanations, advice, code, short facts, opinions or conversation.",
        "A written reply fits this message best; no component or surface is needed.",
    ),
    (
        "visual",
        "The answer is data or structure that reads best at a glance: a comparison, table, chart, timeline, status overview or diagram.",
        "This answer reads best as a visual. Show it with render_component or show_surface (a table, chart, list or cards) next to a short written summary.",
    ),
    (
        "interactive",
        "The user must choose between options or give several details before the work can continue, so buttons or a short form are faster than typing.",
        "Ask for what you need with show_surface or a render_component form (choices or a few fields and a button) instead of a typed question.",
    ),
];

/// Asks the decision model, once per turn, which reply format suits the
/// user's message, and keeps the answer for `reply_hint`. Turns nobody is
/// watching (routines, workflows and delegated work) and conversations
/// without native replies are skipped.
pub(crate) async fn choose_reply(state: &AppState, id: &str) {
    let (decider, turn) = {
        let Ok(guard) = state.database.lock() else {
            return;
        };
        let db = &guard.connection;
        let Ok(Some((decider, turn))) = reply_candidate(state, db, id) else {
            return;
        };
        // Recorded up front so a failed or unsure call is not repeated.
        if db
            .execute("INSERT OR IGNORE INTO reply_formats VALUES(?,'')", [id])
            .ok()
            != Some(1)
        {
            return;
        }
        (decider, turn)
    };
    let criteria: serde_json::Map<String, Value> = FORMATS
        .iter()
        .map(|(name, about, _)| (name.to_string(), json!(about)))
        .collect();
    let questions = json!({"format": {"type": "choice", "instructions": FORMAT_QUESTION, "criteria": criteria}});
    let situation = json!({"message": clip(string(&turn, "text"), 8000)});
    let call = Call {
        turn: id,
        agent: string(&turn, "agent"),
        phase: "decision_ui",
        purpose: "completion",
    };
    let Some(answers) = decider.decide(state, call, &situation, &questions).await else {
        return;
    };
    let Some((choice, probability)) = chosen(&answers["format"]) else {
        return;
    };
    if probability >= FORMAT_AT_LEAST && FORMATS.iter().any(|(name, ..)| *name == choice) {
        if let Ok(guard) = state.database.lock() {
            let _ = guard.connection.execute(
                "UPDATE reply_formats SET choice=? WHERE turn=?",
                [choice, id],
            );
        }
    }
}

/// The turn and the decider when the reply format should be chosen.
fn reply_candidate(
    state: &AppState,
    db: &Connection,
    id: &str,
) -> Result<Option<(Decider, Value)>> {
    let Some(mut turn) = one(db, "SELECT * FROM turns WHERE id=?", [id])? else {
        return Ok(None);
    };
    turn["profile_setup"] = json!(super::profile::setup(db, &turn)? as i64);
    let thread = string(&turn, "thread");
    let unattended = exists(
        db,
        "SELECT 1 FROM routine_runs WHERE turn=?1 UNION ALL SELECT 1 FROM coordination WHERE child=?1
         UNION ALL SELECT 1 FROM workflow_steps WHERE turn=?1",
        [id],
    )? || crate::swarm::is_worker_turn(db, id)?
        || (!thread.is_empty() && crate::swarm::is_worker_thread(db, thread)?);
    if unattended
        || string(&turn, "text").trim().is_empty()
        || turn["routing"] == "pending"
        || turn["agent"] == crate::mcp::guide::ID
        || !crate::files::rich_html::available(state, &turn)
    {
        return Ok(None);
    }
    Ok(decider(state, db, Use::Ui)?.map(|decider| (decider, turn)))
}

/// The reply format note added to the user's message, when the decision
/// model chose one for this turn.
pub(crate) fn reply_hint(db: &Connection, turn: &str) -> Result<String> {
    let choice = one(db, "SELECT choice FROM reply_formats WHERE turn=?", [turn])?;
    Ok(choice
        .and_then(|row| {
            FORMATS
                .iter()
                .find(|(name, ..)| row["choice"] == *name)
                .map(|(_, _, hint)| format!("\n\nReply format note from Minarbot: {hint}"))
        })
        .unwrap_or_default())
}

fn clip(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}
