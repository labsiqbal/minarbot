//! The text of streaming replies, kept in memory while they stream and sent
//! to open conversations as it grows: each frame carries only the new text
//! and where it starts. `harness::snapshot` publishes it and saves it about
//! once a second.

use serde_json::{json, Value};
use std::collections::HashMap;

/// A streaming reply as a conversation page shows it, the same fields
/// `data::partial` reads from the database.
#[derive(Clone, Debug, PartialEq)]
pub struct Partial {
    /// The provider call that streams it.
    pub seq: i64,
    pub text: String,
    pub model: String,
    pub status: String,
    /// The text segment it streams into.
    pub segment: String,
    /// Grows with every change, also across saves.
    pub revision: i64,
    pub last: bool,
}

impl Partial {
    pub fn json(&self) -> Value {
        json!({"seq":self.seq,"text":self.text,"model":self.model,"status":self.status,"segment":self.segment,"revision":self.revision,"final":self.last})
    }
}

/// What changed in one turn's streaming reply.
#[derive(Debug, PartialEq)]
pub struct Frame {
    /// The conversation it shows in, as `data::changes` names it.
    pub conversation: String,
    pub turn: String,
    pub partial: Partial,
    /// When the text extends the last frame's: where the new text starts,
    /// in bytes. Otherwise the frame carries the whole text.
    pub at: Option<usize>,
}

impl Frame {
    /// The frame as a server-sent event. A whole text is a plain message,
    /// which every client version reads; new text is a `delta` event.
    pub fn event(&self) -> String {
        match self.at {
            Some(at) => format!(
                "event: delta\ndata: {}\n\n",
                json!({"id":self.turn,"seq":self.partial.seq,"segment":self.partial.segment,"revision":self.partial.revision,"final":self.partial.last,"at":at,"text":self.partial.text.get(at..).unwrap_or_default()})
            ),
            None => snapshot(&self.turn, &self.partial.json()),
        }
    }
}

/// A turn's whole streaming reply as a server-sent event.
pub fn snapshot(turn: &str, partial: &Value) -> String {
    format!("data: {}\n\n", json!({"id":turn,"partial":partial}))
}

/// The replies streaming now, by turn, with their conversation.
#[derive(Default)]
pub struct Live {
    turns: crate::sync::Mutex<HashMap<String, (String, Partial)>>,
}

impl Live {
    /// Notes the reply's new state and returns the frame that tells open
    /// pages, or `None` when nothing they show changed.
    pub fn update(&self, conversation: &str, turn: &str, partial: Partial) -> Option<Frame> {
        let mut turns = self.turns.lock();
        let previous = turns.get(turn).map(|(_, previous)| previous);
        if previous.is_some_and(|previous| {
            Partial {
                revision: partial.revision,
                ..previous.clone()
            } == partial
        }) {
            return None;
        }
        let at = previous
            .filter(|previous| {
                previous.seq == partial.seq
                    && previous.segment == partial.segment
                    && previous.model == partial.model
                    && previous.status == partial.status
                    && previous.revision < partial.revision
                    && partial.text.starts_with(&previous.text)
            })
            .map(|previous| previous.text.len());
        turns.insert(turn.to_owned(), (conversation.to_owned(), partial.clone()));
        Some(Frame {
            conversation: conversation.to_owned(),
            turn: turn.to_owned(),
            partial,
            at,
        })
    }

    /// Forgets a reply that stopped streaming: the database holds it now.
    pub fn end(&self, turn: &str) {
        self.turns.lock().remove(turn);
    }

    /// The reply of `turn`, if it streams now.
    pub fn of(&self, turn: &str) -> Option<Partial> {
        self.turns
            .lock()
            .get(turn)
            .map(|(_, partial)| partial.clone())
    }

    /// Whole-text frames of the replies streaming in a conversation.
    pub fn snapshots(&self, conversation: &str) -> Vec<String> {
        self.turns
            .lock()
            .iter()
            .filter(|(_, (of, _))| of == conversation)
            .map(|(turn, (_, partial))| snapshot(turn, &partial.json()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn partial(text: &str, revision: i64) -> Partial {
        Partial {
            seq: 1,
            text: text.to_owned(),
            model: "m".to_owned(),
            status: "pending".to_owned(),
            segment: "text-0".to_owned(),
            revision,
            last: false,
        }
    }

    fn data(event: &str) -> Result<Value, serde_json::Error> {
        let line = event
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap_or_default();
        serde_json::from_str(line)
    }

    #[test]
    fn a_growing_reply_sends_only_its_new_text() -> Result<(), Box<dyn std::error::Error>> {
        let live = Live::default();
        let first = live
            .update("threads:t", "turn", partial("Hel", 1))
            .ok_or("no frame")?;
        // The first frame a reply sends is whole.
        assert_eq!(data(&first.event())?["partial"]["text"], "Hel");
        let next = live
            .update("threads:t", "turn", partial("Hello wörld", 2))
            .ok_or("no frame")?;
        let event = next.event();
        assert!(event.starts_with("event: delta\n"), "{event}");
        assert_eq!(
            data(&event)?,
            json!({"id":"turn","seq":1,"segment":"text-0","revision":2,"final":false,"at":3,"text":"lo wörld"})
        );
        // Nothing new: no frame.
        assert_eq!(
            live.update("threads:t", "turn", partial("Hello wörld", 3)),
            None
        );
        // Text that does not extend the last (a replaced or redacted tail,
        // another segment) is sent whole.
        let replaced = live
            .update("threads:t", "turn", partial("Bye", 4))
            .ok_or("no frame")?;
        assert_eq!(replaced.at, None);
        assert_eq!(data(&replaced.event())?["partial"]["text"], "Bye");
        let segment = live
            .update(
                "threads:t",
                "turn",
                Partial {
                    segment: "text-2".to_owned(),
                    ..partial("Bye now", 5)
                },
            )
            .ok_or("no frame")?;
        assert_eq!(segment.at, None);
        assert_eq!(live.snapshots("threads:t").len(), 1);
        assert_eq!(live.snapshots("threads:other").len(), 0);
        live.end("turn");
        assert_eq!(live.of("turn"), None);
        Ok(())
    }
}
