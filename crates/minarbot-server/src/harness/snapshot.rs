use super::*;
use crate::data::transaction;
use std::collections::{BTreeSet, HashSet};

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

/// The most stream segments one engine call keeps. Each tool call and each
/// text block of a call is a segment; a long task has thousands. When a new
/// one would pass this count, the oldest are folded (see [`Snapshot::fold`]),
/// so memory, the stored stream and every reading of it stay bounded.
pub const SEGMENTS: usize = 512;
/// The newest segments a fold leaves as they are.
const KEEP: usize = SEGMENTS / 2;

/// A provider call's reply as it streams: open pages get each change from
/// memory (`events::live`), and the database gets it about once a second and
/// whenever a tool step starts, ends or the reply finishes.
pub struct Snapshot {
    state: AppState,
    call: i64,
    turn: String,
    /// The segments in order. Each has an `ordinal`, its row in
    /// `provider_stream_segments`; folding leaves gaps but never moves one.
    segments: Vec<Value>,
    /// Segments not saved yet.
    dirty: BTreeSet<usize>,
    /// Text not sent to open pages yet.
    fresh: bool,
    /// Ordinals whose rows the next flush deletes.
    removed: Vec<i64>,
    next_ordinal: i64,
    /// Identities of segments folded away, whose later updates change only
    /// the step record.
    folded: HashSet<String>,
    revision: i64,
    saved: Instant,
    published: Instant,
    target: Option<Target>,
    secrets: Vec<String>,
    closed: bool,
    private: bool,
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
            removed: Vec::new(),
            next_ordinal: 0,
            folded: HashSet::new(),
            revision: 0,
            saved: Instant::now() - SAVE,
            published: Instant::now() - PUBLISH,
            target: None,
            secrets,
            closed: false,
            private: false,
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
    /// Drops the unverified trailing text segment(s) produced before a
    /// verification reminder so the conversation shows only one final answer
    /// after the check completes.
    pub fn discard_unverified_reply(&mut self) -> Result<()> {
        let tail = self.tail();
        if tail < self.segments.len() {
            for segment in self.segments.drain(tail..) {
                self.removed
                    .push(segment["ordinal"].as_i64().unwrap_or_default());
            }
            self.dirty.retain(|&idx| idx < self.segments.len());
            self.fresh = false;
            self.save()?;
        }
        self.pass_floor = self.segments.len();
        Ok(())
    }
    pub fn current(&self) -> &str {
        self.segments
            .last()
            .filter(|s| s["kind"] == "text")
            .map(|s| string(s, "text"))
            .unwrap_or("")
    }
    /// Where the joined answer of [`Snapshot::finish`] starts: after the last
    /// tool call, and never before the current pass.
    fn tail(&self) -> usize {
        self.segments
            .iter()
            .rposition(|s| s["kind"] != "text")
            .map(|i| i + 1)
            .unwrap_or(0)
            .max(self.pass_floor)
    }
    /// Appends `segment` with the next ordinal, folding first when the call
    /// already holds [`SEGMENTS`].
    fn push(&mut self, mut segment: Value) -> Result<usize> {
        if self.segments.len() >= SEGMENTS {
            self.fold()?;
        }
        segment["ordinal"] = json!(self.next_ordinal);
        self.next_ordinal += 1;
        self.segments.push(segment);
        Ok(self.segments.len() - 1)
    }
    /// Folds the oldest segments, up to the newest [`KEEP`] and never into the
    /// answer's tail, into at most two: their text blocks joined into one, in
    /// the place of the first, then their last tool call. The steps themselves stay in
    /// `harness_steps`; the client shows a step without a segment of its own
    /// just before the next one that has one, so a folded run keeps its place.
    fn fold(&mut self) -> Result<()> {
        let end = (self.segments.len() - KEEP).min(if self.join_tail {
            self.tail()
        } else {
            self.segments.len() - 1
        });
        if end < 3 {
            return Ok(());
        }
        // Dirty indexes are about to move.
        self.save()?;
        let region: Vec<Value> = self.segments.drain(..end).collect();
        let texts: Vec<&Value> = region
            .iter()
            .filter(|s| s["kind"] == "text" && !string(s, "text").trim().is_empty())
            .collect();
        let mut kept = Vec::new();
        if let Some(first) = texts.first() {
            // The joined text is no engine message any more, so a late update
            // to the first one must not replace it.
            let mut merged = (*first).clone();
            merged["id"] = json!(format!("folded-text-{}", first["ordinal"]));
            merged["text"] = json!(texts
                .iter()
                .map(|s| string(s, "text").trim())
                .collect::<Vec<_>>()
                .join("\n\n"));
            kept.push(merged);
        }
        if let Some(tool) = region.iter().rfind(|s| s["kind"] == "tool") {
            kept.push(tool.clone());
        }
        kept.sort_by_key(|s| s["ordinal"].as_i64());
        for segment in &region {
            if !kept.iter().any(|k| k["id"] == segment["id"]) {
                self.folded.insert(string(segment, "id").to_owned());
            }
            if !kept.iter().any(|k| k["ordinal"] == segment["ordinal"]) {
                self.removed
                    .push(segment["ordinal"].as_i64().unwrap_or_default());
            }
        }
        let count = kept.len();
        self.segments.splice(0..0, kept);
        // Only the joined text changed; the kept tool call is as stored.
        if let Some(index) = self.segments[..count]
            .iter()
            .position(|s| s["kind"] == "text")
        {
            self.dirty.insert(index);
        }
        self.pass_floor = if self.pass_floor >= end {
            self.pass_floor - end + count
        } else {
            self.pass_floor.min(count)
        };
        Ok(())
    }
    pub fn text(&mut self, value: &str, id: Option<&str>, replace: bool) -> Result<()> {
        if id.is_some_and(|id| id.len() > 300) {
            return Err(error(502, "Invalid harness text identity."));
        }
        if id.is_some_and(|id| self.folded.contains(id)) {
            return Ok(());
        }
        let index = if let Some(index) =
            id.and_then(|id| self.segments.iter().position(|s| s["id"] == id))
        {
            if self.segments[index]["kind"] != "text" {
                return Err(error(502, "Invalid harness text identity."));
            }
            index
        } else if id.is_none()
            && self.segments.last().is_some_and(|s| {
                s["kind"] == "text" && string(s, "id") == format!("text-{}", s["ordinal"])
            })
        {
            self.segments.len() - 1
        } else {
            let id = id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("text-{}", self.next_ordinal));
            self.push(json!({"id":id,"kind":"text","text":"","state":"","final":0}))?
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
    /// The recorded name and state of a step whose segment was folded away.
    fn folded_step(&self, id: &str) -> Result<Value> {
        let guard = self.state.database.lock().map_err(|_| Failure::storage())?;
        Ok(crate::data::one(
            &guard.connection,
            "SELECT name AS text,state FROM harness_steps WHERE turn=? AND id=?",
            [&self.turn, id],
        )?
        .unwrap_or(Value::Null))
    }
    pub fn tool(
        &mut self,
        id: &str,
        name: &str,
        state: &str,
        arguments: &Value,
        result: &Value,
    ) -> Result<()> {
        self.tool_with_kind(id, name, None, state, arguments, result)
    }
    pub fn tool_with_kind(
        &mut self,
        id: &str,
        name: &str,
        kind: Option<&str>,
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
        let folded = existing.is_none() && self.folded.contains(&key);
        let recorded = if folded {
            self.folded_step(id)?
        } else {
            Value::Null
        };
        let previous = existing
            .map(|index| &self.segments[index])
            .or(folded.then_some(&recorded));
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
                | "blocked"
                | "cancelled"
                | "interrupted"
                | "error"
                | "aborted"
        );
        self.save()?;
        let index = match existing {
            Some(index) => Some(index),
            None if folded => None,
            None => Some(
                self.push(json!({"id":key,"kind":"tool","text":name,"state":state,"final":0}))?,
            ),
        };
        {
            let guard = self.state.database.lock().map_err(|_| Failure::storage())?;
            let db = &guard.connection;
            let now = crate::data::iso(db, self.state.config.now())?;
            let kind = kind.map(str::trim).filter(|k| !k.is_empty());
            transaction(db, || {
                db.execute(
                    "INSERT INTO harness_steps(turn,id,name,state,kind) VALUES(?,?,?,?,?)
                     ON CONFLICT(turn,id) DO UPDATE SET name=excluded.name,state=excluded.state,kind=coalesce(excluded.kind,kind)",
                    rusqlite::params![self.turn, id, name, state, kind],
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
        let Some(index) = index else {
            // A folded step has no segment: saving its record above already
            // told open pages that the turn changed.
            return Ok(());
        };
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
        if (!self.dirty.is_empty() || !self.removed.is_empty()) && self.saved.elapsed() >= SAVE {
            self.save()?;
        }
        Ok(())
    }
    /// Saves what changed since the last save, then sends it to open pages.
    pub fn save(&mut self) -> Result<()> {
        if self.private || (self.dirty.is_empty() && self.removed.is_empty()) {
            return Ok(());
        }
        self.revision += 1;
        let guard = self.state.database.lock().map_err(|_| Failure::storage())?;
        let db = &guard.connection;
        let now = crate::data::iso(db, self.state.config.now())?;
        transaction(db, || {
            for ordinal in &self.removed {
                db.execute(
                    "DELETE FROM provider_stream_segments WHERE call=? AND ordinal=?",
                    rusqlite::params![self.call, ordinal],
                )?;
            }
            for index in &self.dirty {
                let s = &self.segments[*index];
                // Only streaming text can end in the start of a secret; a tool
                // name arrives whole.
                let streaming = s["kind"] == "text" && s["final"] != 1;
                db.execute("INSERT INTO provider_stream_segments(call,ordinal,id,kind,text,state,final,revision,started,finished) VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(call,ordinal) DO UPDATE SET id=excluded.id,text=excluded.text,state=excluded.state,final=excluded.final,revision=excluded.revision,started=coalesce(provider_stream_segments.started,excluded.started),finished=excluded.finished",rusqlite::params![self.call,s["ordinal"].as_i64(),string(s,"id"),string(s,"kind"),redact(string(s,"text"),&self.secrets,streaming),string(s,"state"),s["final"].as_i64(),self.revision,&now,&now])?;
            }
            db.execute("INSERT INTO provider_streams VALUES(?,?) ON CONFLICT(call) DO UPDATE SET text=excluded.text",rusqlite::params![self.call,redact(self.current(),&self.secrets,self.segments.last().is_none_or(|s|s["final"]!=1))])?;
            Ok(())
        })?;
        drop(guard);
        self.dirty.clear();
        self.removed.clear();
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
            _ => format!("text-{}", self.next_ordinal),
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
        let first_tail = self.tail();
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
            for segment in self.segments.drain(first_tail + 1..) {
                self.removed
                    .push(segment["ordinal"].as_i64().unwrap_or_default());
            }
            self.dirty.retain(|&idx| idx < self.segments.len());
            self.dirty.insert(first_tail);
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
mod tests;
