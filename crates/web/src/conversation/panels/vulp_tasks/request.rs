//! A waiting request, answered with the conversation's own cards at the
//! conversation's own address. Private values and computer steps stay there:
//! the card only leads to them.

use super::*;

/// The chat an answer belongs to, for its address and saved drafts.
fn asking_chat(chat: Chat, request: &Request) -> Chat {
    let config = chat.config.with_value(|config| ConversationConfig {
        base: request.base.clone(),
        scope: request.scope.clone(),
        channel: request.scope.starts_with("channel:"),
        agent: None,
        thread: None,
        room: None,
        archived: false,
        ..config.clone()
    });
    Chat {
        config: StoredValue::new(config),
        ..chat
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Question,
    App,
    Harness,
    Form,
}

/// The turn's open requests that can be answered here, by a key that changes
/// with the request's revision.
fn open_cards(turn: &Turn) -> Vec<(String, Kind, Value)> {
    let approvals = |cards: &[Value], app: bool| {
        cards
            .iter()
            .filter(|card| card["state"] == "approval")
            .filter_map(|card| {
                let kind = match card["kind"].as_str() {
                    _ if app => Kind::App,
                    Some("secret") => return None,
                    Some("form" | "surface") => Kind::Form,
                    _ => Kind::Harness,
                };
                Some((kind, card.clone()))
            })
            .collect::<Vec<_>>()
    };
    let questions = turn
        .questions
        .iter()
        .filter(|card| card["answer"].is_null())
        .map(|card| (Kind::Question, card.clone()));
    questions
        .chain(approvals(&turn.approvals, true))
        .chain(approvals(&turn.harness_approvals, false))
        .filter_map(|(kind, card)| {
            let id = card["id"].as_str().filter(|id| !id.is_empty())?;
            Some((format!("{kind:?}:{id}:{}", card["revision"]), kind, card))
        })
        .collect()
}

/// Whether the turn also waits for something only its thread can take.
fn answered_in_thread(turn: &Turn) -> Option<&'static str> {
    if turn
        .harness_approvals
        .iter()
        .any(|card| card["state"] == "approval" && card["kind"] == "secret")
    {
        Some("Asks for a private value. Enter it in the thread.")
    } else if turn.computer_wait.is_some() {
        Some("Needs you on its computer. Continue in the thread.")
    } else {
        None
    }
}

pub(super) fn request(tasks: Tasks, card: Memo<Card>, turn: String) -> impl IntoView {
    let id = StoredValue::new(turn);
    let request = Memo::new(move |previous: Option<&Request>| {
        card.with(|card| {
            let mut requests = card.requests.iter();
            requests
                .find(|r| id.with_value(|id| r.turn == *id))
                .cloned()
        })
        .or_else(|| previous.cloned())
        .unwrap_or_default()
    });
    let first = request.get_untracked();
    let chat = asking_chat(tasks.chat, &first);
    let path = StoredValue::new(format!("{}/turns/{}", first.base, first.turn));
    let row = RwSignal::new(Turn {
        id: first.turn.clone(),
        ..Turn::default()
    });
    let loaded = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let retry = RwSignal::new(0_u32);
    let latest = StoredValue::new(0_u32);
    Effect::new(move |_| {
        retry.track();
        let endpoint = request.with(|r| format!("{}/turns?focus={}", r.base, r.focus));
        latest.update_value(|read| *read = read.wrapping_add(1));
        let read = latest.get_value();
        leptos::task::spawn_local(async move {
            let rows = get::<Vec<Turn>>(&endpoint).await;
            if latest.try_get_value() != Some(read) {
                return;
            }
            match rows {
                Ok(rows) => {
                    let found = rows.into_iter().find(|t| id.with_value(|id| t.id == *id));
                    error.set(
                        found
                            .is_none()
                            .then(|| "This request was not found.".into()),
                    );
                    if let Some(turn) = found {
                        row.set(turn);
                        loaded.set(true);
                    }
                }
                Err(reason) => error.set(Some(reason.message)),
            }
        });
    });
    let cards = Memo::new(move |_| row.with(open_cards));
    let elsewhere = Memo::new(move |_| row.with(answered_in_thread));
    view! {
        <div class="vulp-task__request">
            {move || error.get().map(|error| files::retry(error, retry))}
            <Show when=move || !loaded.get() && error.with(Option::is_none)>
                <p class="vulp-task__meta" role="status">"Loading request..."</p>
            </Show>
            <For each=move || cards.get() key=|(key, _, _)| key.clone() children=move |(_, kind, value)| {
                let path = path.get_value();
                match kind {
                    Kind::Question => input::question(chat, row, path, value).into_any(),
                    Kind::App => input::approval(chat, row, path, value, false).into_any(),
                    Kind::Harness => input::approval(chat, row, path, value, true).into_any(),
                    Kind::Form => cards::input(chat, row, path, value).into_any(),
                }
            } />
            {move || elsewhere.get().map(|reason| view! {
                <p class="vulp-task__text">{reason}</p>
                <a class="k-btn k-btn--sm k-btn--primary" href=move || request.with(|r| r.url.clone())>"Open thread"</a>
            })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kinds(turn: &Turn) -> Vec<Kind> {
        open_cards(turn).iter().map(|(_, kind, _)| *kind).collect()
    }

    #[test]
    fn only_open_requests_that_are_safe_here_are_answered_here() {
        let turn = Turn {
            questions: vec![
                json!({"id": "q1", "answer": null}),
                json!({"id": "q2", "answer": "Blue"}),
            ],
            approvals: vec![json!({"id": "a1", "state": "approval"})],
            harness_approvals: vec![
                json!({"id": "h1", "state": "approval", "kind": "command", "revision": 1}),
                json!({"id": "h2", "state": "done", "kind": "command"}),
                json!({"id": "h3", "state": "approval", "kind": "form"}),
                json!({"id": "h4", "state": "approval", "kind": "secret"}),
            ],
            ..Turn::default()
        };
        assert_eq!(
            kinds(&turn),
            [Kind::Question, Kind::App, Kind::Harness, Kind::Form]
        );
        assert!(answered_in_thread(&turn).is_some_and(|text| text.contains("private value")));
    }

    #[test]
    fn a_private_value_is_never_shown_as_a_card() {
        let mut turn = Turn {
            harness_approvals: vec![json!({"id": "h", "state": "approval", "kind": "secret"})],
            ..Turn::default()
        };
        assert!(kinds(&turn).is_empty() && answered_in_thread(&turn).is_some());
        turn.harness_approvals = vec![json!({"id": "h", "state": "done", "kind": "secret"})];
        assert!(answered_in_thread(&turn).is_none());
    }
}
