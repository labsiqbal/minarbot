use super::*;
use crate::data::transaction;
use std::collections::BTreeSet;

use crate::mcp::secrets::redact;

/// How often a streaming reply's new text goes to open pages.
const PUBLISH: Duration = Duration::from_millis(40);
/// How often it is saved: a crash loses at most this much of it.
const SAVE: Duration = Duration::from_secs(1);

/// Where a reply streams to, looked up once.
struct Target {
    conversation: String,
    room: bool,
    model: String,
}

/// A provider call's reply as it streams: open pages get each change from
/// memory (`events::live`), and the database gets it about once a second and
/// whenever a tool step starts, ends or the reply finishes.
pub struct Snapshot {
    state: AppState,
    call: i64,
    turn: String,
    segments: Vec<Value>,
    /// Segments not saved yet.
    dirty: BTreeSet<usize>,
    /// Text not sent to open pages yet.
    fresh: bool,
    revision: i64,
    saved: Instant,
    published: Instant,
    target: Option<Target>,
    secrets: Vec<String>,
    closed: bool,
    private: bool,
    pruned: bool,
    join_tail: bool,
    pass_floor: usize,
}
impl Snapshot {
    pub fn new(state: &AppState, call: i64, turn: &str, secrets: Vec<String>) -> Self {
        Self {
            state: state.clone(),
            call,
            turn: turn.into(),
            segments: Vec::new(),
            dirty: BTreeSet::new(),
            fresh: false,
            revision: 0,
            saved: Instant::now() - SAVE,
            published: Instant::now() - PUBLISH,
            target: None,
            secrets,
            closed: false,
            private: false,
            pruned: false,
            join_tail: false,
            pass_floor: 0,
        }
    }
    pub fn private(mut self, private: bool) -> Self {
        self.private = private;
        self
    }
    pub fn enable_tail_join(&mut self) {
        self.join_tail = true;
    }
    pub fn mark_pass_boundary(&mut self) {
        self.pass_floor = self.segments.len();
    }
    pub fn current(&self) -> &str {
        self.segments
            .last()
            .filter(|s| s["kind"] == "text")
            .map(|s| string(s, "text"))
            .unwrap_or("")
    }
    pub fn text(&mut self, value: &str, id: Option<&str>, replace: bool) -> Result<()> {
        let index = if let Some(index) =
            id.and_then(|id| self.segments.iter().position(|s| s["id"] == id))
        {
            if self.segments[index]["kind"] != "text" {
                return Err(error(502, "Invalid harness text identity."));
            }
            index
        } else if id.is_none()
            && self.segments.last().is_some_and(|s| {
                s["kind"] == "text"
                    && string(s, "id") == format!("text-{}", self.segments.len() - 1)
            })
        {
            self.segments.len() - 1
        } else {
            if self.segments.len() >= 512 || id.is_some_and(|id| id.len() > 300) {
                return Err(error(502, "Agent engine stream has too many segments."));
            }
            self.segments.push(json!({"id":id.map(str::to_owned).unwrap_or_else(||format!("text-{}",self.segments.len())),"kind":"text","text":"","state":"","final":0}));
            self.segments.len() - 1
        };
        let next = if replace {
            value.to_owned()
        } else {
            format!("{}{}", string(&self.segments[index], "text"), value)
        };
        if next == self.segments[index]["text"] {
            return Ok(());
        }
        if self
            .segments
            .iter()
            .map(|s| string(s, "text").len())
            .sum::<usize>()
            - string(&self.segments[index], "text").len()
            + next.len()
            > 2 * 1024 * 1024
        {
            return Err(error(502, "Agent engine answer exceeded 2 MiB."));
        }
        self.segments[index]["text"] = json!(next);
        self.dirty.insert(index);
        self.fresh = true;
        if self.published.elapsed() >= PUBLISH || self.saved.elapsed() >= SAVE {
            self.flush()?;
        }
        Ok(())
    }
    pub fn tool(
        &mut self,
        id: &str,
        name: &str,
        state: &str,
        arguments: &Value,
        result: &Value,
    ) -> Result<()> {
        if self.private {
            return Err(error(502, "Goal judge attempted to use a tool."));
        }
        if id.is_empty() || id.len() > 300 || name.len() > 2000 || state.len() > 100 {
            return Err(error(502, "Invalid harness tool identity."));
        }
        let failed = crate::turns::diagnostics::tool_failed(result);
        let key = format!("tool-{id}");
        let existing = self
            .segments
            .iter()
            .position(|segment| segment["id"] == key);
        let previous = existing.map(|index| &self.segments[index]);
        let name = crate::turns::diagnostics::text(
            if name.is_empty() {
                previous
                    .and_then(|segment| segment["text"].as_str())
                    .unwrap_or("Tool")
            } else {
                name
            },
            &self.secrets,
        );
        let private =
            crate::connectors::mailbox::is_tool(name.rsplit("__").next().unwrap_or(&name));
        let arguments = crate::turns::diagnostics::display(
            if private { &Value::Null } else { arguments },
            &self.secrets,
        );
        let result = crate::turns::diagnostics::display(
            if private { &Value::Null } else { result },
            &self.secrets,
        );
        let state = if state.is_empty() {
            previous
                .and_then(|segment| segment["state"].as_str())
                .unwrap_or("pending")
                .to_owned()
        } else {
            state.to_owned()
        };
        let terminal = matches!(
            state.as_str(),
            "completed"
                | "done"
                | "failed"
                | "declined"
                | "denied"
                | "cancelled"
                | "interrupted"
                | "error"
                | "aborted"
        );
        self.save()?;
        let index = if let Some(index) = existing {
            index
        } else {
            if self.segments.len() >= 512 {
                return Err(error(502, "Agent engine stream has too many segments."));
            }
            self.segments
                .push(json!({"id":key,"kind":"tool","text":name,"state":state,"final":0}));
            self.segments.len() - 1
        };
        {
            let guard = self.state.database.lock().map_err(|_| Failure::storage())?;
            let db = &guard.connection;
            let now = crate::data::iso(db, self.state.config.now())?;
            transaction(db, || {
                db.execute(
                    "INSERT INTO harness_steps(turn,id,name,state) VALUES(?,?,?,?)
                     ON CONFLICT(turn,id) DO UPDATE SET name=excluded.name,state=excluded.state",
                    rusqlite::params![self.turn, id, name, state],
                )?;
                db.execute(
                    "INSERT INTO turn_step_diagnostics(turn,id,started,finished,arguments,result,failed) VALUES(?,?,?,?,?,?,?)
                     ON CONFLICT(turn,id) DO UPDATE SET started=coalesce(started,excluded.started),
                     finished=coalesce(excluded.finished,finished),arguments=coalesce(excluded.arguments,arguments),
                     result=coalesce(excluded.result,result),failed=max(failed,excluded.failed)",
                    rusqlite::params![self.turn, id, Some(&now), terminal.then_some(&now), arguments, result, failed],
                )?;
                Ok(())
            })?;
        }
        self.segments[index]["text"] = json!(name);
        self.segments[index]["state"] = json!(state);
        self.dirty.insert(index);
        self.save()
    }
    /// Sends new text to open pages, and saves it when the last save is a
    /// second old. A caller that waits for more calls this now and then, so
    /// a pause in the reply still reaches pages and the database.
    pub fn flush(&mut self) -> Result<()> {
        if self.private {
            return Ok(());
        }
        if self.fresh {
            self.revision += 1;
            self.publish()?;
        }
        if (!self.dirty.is_empty() || self.pruned) && self.saved.elapsed() >= SAVE {
            self.save()?;
        }
        Ok(())
    }
    /// Saves what changed since the last save, then sends it to open pages.
    pub fn save(&mut self) -> Result<()> {
        if self.private || (self.dirty.is_empty() && !self.pruned) {
            return Ok(());
        }
        self.revision += 1;
        let guard = self.state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let now = crate::data::iso(db, self.state.config.now())?;
        transaction(db, || {
            for index in &self.dirty {
                let s = &self.segments[*index];
                // Only streaming text can end in the start of a secret; a tool
                // name arrives whole.
                let streaming = s["kind"] == "text" && s["final"] != 1;
                db.execute("INSERT INTO provider_stream_segments(call,ordinal,id,kind,text,state,final,revision,started,finished) VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(call,ordinal) DO UPDATE SET text=excluded.text,state=excluded.state,final=excluded.final,revision=excluded.revision,started=coalesce(provider_stream_segments.started,excluded.started),finished=excluded.finished",rusqlite::params![self.call,*index as i64,string(s,"id"),string(s,"kind"),redact(string(s,"text"),&self.secrets,streaming),string(s,"state"),s["final"].as_i64(),self.revision,&now,&now])?;
            }
            if self.pruned {
                db.execute(
                    "DELETE FROM provider_stream_segments WHERE call=? AND ordinal>=?",
                    rusqlite::params![self.call, self.segments.len() as i64],
                )?;
            }
            db.execute("INSERT INTO provider_streams VALUES(?,?) ON CONFLICT(call) DO UPDATE SET text=excluded.text",rusqlite::params![self.call,redact(self.current(),&self.secrets,self.segments.last().is_none_or(|s|s["final"]!=1))])?;
            Ok(())
        })?;
        drop(guard);
        self.dirty.clear();
        self.pruned = false;
        self.saved = Instant::now();
        self.publish()
    }
    /// Sends the reply as it stands to the open pages of its conversation,
    /// the same fields `data::partial` reads from the database.
    fn publish(&mut self) -> Result<()> {
        self.fresh = false;
        self.published = Instant::now();
        if self.target.is_none() {
            let guard = self.state.database.lock().map_err(|_| Failure::storage())?;
            let Some(row) = crate::data::one(&guard.connection, "SELECT CASE WHEN t.channel IS NOT NULL THEN 'channels:'||t.channel WHEN t.thread IS NOT NULL THEN 'threads:'||t.thread ELSE 'agents:'||t.agent END AS conversation,EXISTS(SELECT 1 FROM room_turns WHERE turn=t.id) AS room,coalesce((SELECT model FROM provider_calls WHERE seq=?2),'') AS model FROM turns t WHERE t.id=?1", rusqlite::params![self.turn, self.call])? else {
                return Ok(());
            };
            self.target = Some(Target {
                conversation: string(&row, "conversation").to_owned(),
                room: row["room"] == 1,
                model: string(&row, "model").to_owned(),
            });
        }
        let Some(target) = &self.target else {
            return Ok(());
        };
        let last = self.segments.last();
        let mut text = redact(
            self.current(),
            &self.secrets,
            last.is_none_or(|s| s["final"] != 1),
        );
        if target.room && crate::data::history::silence(&text)? {
            text.clear();
        }
        let segment = match last {
            Some(s) if s["kind"] == "text" => string(s, "id").to_owned(),
            _ => format!("text-{}", self.segments.len()),
        };
        self.state.events.partial(
            &target.conversation,
            &self.turn,
            crate::events::live::Partial {
                seq: self.call,
                text,
                model: target.model.clone(),
                status: "pending".to_owned(),
                segment,
                revision: self.revision,
                last: last.is_some_and(|s| s["final"] == 1),
            },
        );
        Ok(())
    }
    pub fn finish(mut self) -> Result<String> {
        if !self.join_tail {
            let text = self.current().to_owned();
            if text.trim().is_empty() {
                return Err(error(502,"Agent engine returned no complete text answer. Check workspace changes before retrying."));
            }
            if let Some(last) = self.segments.last_mut() {
                last["final"] = json!(1);
                self.dirty.insert(self.segments.len() - 1);
            }
            self.save()?;
            self.close();
            return Ok(redact(&text, &self.secrets, false));
        }
        let first_tail = self
            .segments
            .iter()
            .rposition(|s| s["kind"] != "text")
            .map(|i| i + 1)
            .unwrap_or(0)
            .max(self.pass_floor);
        let mut tail: Vec<&str> = self.segments[first_tail..]
            .iter()
            .map(|s| string(s, "text"))
            .filter(|t| !t.trim().is_empty())
            .collect();
        if tail.is_empty() {
            return Err(error(502,"Agent engine returned no complete text answer. Check workspace changes before retrying."));
        }
        tail.dedup_by(|a, b| a.trim() == b.trim());
        let text = if tail.len() == 1 {
            tail[0].to_owned()
        } else {
            tail.iter()
                .map(|part| part.trim())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        if self.segments.len() > first_tail + 1 {
            self.segments[first_tail]["text"] = json!(text);
            self.segments[first_tail]["final"] = json!(1);
            self.segments.truncate(first_tail + 1);
            self.dirty.retain(|&idx| idx < self.segments.len());
            self.dirty.insert(first_tail);
            self.pruned = true;
        } else if let Some(last) = self.segments.last_mut() {
            last["final"] = json!(1);
            self.dirty.insert(self.segments.len() - 1);
        }
        self.save()?;
        self.close();
        Ok(redact(&text, &self.secrets, false))
    }
    /// The database holds the whole reply now.
    fn close(&mut self) {
        self.closed = true;
        self.state.events.ended(&self.turn);
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.save();
            self.state.events.ended(&self.turn);
            if let Ok(db) = self.state.database.lock() {
                let _=db.connection.execute("UPDATE provider_calls SET status='failed',finished=? WHERE seq=? AND status='pending'",rusqlite::params![data::iso(&db.connection,self.state.config.now()).ok(),self.call]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        let segments = all(&db.connection, "SELECT call,ordinal,kind,text,final FROM provider_stream_segments ORDER BY call,ordinal", []).map_err(|e| e.message)?;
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
    fn a_streamed_reply_reaches_pages_as_new_text_and_is_saved_once_a_second(
    ) -> crate::db::Result<()> {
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
}
