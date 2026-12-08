use crate::conversation::*;

pub(super) fn exchanges(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    let exchanges = Memo::new(move |_| {
        row.with(|turn| {
            let mut values = turn.exchanges.clone();
            for reply in &turn.received {
                if !values.iter().any(|value| value["id"] == reply["id"]) {
                    values.push(reply.clone());
                }
            }
            values
        })
    });
    let chevron = use_context::<Icons>().unwrap_or_default().next;
    view! {
        <section class="inline-delegation" aria-label="Agent delegations" hidden=move || exchanges.with(Vec::is_empty)>
            {move || {
                let chevron = chevron.clone();
                exchanges.get().into_iter().map(move |value| {
                    let name = value["name"].as_str().unwrap_or("Agent").to_owned();
                    let error = value["error"].as_str().filter(|s| !s.is_empty());
                    let reply = value["reply"].as_str().filter(|s| !s.is_empty());
                    let text = reply.or(error).unwrap_or_default().to_owned();
                    let needs_you = value["needsYou"].as_bool().unwrap_or(false)
                        || value["needs_you"].as_bool().unwrap_or(false)
                        || value["needs_you"].as_u64().is_some_and(|n| n > 0);
                    let status = value["status"].as_str().unwrap_or_default();
                    let (badge_label, badge_tone, working) = if needs_you {
                        ("Needs approval", "is-warn", false)
                    } else {
                        match status {
                            "done" | "completed" | "succeeded" => ("Done", "is-success", false),
                            "failed" | "error" => ("Failed", "is-danger", false),
                            "running" | "queued" | "waiting" => ("Working", "is-info", true),
                            "cancelled" | "interrupted" | "uncertain" => ("Stopped", "is-neutral", false),
                            _ if error.is_some() => ("Failed", "is-danger", false),
                            _ if !text.is_empty() => ("Done", "is-success", false),
                            _ => ("Working", "is-info", true),
                        }
                    };
                    let href = value["deliveryAgent"]
                        .as_str()
                        .or_else(|| value["agent"].as_str())
                        .zip(
                            value["deliveryThread"]
                                .as_str()
                                .or_else(|| value["thread"].as_str()),
                        )
                        .filter(|(agent, thread)| protocol::id(agent) && protocol::id(thread))
                        .map(|(agent, thread)| chat.page(&format!("/agents/{agent}/conversations/{thread}")));
                    let header_href = href.clone();
                    view! {
                        <details class="inline-delegation__exchange" open=needs_you>
                            <summary class="inline-delegation__summary">
                                <span class="appearance-icon inline-delegation__chev" inner_html=chevron.clone()></span>
                                <span class="inline-delegation__name">{name}</span>
                                <span class=format!("k-badge {badge_tone}")>{badge_label}</span>
                                {header_href.map(|href| view! {
                                    <a class="k-link inline-delegation__open" href=href
                                        on:click=move |ev: web_sys::MouseEvent| ev.stop_propagation()>"Open"</a>
                                })}
                            </summary>
                            <div class="inline-delegation__body">
                                {if !text.is_empty() {
                                    body(text, chat.base()).into_any()
                                } else if needs_you {
                                    view! { <p class="k-field__hint">"Waiting for your approval in this delegated conversation."</p> }.into_any()
                                } else if working {
                                    view! { <p class="k-field__hint">"Working on delegated task…"</p> }.into_any()
                                } else {
                                    ().into_any()
                                }}
                                {href.map(|href| view! { <a class="k-link" href=href>"Open conversation"</a> })}
                            </div>
                        </details>
                    }
                }).collect_view()
            }}
        </section>
    }
}
