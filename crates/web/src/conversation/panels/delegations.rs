use super::swarm_data::{
    file_basename, is_swarm_prompt, parse_exchange, turn_exchanges, ExchangeItem, SwarmSummary,
    SWARM_ICON,
};
use crate::conversation::turn::body_reply_scoped;
use crate::conversation::*;

pub(super) fn dispatch_open_swarm(chat: Chat) {
    chat.select_tab("swarm");
    chat.set_details(true);
    if let Ok(event) = web_sys::CustomEvent::new("minarbot:open-swarm") {
        let _ = window().dispatch_event(&event);
    }
}

pub(super) fn open_workspace_file(chat: Chat, rel_path: &str) {
    let url = files::url(
        &format!("{}/panel/workspace/file", chat.base()),
        &[("path", rel_path)],
    );
    let name = file_basename(rel_path);
    chat.details.set(true);
    let _ = results::open(chat, results::ResultTarget::file(url, name));
}

pub(super) fn exchanges(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    let state = Memo::new(move |_| {
        row.with(|turn| {
            let is_swarm = is_swarm_prompt(&turn.text);
            let active = turn.active();
            let items: Vec<ExchangeItem> = turn_exchanges(turn)
                .iter()
                .map(|value| parse_exchange(value, false))
                .collect();
            (is_swarm, active, items)
        })
    });
    let visible =
        Memo::new(move |_| state.with(|(is_swarm, _, items)| *is_swarm || !items.is_empty()));
    let icons = use_context::<Icons>().unwrap_or_default();
    let chevron = StoredValue::new(icons.next);
    let file_icon = StoredValue::new(icons.file);

    view! {
        <section class="inline-delegation" aria-label="Agent delegations" hidden=move || !visible.get()>
            {move || {
                let (is_swarm, turn_active, items) = state.get();
                if !is_swarm && items.is_empty() {
                    return ().into_any();
                }
                let summary = SwarmSummary::from_items(&items);
                let title = if is_swarm || summary.total > 1 {
                    "Swarm Orchestration"
                } else {
                    "Agent Delegation"
                };
                let progress_text = summary.progress_text(turn_active);
                let (_, status_tone) = summary.overall_status(turn_active);
                let done_pct = (summary.done * 100).checked_div(summary.total).unwrap_or(0);
                let working_pct = ((summary.working + summary.needs_approval) * 100)
                    .checked_div(summary.total)
                    .unwrap_or(0);
                let chev = chevron.get_value();
                let f_icon = file_icon.get_value();

                view! {
                    <div class="inline-swarm-bar" role="region" aria-label=title>
                        <div class="inline-swarm-bar__lead">
                            <span class="inline-swarm-bar__icon" inner_html=SWARM_ICON></span>
                            <span class="inline-swarm-bar__title">{title}</span>
                            <span class=format!("k-badge inline-swarm-bar__pill {status_tone}")>
                                {(summary.working > 0 || (turn_active && summary.total == 0)).then(|| view! {
                                    <span class="swarm-pulse-dot" aria-hidden="true"></span>
                                })}
                                {progress_text}
                            </span>
                        </div>
                        {(summary.total > 0).then(|| view! {
                            <div class="inline-swarm-bar__meter" aria-hidden="true">
                                <span class="inline-swarm-bar__fill is-done" style=format!("width: {done_pct}%")></span>
                                <span class="inline-swarm-bar__fill is-working" style=format!("width: {working_pct}%")></span>
                            </div>
                        })}
                        <button type="button" class="k-btn k-btn--sm k-btn--secondary inline-swarm-bar__cta"
                            on:click=move |_| dispatch_open_swarm(chat)>
                            "Open Swarm UI"
                        </button>
                    </div>
                    {items.into_iter().map(move |item| {
                        let href = item.href(|path| chat.page(path));
                        let badge_tone = item.state.badge_class();
                        let badge_label = item.state.label();
                        let working = item.state.is_working();
                        let needs_you = item.needs_you;
                        let text = item.display_text().unwrap_or_default().to_owned();
                        let role = item.role.clone();
                        let model = item.model.clone();
                        let task = item.task.clone();
                        let files = item.files.clone();
                        let has_meta = role.is_some() || task.is_some() || model.is_some();
                        let chev = chev.clone();
                        let f_icon = f_icon.clone();
                        view! {
                            <details class="inline-delegation__exchange" open=needs_you>
                                <summary class="inline-delegation__summary">
                                    <span class="appearance-icon inline-delegation__chev" inner_html=chev></span>
                                    <span class="inline-delegation__name">{item.name}</span>
                                    <span class=format!("k-badge {badge_tone}")>{badge_label}</span>
                                    {href.map(|href| view! {
                                        <a class="k-link inline-delegation__open" href=href
                                            on:click=move |ev: web_sys::MouseEvent| ev.stop_propagation()>"Open chat"</a>
                                    })}
                                </summary>
                                <div class="inline-delegation__body">
                                    {has_meta.then(|| view! {
                                        <div class="inline-delegation__meta">
                                            {role.map(|role| view! { <span class="inline-delegation__role">{role}</span> })}
                                            {model.map(|model| view! { <span class="inline-delegation__model">{model}</span> })}
                                            {task.map(|task| view! { <p class="inline-delegation__task">{task}</p> })}
                                        </div>
                                    })}
                                    {if !text.is_empty() {
                                        body_reply_scoped(
                                            text,
                                            chat.base(),
                                            chat.workspace_connected.into(),
                                            chat.workspace_root.into(),
                                        )
                                        .into_any()
                                    } else if needs_you {
                                        view! { <p class="k-field__hint">"Waiting for your approval in this delegated conversation."</p> }.into_any()
                                    } else if working {
                                        view! { <p class="k-field__hint">"Working on delegated task…"</p> }.into_any()
                                    } else {
                                        ().into_any()
                                    }}
                                    {(!files.is_empty()).then(|| view! {
                                        <div class="inline-delegation__files" aria-label="Generated workspace files">
                                            {files.into_iter().map(move |rel| {
                                                let label = file_basename(&rel);
                                                let title = rel.clone();
                                                let f_icon = f_icon.clone();
                                                view! {
                                                    <button type="button" class="swarm-file-chip" title=title
                                                        on:click=move |_| open_workspace_file(chat, &rel)>
                                                        <span class="appearance-icon swarm-file-chip__icon" inner_html=f_icon></span>
                                                        <span class="swarm-file-chip__name">{label}</span>
                                                    </button>
                                                }
                                            }).collect_view()}
                                        </div>
                                    })}
                                </div>
                            </details>
                        }
                    }).collect_view()}
                }.into_any()
            }}
        </section>
    }
}
