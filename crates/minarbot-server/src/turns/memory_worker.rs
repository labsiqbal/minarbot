use super::*;
use minarbot_memory::Store;
use tokio::time::{interval, Duration, MissedTickBehavior};

pub fn initialize(db: &Connection) -> crate::db::Result<()> {
    let transaction = db.unchecked_transaction()?;
    crate::db::ensure_view(
        &transaction,
        "memory_learning_candidates",
        include_str!("../data/memory-learning-candidates.sql"),
    )?;
    transaction.execute_batch(include_str!("../data/memory-worker.sql"))?;
    transaction.commit()?;
    Ok(())
}

pub async fn run(state: AppState) {
    let mut timer = interval(Duration::from_secs(2));
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        timer.tick().await;
        if pending(&state) {
            continue;
        }
        let result = match step(&state).await {
            Ok(false) => refresh_question(&state).await,
            Ok(true) => Ok(()),
            Err(error) => Err(error),
        };
        if result.is_err() {
            eprintln!("Memory worker storage error");
        }
    }
}

async fn step(state: &AppState) -> Result<bool> {
    let (work, secrets, model) = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let store = Store::new(db);
        let disabled = all(
            db,
            "SELECT id FROM agents WHERE learn_from_conversations=0",
            [],
        )?;
        let disabled = disabled.iter().map(|a| string(a, "id")).collect::<Vec<_>>();
        let Some(work) = store
            .pending_work_excluding(crate::config::now(), &disabled)
            .map_err(|_| Failure::storage())?
        else {
            return Ok(false);
        };
        let turn = string(work.source(), "id");
        // The agent's memory model when the owner chose one; otherwise the
        // background default (see `harness::background_model`).
        let model = one(
            db,
            "SELECT a.memory_model FROM memory_learning_candidates c JOIN agents a ON a.id=c.agent WHERE c.id=?",
            [turn],
        )?
        .map(|row| string(&row, "memory_model").to_owned())
        .unwrap_or_default();
        if !exists(
            db,
            "SELECT 1 FROM memory_learning_ready WHERE id=? AND agent=?",
            params![turn, string(work.source(), "agent")],
        )? {
            return store
                .retry_work(&work, crate::config::now())
                .map(|()| true)
                .map_err(|_| Failure::storage());
        };
        let secrets = crate::mcp::secrets::project(state, db, None)?;
        (work, secrets, model)
    };
    let learned = crate::supervisor::caught(async {
    let (system, input) = work.prompt();
    let content = crate::mcp::secrets::redact(work.text(), &secrets, false);
    let role = if work.exchange() { "user" } else { string(&input, "role") };
    // An exchange that opens with a greeting or a thank-you holds nothing
    // to learn; a local check decides that without a call.
    if work.extracting()
        && (work.exchange() && trivial(&content)
            || !super::decisions::worth_learning(state, work.source(), role, &content).await)
    {
        // Nothing to learn: the message stays searchable as conversation history.
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        return Store::new(&guard.connection)
            .apply_work(&work, r#"{"facts":[]}"#)
            .map(|()| true)
            .map_err(|_| Failure::storage());
    }
    let messages = [
        json!({"role":"system","content":system}),
        json!({"role":"user","content":crate::mcp::secrets::redact(&input.to_string(),&secrets,false)}),
    ];
    let phase = match (work.extracting(), string(work.source(), "role")) {
        (true, _) if work.exchange() => "memory_extract",
        (true, "prompt") => "memory_extract_prompt",
        (true, _) => "memory_extract_reply",
        (false, "prompt") => "memory_consolidate_prompt",
        (false, _) => "memory_consolidate_reply",
    };
    let result =
        provider::background(state, string(work.source(), "id"), &model, &messages, phase).await;
    if pending(state) {
        return Ok(true);
    }
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let store = Store::new(&guard.connection);
    match result {
        Ok(Some(answer)) => {
            let answer = crate::mcp::secrets::redact(&answer, &secrets, false);
            if store.apply_work(&work, &answer).is_ok() {
                return Ok(true);
            }
        }
        Ok(None) => {
            return store
                .skip_work(&work)
                .map(|()| true)
                .map_err(|_| Failure::storage())
        }
        Err(_) => {}
    }
    if exists(
        &guard.connection,
        "SELECT 1 FROM agents WHERE id=? AND learn_from_conversations=0",
        [string(work.source(), "agent")],
    )? {
        return Ok(true);
    }
    store
        .retry_work(&work, crate::config::now())
        .map(|()| true)
        .map_err(|_| Failure::storage())
    })
    .await;
    match learned {
        Some(result) => result,
        // A panic while learning from this message would repeat on every
        // retry, so the message is left out of memory instead.
        None => {
            let guard = state.database.lock().map_err(|_| Failure::storage())?;
            Store::new(&guard.connection)
                .skip_work(&work)
                .map(|()| true)
                .map_err(|_| Failure::storage())
        }
    }
}

/// Words of an owner message that carries nothing to remember: greetings,
/// thanks and short acknowledgements, in English and Indonesian.
const SMALL_TALK: &[&str] = &[
    "hi",
    "hello",
    "hey",
    "hai",
    "halo",
    "hallo",
    "yo",
    "morning",
    "evening",
    "afternoon",
    "night",
    "good",
    "pagi",
    "siang",
    "sore",
    "malam",
    "selamat",
    "thanks",
    "thank",
    "you",
    "thx",
    "ty",
    "makasih",
    "terima",
    "kasih",
    "ok",
    "okay",
    "oke",
    "sip",
    "siap",
    "yes",
    "ya",
    "yup",
    "yep",
    "no",
    "nope",
    "sure",
    "cool",
    "great",
    "nice",
    "bye",
    "see",
    "later",
    "mantap",
    "done",
    "got",
    "it",
    "noted",
    "baik",
    "iya",
    "gak",
    "nggak",
    "tidak",
    "there",
];

