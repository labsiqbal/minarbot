//! Keep voice requests in the same conversation and permission flow as typing.

use super::*;
use std::collections::{HashSet, VecDeque};

#[derive(Clone)]
struct Fragment {
    from_user: bool,
    start: f64,
    end: f64,
    text: String,
}

struct Work {
    delegation: String,
    turn: String,
    target: Option<String>,
    delivered: bool,
    waiting: bool,
}

#[derive(Default)]
pub(super) struct Bridge {
    fragments: Vec<Fragment>,
    events: HashSet<String>,
    delegations: HashSet<String>,
    through: f64,
    work: Vec<Work>,
    pending: VecDeque<(String, f64)>,
}

impl Bridge {
    pub(super) fn transcript(&mut self, value: &Value, agent_name: &str) -> Option<String> {
        let id = value["event_id"].as_str()?;
        if !self.events.insert(id.into()) {
            return None;
        }
        let from_user = match value["type"].as_str()? {
            "session.input_transcript.delta" => true,
            "session.output_transcript.delta" => false,
            _ => return None,
        };
        let text = value["delta"].as_str()?.to_owned();
        self.fragments.push(Fragment {
            from_user,
            start: value["start_ms"].as_f64()?,
            end: value["end_ms"].as_f64()?,
            text,
        });
        self.fragments.sort_by(|a, b| a.start.total_cmp(&b.start));
        // Keep this call's recent words. Agent history lives in Minarbot.
        if self.fragments.len() > 1000 {
            self.fragments.drain(..500);
        }
        let mut caption = self
            .fragments
            .iter()
            .rev()
            .filter(|fragment| fragment.from_user == from_user)
            .take(6)
            .collect::<Vec<_>>();
        caption.reverse();
        let speaker = if from_user { "You" } else { agent_name };
        Some(format!(
            "{speaker}: {}",
            caption.iter().map(|f| f.text.as_str()).collect::<String>()
        ))
    }

    pub(super) fn accept(&mut self, id: &str) -> bool {
        self.delegations.insert(id.into())
    }

    fn request(&mut self, offset: f64) -> Option<String> {
        let selected = self
            .fragments
            .iter()
            .filter(|fragment| fragment.end > self.through && fragment.start <= offset)
            .collect::<Vec<_>>();
        if !selected
            .iter()
            .any(|f| f.from_user && !f.text.trim().is_empty())
        {
            return None;
        }
        let through = selected
            .iter()
            .filter(|f| f.from_user)
            .map(|f| f.end)
            .fold(offset, f64::max);
        // Keep spoken feedback out of the owner's message. Only their words
        // can request work, even when the voice model speaks over the user.
        let mut text = String::new();
        let mut interrupted = false;
        for fragment in selected {
            if !fragment.from_user {
                interrupted = true;
                continue;
            }
            if interrupted && !text.is_empty() {
                text.push('\n');
            }
            interrupted = false;
            text.push_str(&fragment.text);
        }
        self.through = through;
        Some(text.trim().to_owned())
    }
}

