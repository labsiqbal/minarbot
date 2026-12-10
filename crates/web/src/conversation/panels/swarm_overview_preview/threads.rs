use std::collections::HashSet;

use super::super::delegations::open_workspace_file;
use super::super::swarm_api::{SwarmDetailResponse, WorkerStatus};
use super::super::swarm_data::{compact_line, file_basename};
use super::super::swarm_rich_text::render_rich_message;
use super::{build_thread_groups, ThreadGroup, CHEVRON_RIGHT_ICON};
use crate::conversation::*;

pub(in super::super) fn view_threads_section(
    chat: Chat,
    detail: &SwarmDetailResponse,
    on_open_subagents: Callback<()>,
) -> impl IntoView {
    let worker_total = detail.workers.len();
    let groups = build_thread_groups(detail);
    let workspace_root = detail.swarm.workspace_root.clone();
    let known_members = detail.participant_keys();

    view! {
        <section class="swarm-ov-threads" aria-label="Grouped subagent threads">
            <div class="swarm-ov-threads__head">
                <h3>"Threads"</h3>
                <button type="button" class="k-btn k-btn--sm k-btn--ghost swarm-inline-action"
                    on:click=move |_| on_open_subagents.run(())>
                    {format!("View all ({worker_total})")}
                </button>
            </div>

            {if groups.is_empty() {
                view! {
                    <div class="swarm-sub-empty">"Waiting for subagents to join…"</div>
                }
                .into_any()
            } else {
                view! {
                    <div class="swarm-ov-threads__list">
                        {groups.into_iter().map(|group| {
                            render_thread_group(chat, group, &known_members, &workspace_root)
                        }).collect_view()}
                    </div>
                }
                .into_any()
            }}
        </section>
    }
}

fn render_thread_group(
    chat: Chat,
    group: ThreadGroup,
    known_members: &HashSet<String>,
    workspace_root: &str,
) -> impl IntoView {
    let dot_cls = match group.status {
        WorkerStatus::Working => "swarm-ov-thread__dot is-working",
        WorkerStatus::Waiting | WorkerStatus::Blocked => "swarm-ov-thread__dot is-warn",
        WorkerStatus::Done => "swarm-ov-thread__dot is-done",
        WorkerStatus::Failed => "swarm-ov-thread__dot is-failed",
        WorkerStatus::Stopped => "swarm-ov-thread__dot is-stopped",
    };
    let show_handle = !group.title.eq_ignore_ascii_case(&group.lead.name);
    let lead_handle = format!("@{}", group.lead.name);
    let status_word = group.status.label();
    let count_text = format!("{}/{}", group.done_count, group.total_count);
    let root = workspace_root.to_owned();
    let known = known_members.clone();

    view! {
        <details class="swarm-ov-thread">
            <summary class="swarm-ov-thread__summary">
                <span class=dot_cls aria-hidden="true"></span>
                <span class="swarm-ov-thread__title-wrap">
                    <strong class="swarm-ov-thread__title">{group.title}</strong>
                    {show_handle.then(|| view! {
                        <span class="swarm-ov-thread__handle">{lead_handle}</span>
                    })}
                </span>
                <span class="swarm-ov-thread__state">{status_word}</span>
                <span class="swarm-ov-thread__bar" aria-hidden="true">
                    {group.segment_classes.into_iter().map(|seg_cls| view! {
                        <span class=format!("swarm-ov-thread__seg {seg_cls}")></span>
                    }).collect_view()}
                </span>
                <span class="swarm-ov-thread__count">{count_text}</span>
                <span class="swarm-icon swarm-ov-thread__chev" inner_html=CHEVRON_RIGHT_ICON></span>
            </summary>

            <div class="swarm-ov-thread__body">
                {group.members.into_iter().map(|member| {
                    let w = member.worker;
                    let status = w.status_kind();
                    let wake_count = w.wake_count;
                    let read_only = w.read_only;
                    let files = w.clean_files(&root);
                    let role = w.role.clone().filter(|r| !r.trim().is_empty());
                    let brief = w.brief.clone().filter(|b| !b.trim().is_empty());
                    let member_dot = match status {
                        WorkerStatus::Working => "swarm-ov-member__dot is-working",
                        WorkerStatus::Waiting | WorkerStatus::Blocked => "swarm-ov-member__dot is-warn",
                        WorkerStatus::Done => "swarm-ov-member__dot is-done",
                        WorkerStatus::Failed => "swarm-ov-member__dot is-failed",
                        WorkerStatus::Stopped => "swarm-ov-member__dot is-stopped",
                    };
                    view! {
                        <div class="swarm-ov-member">
                            <div class="swarm-ov-member__head">
                                <span class=member_dot aria-hidden="true"></span>
                                <strong class="swarm-ov-member__name">{format!("@{}", w.name)}</strong>
                                {role.map(|r| view! { <span class="swarm-ov-member__role">{r}</span> })}
                                {member.peer_parent.map(|parent| view! {
                                    <span class="swarm-lineage-pill">{format!("via @{parent}")}</span>
                                })}
                                {(wake_count > 0).then(|| view! {
                                    <span class="swarm-wake-pill">{format!("↻ {wake_count}")}</span>
                                })}
                                {read_only.then(|| view! {
                                    <span class="swarm-meta-pill is-readonly">"read-only"</span>
                                })}
                            </div>
                            {brief.map(|b| {
                                let short = compact_line(&b, 180);
                                view! {
                                    <div class="swarm-ov-member__brief">
                                        {render_rich_message(Some(chat), &short, Some(&known), &root)}
                                    </div>
                                }
                            })}
                            {(!files.is_empty()).then(|| view! {
                                <div class="swarm-ov-member__files">
                                    {files.into_iter().map(|rel| {
                                        let label = file_basename(&rel);
                                        let title = format!("Open {rel}");
                                        view! {
                                            <button type="button" class="swarm-accent-file" title=title
                                                on:click=move |_| open_workspace_file(chat, &rel)>
                                                {label}
                                            </button>
                                        }
                                    }).collect_view()}
                                </div>
                            })}
                        </div>
                    }
                }).collect_view()}
            </div>
        </details>
    }
}
