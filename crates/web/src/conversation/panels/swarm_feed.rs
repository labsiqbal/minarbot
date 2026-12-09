use std::collections::{HashMap, HashSet};

use super::delegations::open_workspace_file;
use super::swarm::CHEVRON_DOWN_ICON;
use super::swarm_api::{format_clock_ms, SwarmDetailResponse, SwarmEvent};
use super::swarm_data::{avatar_hue_class, avatar_initial, file_basename};
use super::swarm_rich_text::{referenced_file_keys, render_rich_message_clamped};
use crate::conversation::*;

const SEARCH_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="11" cy="11" r="7.5"/><path d="m20 20-3.6-3.6"/></svg>"#;
const FUNNEL_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="4" y1="6" x2="20" y2="6"/><line x1="7" y1="12" x2="17" y2="12"/><line x1="10" y1="18" x2="14" y2="18"/></svg>"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeedFilter {
    All,
    Mentions,
    Broadcasts,
    Done,
}

pub(super) fn view(
    chat: Chat,
    detail: Memo<Option<SwarmDetailResponse>>,
    on_jump_seq: Callback<u64>,
) -> impl IntoView {
    let search = RwSignal::new(String::new());
    let member = RwSignal::new(String::new());
    let filter = RwSignal::new(FeedFilter::All);
    let filters_open = RwSignal::new(false);
    let expanded_seqs = RwSignal::new(HashSet::<u64>::new());
    let icons = use_context::<Icons>().unwrap_or_default();
    let file_icon = StoredValue::new(icons.file);

    view! {
        <div class="swarm-feed">
            {move || {
                let Some(data) = detail.get() else {
                    return view! { <div class="swarm-sub-empty">"No board messages recorded yet."</div> }.into_any();
                };
                let events = data.sorted_events();
                let coord_name = data.swarm.coordinator_label();
                let coord_running = data.swarm.is_running();
                let workspace_root = data.swarm.workspace_root.clone();
                let known_members = data.participant_keys();

                let mut members: Vec<(String, String)> = vec![
                    ("coordinator".into(), format!("{coord_name} (Lead)")),
                ];
                let mut status_dots: HashMap<String, &'static str> = HashMap::new();
                let coord_dot = if coord_running {
                    "swarm-status-dot is-working"
                } else {
                    "swarm-status-dot is-done"
                };
                status_dots.insert("coordinator".into(), coord_dot);
                status_dots.insert(coord_name.to_ascii_lowercase(), coord_dot);

                for worker in &data.workers {
                    status_dots.insert(
                        worker.name.trim().to_ascii_lowercase(),
                        worker.status_kind().dot_class(),
                    );
                    if !members.iter().any(|(k, _)| k.eq_ignore_ascii_case(&worker.name)) {
                        members.push((worker.name.clone(), worker.name.clone()));
                    }
                }

                let q = search.get().trim().to_ascii_lowercase();
                let sel_member = member.get();
                let active_filter = filter.get();
                let has_active_filter = active_filter != FeedFilter::All || !sel_member.is_empty();
                let total_events = events.len();

                let filtered: Vec<SwarmEvent> = events
                    .into_iter()
                    .filter(|ev| {
                        if !sel_member.is_empty() && !ev.sender.eq_ignore_ascii_case(&sel_member) {
                            return false;
                        }
                        let (mentions, is_bc) = ev.mentions_for_participants(&known_members);
                        match active_filter {
                            FeedFilter::All => {}
                            FeedFilter::Mentions => {
                                if mentions.is_empty() {
                                    return false;
                                }
                            }
                            FeedFilter::Broadcasts => {
                                if !is_bc {
                                    return false;
                                }
                            }
                            FeedFilter::Done => {
                                if ev.status_tag().map(|(l, _)| l) != Some("done") {
                                    return false;
                                }
                            }
                        }
                        if !q.is_empty() {
                            let in_text = ev.text.to_ascii_lowercase().contains(&q);
                            let in_sender = ev.sender.to_ascii_lowercase().contains(&q);
                            let in_files = ev.files.iter().any(|f| f.to_ascii_lowercase().contains(&q));
                            if !in_text && !in_sender && !in_files {
                                return false;
                            }
                        }
                        true
                    })
                    .collect();
                let shown = filtered.len();
                let f_icon = file_icon.get_value();

                view! {
                    <div class="swarm-board-bar">
                        <div class="swarm-board-search">
                            <span class="swarm-icon swarm-board-search__icon" inner_html=SEARCH_ICON></span>
                            <input
                                type="search"
                                class="swarm-board-search__input"
                                placeholder="Search"
                                aria-label="Search board messages"
                                prop:value=move || search.get()
                                on:input=move |ev| search.set(event_target_value(&ev))
                            />
                        </div>
                        <button type="button" class="swarm-board-filter-btn"
                            class:is-open=move || filters_open.get()
                            class:has-filter=has_active_filter
                            title="Filter board messages"
                            aria-label="Filter board messages"
                            aria-expanded=move || filters_open.get().to_string()
                            on:click=move |_| filters_open.update(|v| *v = !*v)>
                            <span class="swarm-icon" inner_html=FUNNEL_ICON></span>
                            {has_active_filter.then(|| view! {
                                <span class="swarm-board-filter-btn__dot" aria-hidden="true"></span>
                            })}
                        </button>
                    </div>

                    <div class="swarm-board-filters" hidden=move || !filters_open.get()>
                        <div class="swarm-feed__pills" role="group" aria-label="Message type filter">
                            {[
                                (FeedFilter::All, "All"),
                                (FeedFilter::Mentions, "@Mentions"),
                                (FeedFilter::Broadcasts, "@all"),
                                (FeedFilter::Done, "Done"),
                            ].into_iter().map(|(kind, label)| view! {
                                <button type="button" class="swarm-filter-pill"
                                    class:is-active=move || filter.get() == kind
                                    aria-pressed=move || (filter.get() == kind).to_string()
                                    on:click=move |_| filter.set(kind)>
                                    {label}
                                </button>
                            }).collect_view()}
                            <span class="swarm-feed__count">{format!("{shown} of {total_events}")}</span>
                        </div>
                        <div class="swarm-select-wrap swarm-board-filters__member">
                            <select
                                class="swarm-select__native swarm-feed__select"
                                aria-label="Filter by member"
                                prop:value=move || member.get()
                                on:change=move |ev| member.set(event_target_value(&ev))
                            >
                                <option value="">"All members"</option>
                                {members.into_iter().map(|(val, label)| view! {
                                    <option value=val>{label}</option>
                                }).collect_view()}
                            </select>
                            <span class="swarm-select__chev" aria-hidden="true" inner_html=CHEVRON_DOWN_ICON></span>
                        </div>
                    </div>

                    {if filtered.is_empty() {
                        view! { <div class="swarm-sub-empty">"No messages match the active filter."</div> }.into_any()
                    } else {
                        view! {
                            <ol class="swarm-board-list" aria-label="Swarm communication board">
                                {filtered.into_iter().map(move |ev| {
                                    let is_coord = ev.sender.eq_ignore_ascii_case("coordinator");
                                    let display_sender = if is_coord {
                                        coord_name.clone()
                                    } else {
                                        ev.sender.clone()
                                    };
                                    let sender_handle = format!("@{}", display_sender.trim_start_matches('@'));
                                    let initial = avatar_initial(&display_sender);
                                    let hue = avatar_hue_class(&ev.sender);
                                    let dot_cls = status_dots
                                        .get(&ev.sender.trim().to_ascii_lowercase())
                                        .copied()
                                        .unwrap_or("swarm-status-dot is-done");
                                    let seq = ev.seq;
                                    let clock = format_clock_ms(ev.created_at);
                                    let (mentions, is_bc) = ev.mentions_for_participants(&known_members);
                                    let targets = format_recipients(&mentions, is_bc);
                                    let clean_text = ev.clean_text();
                                    let is_long = clean_text.chars().count() > 340 || clean_text.lines().count() > 5;
                                    let clamp_sig = is_long.then(|| {
                                        Signal::derive(move || !expanded_seqs.with(|set| set.contains(&seq)))
                                    });

                                    let inline_keys = referenced_file_keys(
                                        &clean_text,
                                        Some(&known_members),
                                        &workspace_root,
                                    );
                                    let extra_files: Vec<String> = ev
                                        .clean_files(&workspace_root)
                                        .into_iter()
                                        .filter(|rel| !inline_keys.contains(&rel.to_ascii_lowercase()))
                                        .collect();

                                    let f_icon = f_icon.clone();
                                    let known_ref = known_members.clone();
                                    let root_ref = workspace_root.clone();

                                    view! {
                                        <li class="swarm-board-row">
                                            <span class=format!("swarm-avatar swarm-board-avatar {hue}") aria-hidden="true">
                                                {initial}
                                                <span class=dot_cls></span>
                                            </span>
                                            <div class="swarm-board-row__main">
                                                <div class="swarm-board-row__head">
                                                    <div class="swarm-board-row__who">
                                                        <strong class="swarm-board-row__sender">{sender_handle}</strong>
                                                        {targets.map(|t| view! {
                                                            <span class="swarm-board-row__arrow" aria-hidden="true">"→"</span>
                                                            <span class="swarm-board-row__targets">{t}</span>
                                                        })}
                                                    </div>
                                                    <div class="swarm-board-row__meta">
                                                        <button type="button" class="swarm-board-row__seq"
                                                            title=format!("Inspect #{seq} in Graph")
                                                            on:click=move |_| on_jump_seq.run(seq)>
                                                            {format!("#{seq}")}
                                                        </button>
                                                        <span class="swarm-board-row__sep" aria-hidden="true">" · "</span>
                                                        <span class="swarm-board-row__time">{clock}</span>
                                                    </div>
                                                </div>

                                                <div class="swarm-board-row__body">
                                                    {render_rich_message_clamped(
                                                        Some(chat),
                                                        &clean_text,
                                                        Some(&known_ref),
                                                        &root_ref,
                                                        clamp_sig,
                                                    )}
                                                    {is_long.then(|| view! {
                                                        <button type="button" class="swarm-board-row__more"
                                                            aria-expanded=move || expanded_seqs.with(|set| set.contains(&seq)).to_string()
                                                            on:click=move |_| {
                                                                expanded_seqs.update(|set| {
                                                                    if !set.remove(&seq) {
                                                                        set.insert(seq);
                                                                    }
                                                                });
                                                            }>
                                                            {move || if expanded_seqs.with(|set| set.contains(&seq)) {
                                                                "Show less"
                                                            } else {
                                                                "Show more"
                                                            }}
                                                        </button>
                                                    })}
                                                    {(!extra_files.is_empty()).then(|| view! {
                                                        <div class="swarm-handoff__files" aria-label="Delivered files">
                                                            {extra_files.into_iter().map(move |rel| {
                                                                let label = file_basename(&rel);
                                                                let title = rel.clone();
                                                                let icon = f_icon.clone();
                                                                view! {
                                                                    <button type="button" class="swarm-file-chip" title=title
                                                                        on:click=move |_| open_workspace_file(chat, &rel)>
                                                                        <span class="appearance-icon swarm-file-chip__icon" inner_html=icon></span>
                                                                        <span class="swarm-file-chip__name">{label}</span>
                                                                    </button>
                                                                }
                                                            }).collect_view()}
                                                        </div>
                                                    })}
                                                </div>
                                            </div>
                                        </li>
                                    }
                                }).collect_view()}
                            </ol>
                        }.into_any()
                    }}
                }.into_any()
            }}
        </div>
    }
}

fn format_recipients(mentions: &[String], is_broadcast: bool) -> Option<String> {
    let mut parts: Vec<String> = mentions
        .iter()
        .map(|name| format!("@{}", name.trim_start_matches('@')))
        .collect();
    if is_broadcast {
        parts.push("@all".to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}