pub(super) fn dispatch(session: &Rc<Session>, delegation: String, offset: f64) {
    if session.closed.get() || session.closing.get() {
        return;
    }
    let chat = session.chat;
    if chat.busy.get_untracked() {
        if session.bridge.borrow().pending.len() >= 8 {
            session.append(
                "session.commentary.append",
                Some(&delegation),
                "Please wait for the pending requests before adding more work.",
            );
        } else {
            session
                .bridge
                .borrow_mut()
                .pending
                .push_back((delegation, offset));
        }
        return;
    }
    let Some(text) = session.bridge.borrow_mut().request(offset) else {
        session.append(
            "session.commentary.append",
            Some(&delegation),
            "The request was not transcribed yet. Please repeat it.",
        );
        return;
    };
    if chat.locked() || !chat.can_send() || saved(&chat.key("voice-request")).is_some() {
        session.append("session.commentary.append", Some(&delegation),
            "This request was not sent. Please resolve the pending message in Minarbot and try again.");
        return;
    }
    let Some(id) = uuid() else {
        session.fail("Voice request could not be created.");
        return;
    };
    // A correction can join the active voice turn through its normal steer path.
    let target = chat
        .target()
        .filter(|target| target.capabilities.steer)
        .filter(|target| {
            session.bridge.borrow().work.iter().any(|work| {
                !work.delivered
                    && (work.turn == target.id
                        || work.target.as_deref() == Some(target.id.as_str()))
            })
        })
        .map(|target| target.id);
    let command = Command {
        id: id.clone(),
        text,
        files: None,
        recipient: None,
        automatic: None,
        dispatch_mode: target.as_ref().map(|_| "steer".into()),
        target_turn: target.clone(),
        html_context: None,
    };
    if !command.valid(false) {
        session.fail("Voice request is too long. Please make a shorter request.");
        return;
    }
    let Ok(raw) = serde_json::to_string(&command) else {
        return;
    };
    let key = chat.key("voice-request");
    if !save(&key, &raw) {
        session
            .fail("Voice request could not be saved. Enable browser storage before trying again.");
        return;
    }
    session.recovery.set(true);
    if let Some(target) = target.as_deref() {
        for work in &mut session.bridge.borrow_mut().work {
            if work.turn == target || work.target.as_deref() == Some(target) {
                work.delivered = true;
            }
        }
    }
    session.bridge.borrow_mut().work.push(Work {
        delegation: delegation.clone(),
        turn: id.clone(),
        target,
        delivered: false,
        waiting: false,
    });
    session.append(
        "session.thinking.append",
        Some(&delegation),
        "Work is in progress in this chat. Wait for the result.",
    );
    let weak = Rc::downgrade(session);
    chat.busy.set(true);
    leptos::task::spawn_local(async move {
        let result = post::<Value>(&format!("{}/turns", chat.base()), &raw).await;
        chat.busy.try_set(false);
        match result {
            Ok(_) => {
                let _ = remove(&key);
            }
            Err(ref error) if error.definitive => {
                let _ = remove(&key);
            }
            _ => {}
        }
        if let Some(session) = weak.upgrade() {
            session.recovery.try_set(saved(&key).is_some());
            if let Err(error) = result {
                if !session.closed.get() {
                    session.fail(&error.message);
                }
            }
        }
        if !chat.refresh.is_disposed() {
            chat.refresh();
        }
    });
}

pub(super) fn pump(session: &Rc<Session>) {
    if session.closed.get() || session.closing.get() || session.chat.busy.get_untracked() {
        return;
    }
    let pending = session.bridge.borrow_mut().pending.pop_front();
    if let Some((delegation, offset)) = pending {
        dispatch(session, delegation, offset);
    }
}

pub(super) fn replies(session: &Session, rows: &[Turn]) {
    if !session.ready.get() || session.closed.get() || session.closing.get() {
        return;
    }
    for work in session
        .bridge
        .borrow_mut()
        .work
        .iter_mut()
        .filter(|w| !w.delivered)
    {
        let Some(turn) = rows.iter().find(|row| row.id == work.turn) else {
            continue;
        };
        let turn = if turn.delivered_steer() {
            let Some(target) = rows
                .iter()
                .find(|row| Some(&row.id) == work.target.as_ref())
            else {
                continue;
            };
            target
        } else {
            turn
        };
        if turn.needs_you() && !work.waiting {
            work.waiting = true;
            session.append(
                "session.commentary.append",
                Some(&work.delegation),
                "I need your input. Open our chat in Minarbot to answer or review the request.",
            );
        }
        if turn.active() {
            continue;
        }
        work.delivered = true;
        if turn.status == "done" {
            if let Some(reply) = turn.reply.as_deref().filter(|r| !r.trim().is_empty()) {
                session.append(
                    "session.commentary.append",
                    Some(&work.delegation),
                    &spoken_reply(reply),
                );
            } else {
                session.append(
                    "session.commentary.append",
                    Some(&work.delegation),
                    "I’ve finished. You can see the result in our chat.",
                );
            }
        } else {
            session.append(
                "session.commentary.append",
                Some(&work.delegation),
                "I couldn’t finish this request. Check our chat in Minarbot for details.",
            );
        }
    }
}