/// Whether an owner message is small talk alone: at most six words, each a
/// greeting, a thank-you or an acknowledgement.
pub(super) fn trivial(text: &str) -> bool {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    words.len() <= 6 && words.iter().all(|word| SMALL_TALK.contains(&word.as_str()))
}

async fn refresh_question(state: &AppState) -> Result<()> {
    let now = state.config.now();
    let row = {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        // Start from the bank's indexed transcript rows. A reverse scan of
        // all turns can walk the entire installation for one quiet project.
        one(
            &guard.connection,
            "SELECT m.bank,m.id,m.revision,m.question,coalesce(g.generation,0) AS generation,
                    (SELECT t.id FROM memory_units u CROSS JOIN turns t ON t.id=u.source_id
                     JOIN memory_learning_candidates r ON r.id=t.id
                     JOIN memory_history_scope scope ON scope.id=t.id
                     WHERE u.bank=m.bank AND u.origin IN ('prompt','reply') AND u.removed=0
                       AND scope.bank=m.bank ORDER BY t.seq DESC LIMIT 1) AS turn
             FROM memory_mental_models m LEFT JOIN memory_bank_generations g ON g.bank=m.bank
             WHERE m.removed=0 AND m.generation<>coalesce(g.generation,0) AND m.retry_at<=?
               AND turn IS NOT NULL ORDER BY m.retry_at,m.id LIMIT 1",
            [now],
        )?
    };
    let Some(row) = row else { return Ok(()) };
    let bank = string(&row, "bank");
    let turn = string(&row, "turn");
    let id = string(&row, "id");
    let revision = row["revision"].as_i64().ok_or_else(Failure::storage)?;
    let generation = row["generation"].as_i64().ok_or_else(Failure::storage)?;
    let answer = super::memory::reflect(
        state,
        turn,
        bank,
        string(&row, "question"),
        6,
        "memory_refresh",
    )
    .await;
    if pending(state) {
        return Ok(());
    }
    let guard = state.database.lock().map_err(|_| Failure::storage())?;
    let db = &guard.connection;
    let retry_at = now.saturating_add(60_000);
    if let Ok(answer) = answer {
        let (answer, evidence) = answer.map_or_else(
            || (String::new(), "[]".to_owned()),
            |answer| (answer.answer, json!(answer.evidence).to_string()),
        );
        db.execute(
            "UPDATE memory_mental_models SET answer=?,evidence=?,generation=?,retry_at=?
             WHERE bank=? AND id=? AND revision=? AND removed=0 AND ?=coalesce(
                 (SELECT generation FROM memory_bank_generations WHERE bank=?),0)
             AND EXISTS(SELECT 1 FROM memory_learning_candidates WHERE id=?)",
            params![
                answer, evidence, generation, retry_at, bank, id, revision, generation, bank, turn
            ],
        )?;
    } else {
        db.execute(
            "UPDATE memory_mental_models SET retry_at=? WHERE bank=? AND id=? AND revision=?",
            params![retry_at, bank, id, revision],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turns::test_support::{checked, Fixture};

    #[test]
    fn small_talk_starts_no_memory_call() {
        for text in [
            "hi",
            "Hi!",
            "thanks 🙏",
            "ok, thank you",
            "Selamat pagi",
            "",
            "makasih ya",
        ] {
            assert!(trivial(text), "{text}");
        }
        for text in [
            "My name is Ada",
            "hi, I moved to Bandung",
            "ok use port 8080",
            "thanks, the deadline is Friday",
        ] {
            assert!(!trivial(text), "{text}");
        }
    }

    #[tokio::test]
    async fn antigravity_keeps_raw_memory_and_ends_pending_work_without_a_provider(
    ) -> crate::db::Result<()> {
        let fixture = Fixture::antigravity()?;
        {
            let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
            initialize(&guard.connection)?;
            guard.connection.execute_batch(
                "UPDATE turns SET status='done' WHERE id='root';
                 INSERT INTO memory_mental_models(bank,id,question)
                 VALUES('agents:agent','standing','What is the goal?');",
            )?;
        }
        assert!(checked(step(&fixture.state).await)?);
        assert!(!checked(step(&fixture.state).await)?);
        checked(refresh_question(&fixture.state).await)?;
        let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
        let db = &guard.connection;
        let extraction = checked(one(
            db,
            "SELECT q.done,q.attempts,u.text FROM memory_extraction q
            JOIN memory_units u ON u.id=q.raw WHERE u.source_id='root' AND u.removed=0",
            [],
        ))?
        .ok_or("Raw memory missing")?;
        assert_eq!(
            extraction,
            json!({"done":1,"attempts":0,"text":"Goal target"})
        );
        let standing = checked(one(
            db,
            "SELECT answer,generation FROM memory_mental_models WHERE id='standing'",
            [],
        ))?
        .ok_or("Standing question missing")?;
        assert_eq!(standing, json!({"answer":"","generation":0}));
        assert!(!checked(exists(db, "SELECT 1 FROM provider_calls", []))?);
        Ok(())
    }
}
