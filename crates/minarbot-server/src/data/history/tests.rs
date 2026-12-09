use super::*;

#[test]
fn room_stream_hides_partial_silence_markers_only() -> Result<()> {
    for text in ["NO", "[SIL", "*NO_REP*"] {
        assert!(silence(text)?, "{text}");
    }
    assert!(!silence("No useful answer yet")?);
    Ok(())
}

/// Leaves out the oldest turn one at a time, bounding every text again
/// each time, as `fit` did before it searched.
fn fit_one_at_a_time(turns: &[Value], summary: &Value, inherited: &Value) -> String {
    let (mut turns, mut truncated) = (turns.to_vec(), false);
    loop {
        let mut snapshot =
            json!({"summary":summary,"inherited":inherited,"turns":turns,"truncated":truncated});
        let mut ranges = Vec::new();
        for turn in snapshot["turns"].as_array().into_iter().flatten() {
            for (key, max) in [("text", 16000), ("reply", 24000), ("guidance", 16000)] {
                if let Some(text) = turn[key].as_str() {
                    ranges.push(bounded(text, max, &mut truncated));
                }
            }
        }
        if let Some(text) = snapshot["inherited"].as_str() {
            ranges.push(bounded(text, 24000, &mut truncated));
        }
        snapshot["truncated"] = json!(truncated);
        let mut ranges = ranges.into_iter();
        let mut rules = Vec::new();
        for turn in snapshot["turns"].as_array().into_iter().flatten() {
            for key in ["text", "reply", "guidance"] {
                if turn[key].is_string() {
                    rules.push((&turn[key], 0..ranges.next().unwrap_or_default()));
                }
            }
        }
        if snapshot["inherited"].is_string() {
            rules.push((&snapshot["inherited"], 0..ranges.next().unwrap_or_default()));
        }
        let encoded = super::super::wire::json(&snapshot, &rules);
        if encoded.len() <= 128 * 1024 || turns.len() <= 1 {
            return encoded;
        }
        turns.remove(0);
        truncated = true;
    }
}

#[test]
fn fit_keeps_the_most_recent_turns_that_fit() -> std::result::Result<(), serde_json::Error> {
    let turn = |index: usize, text: usize, reply: usize| {
        json!({"id": format!("turn-{index}"), "text": format!("Ask {index} {}", "漢".repeat(text)),
            "reply": "r".repeat(reply), "guidance": "[]", "status": "done"})
    };
    let inherited = json!("i".repeat(30000));
    let mut left_out = 0;
    for turns in [
        Vec::new(),
        vec![turn(0, 20, 20)],
        vec![turn(0, 60000, 90000)],
        (0..40).map(|i| turn(i, 2000, 9000)).collect(),
        (0..40)
            .map(|i| turn(i, [10, 2000, 9000][i % 3], [50, 40000, 3000, 900][i % 4]))
            .collect(),
        (0..12).map(|i| turn(i, 100, 2000)).collect(),
    ] {
        for inherited in [&Value::Null, &inherited] {
            let summary = json!("Earlier work.");
            let fitted = fit(&turns, &summary, inherited, false);
            assert_eq!(fitted, fit_one_at_a_time(&turns, &summary, inherited));
            let kept = serde_json::from_str::<Value>(&fitted)?["turns"].clone();
            let kept = kept.as_array().map_or(0, Vec::len);
            assert!(kept <= 1 || fitted.len() <= 128 * 1024, "{kept} turns");
            left_out += turns.len() - kept;
        }
    }
    assert!(left_out > 0, "no case left out a turn");
    Ok(())
}

#[test]
fn activity_excludes_background_memory_calls_and_delegation_exposes_attention() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE agents(id TEXT PRIMARY KEY,name TEXT,role TEXT DEFAULT '');
         CREATE TABLE threads(id TEXT PRIMARY KEY,agent TEXT,name TEXT,archived INTEGER DEFAULT 0,deleted INTEGER DEFAULT 0);
         CREATE TABLE turns(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT UNIQUE,agent TEXT,thread TEXT,channel TEXT,text TEXT,reply TEXT,status TEXT,paused INTEGER DEFAULT 0,error TEXT,created TEXT,started_at TEXT,stopped_at TEXT,tool_budget_stopped INTEGER DEFAULT 0,waiting_for TEXT);
         CREATE TABLE dispatch_links(source_turn TEXT,target_turn TEXT,mode TEXT,created TEXT);
         CREATE TABLE provider_calls(seq INTEGER PRIMARY KEY,turn TEXT,model TEXT,purpose TEXT,phase TEXT,status TEXT,created TEXT,finished TEXT);
         CREATE TABLE provider_stream_segments(call INTEGER,ordinal INTEGER,id TEXT,kind TEXT,text TEXT,state TEXT,final INTEGER,revision INTEGER,started TEXT,finished TEXT);
         CREATE TABLE room_turns(turn TEXT,root TEXT);
         CREATE TABLE agent_requests(id TEXT,turn TEXT,expects_reply INTEGER DEFAULT 1,settled INTEGER DEFAULT 0);
         CREATE TABLE agent_deliveries(request TEXT,turn TEXT);
         CREATE TABLE delegation_tasks(id TEXT,delivery TEXT,wait INTEGER DEFAULT 0,creator_turn TEXT,wake_delivered INTEGER DEFAULT 0);
         CREATE TABLE remote_agent_calls(id TEXT,delivery TEXT,name TEXT,machine TEXT,agent TEXT);
         CREATE TABLE harness_approvals(id TEXT,turn TEXT,state TEXT);
         INSERT INTO agents VALUES('lead','Lead','Lead'),('worker','Worker','Writer');
         INSERT INTO threads VALUES('child-thread','worker','Task',0,0);
         INSERT INTO turns(id,agent,thread,text,reply,status,created,started_at,stopped_at) VALUES
             ('parent','lead',NULL,'Delegate','Done','done','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','2026-01-01T00:00:05Z'),
             ('child','worker','child-thread','Work','','running','2026-01-01T00:00:01Z','2026-01-01T00:00:01Z',NULL);
         INSERT INTO provider_calls VALUES
             (1,'parent','claude','completion','answer','received','2026-01-01T00:00:00Z','2026-01-01T00:00:05Z'),
             (2,'parent','haiku','completion','memory_extract_prompt','received','2026-01-01T00:00:10Z','2026-01-01T00:00:25Z'),
             (3,'parent','haiku','completion','memory_refresh','received','2026-01-01T00:00:26Z','2026-01-01T00:00:30Z');
         INSERT INTO agent_requests VALUES('req-1','parent',1,0);
         INSERT INTO agent_deliveries VALUES('req-1','child');
         INSERT INTO harness_approvals VALUES('ap-1','child','approval');",
    )?;
    let act = activity(&db, "parent")?;
    let calls = act["calls"].as_array().ok_or_else(Failure::storage)?;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["phase"], "answer");

    let messages = message_rows(&db, "parent")?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["deliveryThread"], "child-thread");
    assert_eq!(messages[0]["deliveryAgent"], "worker");
    assert_eq!(messages[0]["status"], "running");
    assert_eq!(messages[0]["needsYou"], true);

    db.execute(
        "UPDATE harness_approvals SET state='decided' WHERE id='ap-1'",
        [],
    )?;
    let messages_after = message_rows(&db, "parent")?;
    assert_eq!(messages_after[0]["needsYou"], false);
    Ok(())
}