/// A short excerpt stays within the Live append limit even for multilingual
/// text. Full answers, code and artifacts remain available in the conversation.
fn spoken_reply(reply: &str) -> String {
    let plain = pulldown_cmark::Parser::new(reply)
        .filter_map(|event| match event {
            pulldown_cmark::Event::Text(text) | pulldown_cmark::Event::Code(text) => {
                Some(text.into_string())
            }
            pulldown_cmark::Event::SoftBreak
            | pulldown_cmark::Event::HardBreak
            | pulldown_cmark::Event::End(_) => Some(" ".into()),
            _ => None,
        })
        .collect::<String>();
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if plain.len() <= 430 {
        return plain;
    }
    let mut end = 330;
    while !plain.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(boundary) = plain[..end]
        .rfind(char::is_whitespace)
        .filter(|i| *i > end / 2)
    {
        end = boundary;
    }
    format!(
        "{}… Read the full reply in Minarbot.",
        plain[..end].trim_end()
    )
}

pub(super) fn retry(chat: Chat, recovery: RwSignal<bool>) {
    if chat.locked() || !chat.can_send() {
        return;
    }
    let key = chat.key("voice-request");
    let Some(raw) = saved(&key) else {
        recovery.set(false);
        return;
    };
    if protocol::restore(&raw, false).is_none() {
        chat.error.set("Voice request recovery could not be read. Check conversation history before clearing browser storage.".into());
        return;
    }
    chat.busy.set(true);
    leptos::task::spawn_local(async move {
        let result = post::<Value>(&format!("{}/turns", chat.base()), &raw).await;
        if result.is_ok() || result.as_ref().is_err_and(|error| error.definitive) {
            let _ = remove(&key);
        }
        recovery.try_set(saved(&key).is_some());
        chat.busy.try_set(false);
        if let Err(error) = result {
            chat.error.try_set(error.message);
        }
        if !chat.refresh.is_disposed() {
            chat.refresh();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_reply_is_bounded_and_keeps_word_boundaries() -> Result<(), String> {
        assert_eq!(spoken_reply("**Done.**"), "Done.");
        let reply = spoken_reply(&"The agent completed this task. ".repeat(1000));
        assert!(reply.len() < 500);
        assert!(reply.ends_with("Read the full reply in Minarbot."));
        let multilingual = spoken_reply(&"確認しました。".repeat(1000));
        assert!(multilingual.len() < 500);
        Ok(())
    }

    #[test]
    fn delegation_uses_timestamps_and_preserves_transcript_spacing() -> Result<(), String> {
        let mut bridge = Bridge::default();
        for (id, start, end, delta) in [
            ("a", 100, 200, "Please"),
            ("b", 200, 300, " check"),
            ("c", 500, 600, "and tomorrow"),
        ] {
            bridge.transcript(&json!({"type":"session.input_transcript.delta","event_id":id,"start_ms":start,"end_ms":end,"delta":delta}), "Vulp");
        }
        let caption = bridge.transcript(&json!({"type":"session.output_transcript.delta","event_id":"reply","start_ms":300,"end_ms":650,"delta":"Looking now."}), "Vulp");
        assert_eq!(caption.as_deref(), Some("Vulp: Looking now."));
        let first = bridge.request(350.0).ok_or("Missing transcript")?;
        assert_eq!(first, "Please check");
        let second = bridge.request(700.0).ok_or("Missing later transcript")?;
        assert!(second.contains("and tomorrow"));
        assert!(!second.contains("Please"));
        assert!(bridge.request(700.0).is_none());
        assert!(bridge.accept("delegation"));
        assert!(!bridge.accept("delegation"));
        Ok(())
    }
}
