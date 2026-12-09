use std::collections::HashSet;

use super::delegations::open_workspace_file;
use super::swarm::CHEVRON_DOWN_ICON;
use super::swarm_api::{format_clock_ms, format_elapsed_ms, SwarmDetailResponse, SwarmEvent};
use super::swarm_data::{avatar_hue_class, avatar_initial, file_basename};
use crate::conversation::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeedFilter {
    All,
    Mentions,
    Broadcasts,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RichToken {
    Plain(String),
    Mention(String),
    Broadcast(String),
    Tag(String, &'static str),
}

#[cfg(test)]
fn tokenize_feed_text(text: &str) -> Vec<RichToken> {
    tokenize_feed_text_for(text, None)
}

pub(super) fn tokenize_feed_text_for(
    text: &str,
    known_members: Option<&HashSet<String>>,
) -> Vec<RichToken> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    let flush_plain = |plain: &mut String, out: &mut Vec<RichToken>| {
        if !plain.is_empty() {
            out.push(RichToken::Plain(std::mem::take(plain)));
        }
    };

    while i < bytes.len() {
        if bytes[i] == b'@' {
            let prev_ok = i == 0
                || (!bytes[i - 1].is_ascii_alphanumeric()
                    && bytes[i - 1] != b'_'
                    && bytes[i - 1] != b'-');
            if prev_ok {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || bytes[end] == b'-'
                        || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end > start {
                    let name = &text[start..end];
                    let is_all = name.eq_ignore_ascii_case("all");
                    let is_known = known_members
                        .is_none_or(|set| set.contains(&name.to_ascii_lowercase()));
                    if is_all || is_known {
                        flush_plain(&mut plain, &mut out);
                        let token = &text[i..end];
                        if is_all {
                            out.push(RichToken::Broadcast(token.to_owned()));
                        } else {
                            out.push(RichToken::Mention(token.to_owned()));
                        }
                        i = end;
                        continue;
                    }
                }
            }
        } else if bytes[i] == b'[' {
            let rest = &text[i..];
            let matched = [
                ("[done]", "is-success"),
                ("[failed]", "is-danger"),
                ("[stopped]", "is-neutral"),
                ("[waiting]", "is-warn"),
            ]
            .into_iter()
            .find(|(pat, _)| {
                rest.len() >= pat.len() && rest[..pat.len()].eq_ignore_ascii_case(pat)
            });
            if let Some((pat, tone)) = matched {
                flush_plain(&mut plain, &mut out);
                out.push(RichToken::Tag(rest[..pat.len()].to_owned(), tone));
                i += pat.len();
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        plain.push(ch);
        i += ch.len_utf8();
    }
    flush_plain(&mut plain, &mut out);
    out
}

pub(super) fn render_rich_message_for(
    text: &str,
    known_members: &HashSet<String>,
) -> impl IntoView {
    let tokens = tokenize_feed_text_for(text, Some(known_members));
    view! {
        <p class="swarm-feed__text">
            {tokens.into_iter().map(|tok| match tok {
                RichToken::Plain(s) => view! { <span>{s}</span> }.into_any(),
                RichToken::Mention(s) => view! { <span class="swarm-mention">{s}</span> }.into_any(),
                RichToken::Broadcast(s) => view! { <span class="swarm-mention is-all">{s}</span> }.into_any(),
                RichToken::Tag(s, tone) => view! { <span class=format!("swarm-inline-tag {tone}")>{s}</span> }.into_any(),
            }).collect_view()}
        </p>
    }
}

pub(super) fn view(
    chat: Chat,
    detail: Memo<Option<SwarmDetailResponse>>,
    on_jump_seq: Callback<u64>,
) -> impl IntoView {
    let search = RwSignal::new(String::new());
    let member = RwSignal::new(String::new());
    let filter = RwSignal::new(FeedFilter::All);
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
                let workspace_root = data.swarm.workspace_root.clone();
                let known_members = data.participant_keys();
                let first_ts = events.first().map_or(0, |e| e.created_at);
                let mut members: Vec<(String, String)> = vec![
                    ("coordinator".into(), format!("{coord_name} (Lead)")),
                ];
                for worker in &data.workers {
                    if !members.iter().any(|(k, _)| k.eq_ignore_ascii_case(&worker.name)) {
                        members.push((worker.name.clone(), worker.name.clone()));
                    }
                }
                let q = search.get().trim().to_ascii_lowercase();
                let sel_member = member.get();
                let active_filter = filter.get();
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
                    <div class="swarm-feed__toolbar">
                        <input
                            type="search"
                            class="k-input swarm-feed__search"
                            placeholder="Filter board messages…"
                            aria-label="Filter board messages"
                            prop:value=move || search.get()
                            on:input=move |ev| search.set(event_target_value(&ev))
                        />
                        <div class="swarm-select-wrap swarm-feed__select-wrap">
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

                    {if filtered.is_empty() {
                        view! { <div class="swarm-sub-empty">"No messages match the active filter."</div> }.into_any()
                    } else {
                        view! {
                            <ol class="swarm-feed__list" aria-label="Swarm communication board">
                                {filtered.into_iter().map(move |ev| {
                                    let is_coord = ev.sender.eq_ignore_ascii_case("coordinator");
                                    let display_sender = if is_coord {
                                        coord_name.clone()
                                    } else {
                                        ev.sender.clone()
                                    };
                                    let initial = avatar_initial(&display_sender);
                                    let hue = avatar_hue_class(&ev.sender);
                                    let seq = ev.seq;
                                    let clock = format_clock_ms(ev.created_at);
                                    let elapsed = format_elapsed_ms(ev.created_at - first_ts);
                                    let status_tag = ev.status_tag();
                                    let (_, is_bc) = ev.mentions_for_participants(&known_members);
                                    let clean_text = ev.clean_text();
                                    let files = ev.clean_files(&workspace_root);
                                    let f_icon = f_icon.clone();
                                    let known_ref = known_members.clone();
                                    view! {
                                        <li class="swarm-feed__item" class:is-lead=is_coord class:is-broadcast=is_bc>
                                            <div class="swarm-feed__head">
                                                <button type="button" class="swarm-seq-pill"
                                                    title=format!("Inspect #{seq} in Graph")
                                                    on:click=move |_| on_jump_seq.run(seq)>
                                                    {format!("#{seq}")}
                                                </button>
                                                <span class=format!("swarm-avatar swarm-avatar--sm {hue}") aria-hidden="true">{initial}</span>
                                                <strong class="swarm-feed__sender">{display_sender}</strong>
                                                {is_coord.then(|| view! { <span class="swarm-tag">"Lead"</span> })}
                                                {status_tag.map(|(label, tone)| view! {
                                                    <span class=format!("k-badge {tone}")>{label}</span>
                                                })}
                                                <span class="swarm-feed__time">{format!("{clock} · {elapsed}")}</span>
                                            </div>
                                            {render_rich_message_for(&clean_text, &known_ref)}
                                            {(!files.is_empty()).then(|| view! {
                                                <div class="swarm-handoff__files" aria-label="Referenced files">
                                                    {files.into_iter().map(move |rel| {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_mentions_broadcasts_and_status_tags() -> Result<(), Box<dyn std::error::Error>> {
        let tokens = tokenize_feed_text("@coordinator [done] Built tokens.css, cc @all and @page-markup.");
        assert!(tokens.contains(&RichToken::Mention("@coordinator".into())));
        assert!(tokens.contains(&RichToken::Tag("[done]".into(), "is-success")));
        assert!(tokens.contains(&RichToken::Broadcast("@all".into())));
        assert!(tokens.contains(&RichToken::Mention("@page-markup".into())));
        Ok(())
    }
}
