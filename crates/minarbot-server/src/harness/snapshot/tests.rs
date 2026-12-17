use super::*;
use crate::data::all;

/// A database with one running turn and two pending provider calls.
fn fixture() -> crate::db::Result<(process::ProbeHome, AppState)> {
    use std::sync::Arc;

    let scratch = process::ProbeHome::new()?;
    let config: crate::config::Config =
        serde_json::from_value(json!({"database":scratch.0.join("state.sqlite")}))?;
    let database = crate::db::open(&config.database, false, 0)?;
    crate::turns::initialize_canonical(&database.connection).map_err(|e| e.message)?;
    database.connection.execute_batch("INSERT INTO agents(id,name,model,instructions) VALUES('agent','Test','','');
        INSERT INTO turns(id,agent,text,status,created) VALUES('turn','agent','','running','');
        INSERT INTO provider_calls(seq,turn,agent,model,origin,purpose,status,created)
            VALUES (1,'turn','agent','','','completion','pending',''), (2,'turn','agent','','','completion','pending','');
        CREATE TABLE room_turns (turn TEXT);
        CREATE TABLE writes (n INTEGER);
        CREATE TRIGGER stream_insert AFTER INSERT ON provider_streams BEGIN INSERT INTO writes VALUES (1); END;
        CREATE TRIGGER stream_update AFTER UPDATE ON provider_streams BEGIN INSERT INTO writes VALUES (1); END;")?;
    let state = AppState {
        computer: Arc::new(crate::computer::Manager::new(&config)?),
        config: Arc::new(config),
        database: Arc::new(crate::db::Shared::new(database)),
        origin: "http://127.0.0.1".to_owned(),
        auth: None,
        events: crate::events::Hub::new(),
        turns: crate::turns::Runtime::default(),
        trial_pending: Arc::default(),
    };
    Ok((scratch, state))
}

#[test]
fn snapshot_coalesces_writes_and_flushes_terminal_tails_without_subscribers(
) -> crate::db::Result<()> {
    let (_scratch, state) = fixture()?;
    let read = |call: i64| -> crate::db::Result<(i64, String)> {
        let db = state
            .database
            .lock()
            .map_err(|_| "database lock poisoned")?;
        Ok(db.connection.query_row(
            "SELECT (SELECT count(*) FROM writes), text FROM provider_streams WHERE call=?",
            [call],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    };
    let later = Instant::now() + Duration::from_secs(60);
    let due = Instant::now() - SAVE;
    let mut writer = Snapshot::new(&state, 1, "turn", Vec::new());
    writer.text("A", None, false).map_err(|e| e.message)?;
    // Text keeps reaching open pages, but is saved once a second.
    writer.saved = later;
    for _ in 0..199 {
        writer.published = due;
        writer.text("x", None, false).map_err(|e| e.message)?;
    }
    assert_eq!(read(1)?, (1, "A".to_owned()));
    writer.saved = due;
    writer.text("x", None, false).map_err(|e| e.message)?;
    assert_eq!(read(1)?, (2, format!("A{}", "x".repeat(200))));
    // A tool step is saved at once, with the text before it.
    writer.saved = later;
    writer.text("y", None, false).map_err(|e| e.message)?;
    writer
        .tool("tool", "Read", "running", &Value::Null, &Value::Null)
        .map_err(|e| e.message)?;
    assert_eq!(read(1)?, (4, String::new()));
    writer.saved = later;
    writer.text("Draft", None, false).map_err(|e| e.message)?;
    assert_eq!(read(1)?, (4, String::new()));
    writer.text("OK", None, true).map_err(|e| e.message)?;
    assert_eq!(writer.finish().map_err(|e| e.message)?, "OK");
    assert_eq!(read(1)?, (5, "OK".to_owned()));

    let mut interrupted = Snapshot::new(&state, 2, "turn", Vec::new());
    interrupted
        .text("First", None, false)
        .map_err(|e| e.message)?;
    interrupted.saved = later;
    interrupted
        .text(" buffered tail", None, false)
        .map_err(|e| e.message)?;
    assert_eq!(read(2)?, (6, "First".to_owned()));
    drop(interrupted);
    assert_eq!(read(2)?, (7, "First buffered tail".to_owned()));

    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let segments = all(
        &db.connection,
        "SELECT call,ordinal,kind,text,final FROM provider_stream_segments ORDER BY call,ordinal",
        [],
    )
    .map_err(|e| e.message)?;
    assert_eq!(
        json!(segments),
        json!([
            {"call":1,"ordinal":0,"kind":"text","text":format!("A{}y", "x".repeat(200)),"final":0},
            {"call":1,"ordinal":1,"kind":"tool","text":"Read","final":0},
            {"call":1,"ordinal":2,"kind":"text","text":"OK","final":1},
            {"call":2,"ordinal":0,"kind":"text","text":"First buffered tail","final":0}
        ])
    );
    Ok(())
}

/// Frames an open page of the fixture's conversation receives.
fn frames(
    receiver: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<crate::events::live::Frame>>,
) -> Vec<std::sync::Arc<crate::events::live::Frame>> {
    let mut frames = Vec::new();
    while let Ok(frame) = receiver.try_recv() {
        frames.push(frame);
    }
    frames
}

#[test]
fn a_streamed_reply_reaches_pages_as_new_text_and_is_saved_once_a_second() -> crate::db::Result<()>
{
    let (_scratch, state) = fixture()?;
    let mut pages = state.events.subscribe_text();
    let mut writer = Snapshot::new(&state, 1, "turn", Vec::new());
    let piece = "Lorem ipsum dolor sit amet. ";
    let mut sent = Vec::new();
    for _ in 0..400 {
        writer.published = Instant::now() - PUBLISH;
        writer.text(piece, None, false).map_err(|e| e.message)?;
        sent.extend(frames(&mut pages));
    }
    assert_eq!(writer.finish().map_err(|e| e.message)?, piece.repeat(400));
    sent.extend(frames(&mut pages));
    let frames = sent;
    let sent: usize = frames.iter().map(|frame| frame.event().len()).sum();
    let reply = piece.len() * 400;
    // The first frame is whole; then each carries a piece.
    assert!(frames.len() >= 400, "{} frames", frames.len());
    assert!(frames.iter().skip(1).all(|frame| frame.at.is_some()));
    assert!(
        sent < reply + frames.len() * 200,
        "{sent} bytes sent for a {reply}-byte reply"
    );
    let mut text = String::new();
    for frame in &frames {
        match frame.at {
            Some(at) => {
                assert_eq!(at, text.len(), "a frame skipped text");
                text.push_str(&frame.partial.text[at..]);
            }
            None => text = frame.partial.text.clone(),
        }
    }
    assert_eq!(text, piece.repeat(400));
    assert!(frames
        .iter()
        .all(|frame| frame.conversation == "agents:agent"));
    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let writes: i64 = db
        .connection
        .query_row("SELECT count(*) FROM writes", [], |row| row.get(0))?;
    // The first piece and the finished reply; the test ran in well under
    // a second.
    assert_eq!(writes, 2);
    Ok(())
}

#[test]
fn tool_names_keep_their_tail_when_it_starts_a_secret() -> crate::db::Result<()> {
    let (_scratch, state) = fixture()?;
    let secrets = vec!["e4W8sK3pPROJECT_CANARY".to_owned()];
    let mut writer = Snapshot::new(&state, 1, "turn", secrets);
    writer
        .text("Before e", None, false)
        .map_err(|e| e.message)?;
    writer
        .tool(
            "room-file",
            "create_text_file",
            "running",
            &Value::Null,
            &Value::Null,
        )
        .map_err(|e| e.message)?;
    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let segments = all(
        &db.connection,
        "SELECT kind,text FROM provider_stream_segments WHERE call=1 ORDER BY ordinal",
        [],
    )
    .map_err(|e| e.message)?;
    // A streaming text tail that may begin a secret is still held back.
    assert_eq!(
        json!(segments),
        json!([
            {"kind":"text","text":"Before "},
            {"kind":"tool","text":"create_text_file"}
        ])
    );
    Ok(())
}

#[test]
fn redact_masks_complete_escaped_and_partial_streaming_values() {
    let secret = "PROJECT_CANARY_j4W8sK3p".to_owned();
    let secrets = [secret.clone()];
    assert_eq!(
        redact(&format!("prefix {secret}"), &secrets, true),
        "prefix [REDACTED]"
    );
    assert_eq!(
        redact(&format!("prefix {}", &secret[..10]), &secrets, true),
        "prefix "
    );
    assert_eq!(
        redact(
            r#"{"value":"line\nsecret"}"#,
            &["line\nsecret".to_owned()],
            false
        ),
        r#"{"value":"[REDACTED]"}"#
    );
}

#[test]
fn snapshot_keeps_distinct_named_segments_and_joins_trailing_messages_on_finish(
) -> crate::db::Result<()> {
    let (_scratch, state) = fixture()?;
    let mut writer = Snapshot::new(&state, 1, "turn", Vec::new());
    writer.enable_tail_join();
    writer
        .text("Checking files.", Some("msg_1:text-0"), false)
        .map_err(|e| e.message)?;
    writer
        .text("Checking files.", Some("msg_1:text-0"), true)
        .map_err(|e| e.message)?;
    writer
        .tool("toolu_1", "Read", "completed", &Value::Null, &Value::Null)
        .map_err(|e| e.message)?;
    // Main answer streams in msg_2, then a Stop-hook verification addendum streams in msg_3.
    writer
        .text("TCP vs UDP main answer.", Some("msg_2:text-0"), false)
        .map_err(|e| e.message)?;
    writer
        .text("TCP vs UDP main answer.", Some("msg_2:text-0"), true)
        .map_err(|e| e.message)?;
    writer
        .text("The explanation is verified.", Some("msg_3:text-0"), false)
        .map_err(|e| e.message)?;
    // Anonymous follow-up must never concatenate onto a named segment without separator.
    writer
        .text("Extra note.", None, false)
        .map_err(|e| e.message)?;
    writer.save().map_err(|e| e.message)?;

    // Before finish, trailing messages stay distinct segments (no silent concatenation).
    let live_segments = {
        let db = state
            .database
            .lock()
            .map_err(|_| "database lock poisoned")?;
        all(
            &db.connection,
            "SELECT ordinal,id,kind,text FROM provider_stream_segments WHERE call=1 ORDER BY ordinal",
            [],
        )
        .map_err(|e| e.message)?
    };
    assert_eq!(live_segments.len(), 5);
    assert_eq!(live_segments[2]["text"], "TCP vs UDP main answer.");
    assert_eq!(live_segments[3]["text"], "The explanation is verified.");
    assert_eq!(live_segments[4]["text"], "Extra note.");

    let reply = writer.finish().map_err(|e| e.message)?;
    assert_eq!(
        reply,
        "TCP vs UDP main answer.\n\nThe explanation is verified.\n\nExtra note."
    );

    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let final_segments = all(
        &db.connection,
        "SELECT ordinal,kind,text,final FROM provider_stream_segments WHERE call=1 ORDER BY ordinal",
        [],
    )
    .map_err(|e| e.message)?;
    assert_eq!(
        json!(final_segments),
        json!([
            {"ordinal":0,"kind":"text","text":"Checking files.","final":0},
            {"ordinal":1,"kind":"tool","text":"Read","final":0},
            {"ordinal":2,"kind":"text","text":"TCP vs UDP main answer.\n\nThe explanation is verified.\n\nExtra note.","final":1}
        ])
    );
    Ok(())
}

/// The stored segments of call 1 as (ordinal, id, kind, text).
fn stored(state: &AppState) -> crate::db::Result<Vec<(i64, String, String, String)>> {
    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let mut statement = db.connection.prepare(
        "SELECT ordinal,id,kind,text FROM provider_stream_segments WHERE call=1 ORDER BY ordinal",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

#[test]
fn a_long_call_folds_its_oldest_segments_and_keeps_every_step() -> crate::db::Result<()> {
    let (_scratch, state) = fixture()?;
    let mut writer = Snapshot::new(&state, 1, "turn", Vec::new());
    writer.enable_tail_join();
    // A line of commentary before each tool call, as Claude Code writes them.
    let steps = 400;
    for step in 0..steps {
        let id = format!("msg_{step}:text-0");
        writer
            .text(&format!("Step {step}."), Some(&id), false)
            .map_err(|e| e.message)?;
        writer
            .tool(
                &format!("t{step}"),
                "Bash",
                "running",
                &Value::Null,
                &Value::Null,
            )
            .map_err(|e| e.message)?;
        writer
            .tool(
                &format!("t{step}"),
                "",
                "completed",
                &Value::Null,
                &Value::Null,
            )
            .map_err(|e| e.message)?;
        assert!(writer.segments.len() <= SEGMENTS, "step {step}");
    }
    // A late update to a folded step changes its record, not the stream.
    writer
        .tool("t0", "", "failed", &Value::Null, &Value::Null)
        .map_err(|e| e.message)?;
    writer
        .text("Step 0 again.", Some("msg_0:text-0"), true)
        .map_err(|e| e.message)?;
    writer
        .text("Done.", Some("final"), false)
        .map_err(|e| e.message)?;
    assert_eq!(writer.finish().map_err(|e| e.message)?, "Done.");

    let rows = stored(&state)?;
    assert!(rows.len() <= SEGMENTS, "{} rows", rows.len());
    let mut ids: Vec<&str> = rows.iter().map(|row| row.1.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), rows.len(), "a segment is stored twice");
    // The folded commentary is kept once, oldest first, before the newest.
    let text: String = rows
        .iter()
        .filter(|row| row.2 == "text")
        .map(|row| row.3.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let position = |needle: &str| text.find(needle).ok_or(format!("{needle} lost"));
    assert!(position("Step 0.")? < position("Step 200.")?);
    assert!(position("Step 200.")? < position(&format!("Step {}.", steps - 1))?);
    assert!(!text.contains("again"));
    assert_eq!(text.matches("Step 0.").count(), 1);
    assert_eq!(rows.last().map(|row| row.3.as_str()), Some("Done."));

    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let (count, first): (i64, String) = db.connection.query_row(
        "SELECT count(*),(SELECT name||':'||state FROM harness_steps WHERE turn='turn' AND id='t0') FROM harness_steps WHERE turn='turn'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!((count, first.as_str()), (steps, "Bash:failed"));
    Ok(())
}

#[test]
fn anonymous_text_keeps_streaming_into_one_segment_across_a_fold() -> crate::db::Result<()> {
    let (_scratch, state) = fixture()?;
    let mut writer = Snapshot::new(&state, 1, "turn", Vec::new());
    // Codex runs commands back to back and streams its answer without ids.
    writer.text("Plan.", None, false).map_err(|e| e.message)?;
    for step in 0..SEGMENTS + 10 {
        writer
            .tool(
                &format!("c{step}"),
                "commandExecution",
                "completed",
                &Value::Null,
                &Value::Null,
            )
            .map_err(|e| e.message)?;
    }
    writer.text("Fin", None, false).map_err(|e| e.message)?;
    writer.text("ished.", None, false).map_err(|e| e.message)?;
    let last = writer.segments.last().cloned().unwrap_or_default();
    assert_eq!(last["id"], format!("text-{}", last["ordinal"]));
    assert_eq!(writer.finish().map_err(|e| e.message)?, "Finished.");
    let rows = stored(&state)?;
    assert!(rows.len() <= SEGMENTS);
    assert_eq!(rows[0].3, "Plan.");
    assert_eq!(rows.iter().filter(|row| row.2 == "text").count(), 2);
    Ok(())
}

#[test]
fn discard_unverified_reply_drops_trailing_draft_and_keeps_earlier_commentary(
) -> crate::db::Result<()> {
    let (_scratch, state) = fixture()?;
    let mut writer = Snapshot::new(&state, 1, "turn", Vec::new());
    writer.enable_tail_join();
    writer
        .text("Opening app.rs.", Some("msg_1:text-0"), false)
        .map_err(|e| e.message)?;
    writer
        .tool_with_kind(
            "edit-1",
            "Edit",
            Some("edit"),
            "completed",
            &Value::Null,
            &Value::Null,
        )
        .map_err(|e| e.message)?;
    writer
        .text("Unverified first answer.", Some("msg_2:text-0"), false)
        .map_err(|e| e.message)?;
    writer.save().map_err(|e| e.message)?;

    writer.discard_unverified_reply().map_err(|e| e.message)?;

    // The unverified draft is deleted from storage immediately.
    let mid = stored(&state)?;
    assert_eq!(mid.len(), 2);
    assert_eq!(mid[0].3, "Opening app.rs.");
    assert_eq!(mid[1].2, "tool");

    // Pass 1 runs a check tool and emits the final verified answer.
    writer
        .tool_with_kind(
            "check-1",
            "Bash",
            Some("execute"),
            "completed",
            &Value::Null,
            &Value::Null,
        )
        .map_err(|e| e.message)?;
    writer
        .text("Verified answer.", Some("msg_3:text-0"), false)
        .map_err(|e| e.message)?;
    let reply = writer.finish().map_err(|e| e.message)?;
    assert_eq!(reply, "Verified answer.");

    let db = state
        .database
        .lock()
        .map_err(|_| "database lock poisoned")?;
    let rows = all(
        &db.connection,
        "SELECT kind,text,final FROM provider_stream_segments WHERE call=1 ORDER BY ordinal",
        [],
    )
    .map_err(|e| e.message)?;
    assert_eq!(
        json!(rows),
        json!([
            {"kind":"text","text":"Opening app.rs.","final":0},
            {"kind":"tool","text":"Edit","final":0},
            {"kind":"tool","text":"Bash","final":0},
            {"kind":"text","text":"Verified answer.","final":1}
        ])
    );
    Ok(())
}
