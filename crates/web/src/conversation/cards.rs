//! Native reply cards: components, and the forms and A2UI surfaces that
//! wait for the user.

mod private;
pub(super) use private::private_input;

use super::*;
use serde_json::json;

pub(super) fn input(chat: Chat, row: RwSignal<Turn>, path: String, card: Value) -> impl IntoView {
    let id = card["id"].as_str().unwrap_or_default();
    let card_id = row.with_untracked(|turn| format!("harness:{}:{id}", turn.id));
    let path = format!("{path}/harness-approvals/{id}");
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let open = card["state"] == "approval";
    let revision = card["revision"].as_u64().unwrap_or_default();
    let surface = card["kind"] == "surface";
    let result = match (card["state"].as_str(), card["decision"].as_str(), surface) {
        (Some("expired"), ..) => "Expired",
        (_, Some("deny"), true) => "Dismissed",
        (_, Some("deny"), false) => "Form skipped",
        (_, _, true) => "Sent",
        _ => "Form submitted",
    };
    let body = if surface {
        let archived = move || chat.config.with_value(|c| c.archived);
        let live = Signal::derive(move || open && !busy.get() && !archived());
        let send = path.clone();
        let press = Callback::new(move |mut body: Value| {
            body["decision"] = json!("allow");
            body["revision"] = json!(revision);
            controls::mutate(send.clone(), body, busy, error);
        });
        view! {
            {crate::surface::view(&card["input"]["surface"], Some(press), live)}
            <p class="component-detail" role="status" hidden=open>{result}</p>
            <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
            <div class="k-row-actions a2ui-footer" hidden=!open>
                <button type="button" class="k-btn k-btn--sm k-btn--ghost" disabled=move || busy.get() || archived()
                    on:click=move |_| controls::mutate(path.clone(), json!({"decision": "deny", "revision": revision}), busy, error)>"Dismiss"</button>
            </div>
        }
        .into_any()
    } else {
        panels::form_reply(
            chat,
            card["input"].clone(),
            path,
            revision,
            open,
            result.to_owned(),
            (busy, error),
        )
        .into_any()
    };
    view! {
        <div class="turn-request" id=card_id tabindex="-1">
            <div class="bs-root k-card component-reply"><section class="component-node" class:is-surface=surface>{body}</section></div>
        </div>
    }
}

pub(super) fn component(chat: Chat, value: Value) -> impl IntoView {
    if value["surface"].is_object() {
        return view! { <div class="bs-root k-card component-reply"><section class="component-node is-surface">
            {crate::surface::view(&value["surface"], None, Signal::stored(false))}
        </section></div> }
        .into_any();
    }
    let Ok(reply) = serde_json::from_value::<panels::ComponentReply>(value) else {
        return view! { <span /> }.into_any();
    };
    view! {
        <div class="bs-root k-card component-reply">
            {reply.tree.children.into_iter().map(|node| {
                let title = node.title.clone();
                let data = reply.data.get(&node.data).cloned().unwrap_or_default();
                view! {
                    <section class="component-node">
                        {(!matches!(node.kind.as_str(), "form" | "table")).then(|| view! { <h3 class="k-section__title">{title.clone()}</h3> })}
                        {if node.kind == "mermaid" {
                            reply.frame.clone().map(|frame| frames::rich_frame(chat, frame, false)).into_any()
                        } else { panels::component_data(node.kind, node.title, data) }}
                    </section>
                }
            }).collect_view()}
        </div>
    }
    .into_any()
}
