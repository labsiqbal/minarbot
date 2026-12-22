mod card;
mod device;

use super::{
    attention, machine_status, Agent, DeviceFilter, Directory, Machine, Machines, SelectedDevice,
};
use crate::{
    agent_profile::{self, DialogTarget, Lifecycle},
    api,
    connection_ui::{poll_with_backoff, Button, Icon},
    machine_scope::{agent_on, api_on},
    workspace_route::VULP_AGENT_ID,
};
use card::{render_card, BoardAgent, BoardResponse, CardEntry};
use device::{
    device_icon, group_by_device, render_device_filter_bar, render_device_group_section, DeviceTone,
};
use leptos::prelude::*;

const SUBTITLE: &str =
    "Click an agent to open direct chat · Click a live or recent task to open where they worked";

fn from_directory_agent(agent: &Agent) -> BoardAgent {
    BoardAgent {
        id: agent.id.clone(),
        name: agent.name.clone(),
        role: agent.role.clone(),
        model: agent.profile.model.clone(),
        provider_name: agent.profile.provider_instance.clone(),
        isolation_mode: agent.profile.isolation_mode.clone(),
        hidden: agent.hidden,
        builtin: agent.builtin,
        visibility_revision: agent.visibility_revision,
        avatar_revision: agent.avatar_revision,
        runnable: agent.runnable,
        mood: "idle".into(),
        ..BoardAgent::default()
    }
}

fn from_cached_machine(machine: &Machine) -> Vec<CardEntry> {
    let offline = (machine.status != "online").then(|| machine_status(&machine.status).to_owned());
    machine
        .agents
        .iter()
        .map(|row| CardEntry {
            machine_id: Some(machine.id.clone()),
            machine_name: Some(machine.name.clone()),
            agent_access: machine.agent_access && machine.status == "online",
            offline_status: offline.clone(),
            agent: BoardAgent {
                id: row.id.clone(),
                name: row.name.clone(),
                role: row.role.clone(),
                hidden: row.hidden,
                visibility_revision: row.visibility_revision,
                runnable: machine.status == "online",
                mood: "idle".into(),
                ..BoardAgent::default()
            },
        })
        .collect()
}

fn guide_from_board(guide: Option<BoardAgent>) -> Option<BoardAgent> {
    let mut agent = guide?;
    if !agent.id.eq_ignore_ascii_case(VULP_AGENT_ID) || agent.name.trim().is_empty() {
        return None;
    }
    agent.builtin = true;
    Some(agent)
}

fn guide_from_directory(guide: Option<&Agent>) -> Option<BoardAgent> {
    let agent = guide?;
    if !agent.id.eq_ignore_ascii_case(VULP_AGENT_ID) {
        return None;
    }
    let mut board = from_directory_agent(agent);
    board.builtin = true;
    Some(board)
}

fn board_entries(
    guide: Option<BoardAgent>,
    agents: Vec<BoardAgent>,
    machine: Option<&Machine>,
) -> Vec<CardEntry> {
    let wrap = |agent: BoardAgent| CardEntry {
        machine_id: machine.map(|m| m.id.clone()),
        machine_name: machine.map(|m| m.name.clone()),
        agent_access: true,
        offline_status: None,
        agent,
    };
    let mut entries = Vec::with_capacity(agents.len() + usize::from(guide.is_some()));
    if let Some(guide) = guide {
        entries.push(wrap(guide));
    }
    entries.extend(
        agents
            .into_iter()
            .filter(|a| !a.builtin && !a.id.eq_ignore_ascii_case(VULP_AGENT_ID))
            .map(wrap),
    );
    entries
}

fn flatten_device_groups(groups: Vec<Vec<CardEntry>>) -> Vec<CardEntry> {
    groups.into_iter().flatten().collect()
}

async fn resolve_guide(
    scope: Option<&str>,
    guide: Option<BoardAgent>,
    fallback: Option<&Agent>,
) -> Option<BoardAgent> {
    if let Some(guide) = guide_from_board(guide) {
        return Some(guide);
    }
    if let Some(guide) = guide_from_directory(fallback) {
        return Some(guide);
    }
    api::read::<Directory>(&api_on(scope, "/api/agents"))
        .await
        .ok()
        .and_then(|dir| guide_from_directory(dir.guide.as_ref()))
}

async fn fetch_machine_board(
    machine: Option<Machine>,
    fallback_guide: Option<Agent>,
) -> Result<Vec<CardEntry>, String> {
    match machine {
        None => match api::read::<BoardResponse>("/api/agents/board").await {
            Ok(board) => {
                let guide = resolve_guide(None, board.guide, fallback_guide.as_ref()).await;
                Ok(board_entries(guide, board.agents, None))
            }
            Err(_) => {
                let dir = api::read::<Directory>("/api/agents").await?;
                let guide = guide_from_directory(dir.guide.as_ref());
                let agents = dir.agents.iter().map(from_directory_agent).collect();
                Ok(board_entries(guide, agents, None))
            }
        },
        Some(machine) => {
            if machine.status != "online" || !machine.agent_access {
                return Ok(from_cached_machine(&machine));
            }
            let scope = Some(machine.id.as_str());
            if let Ok(board) = api::read::<BoardResponse>(&api_on(scope, "/api/agents/board")).await
            {
                let guide = resolve_guide(scope, board.guide, fallback_guide.as_ref()).await;
                return Ok(board_entries(guide, board.agents, Some(&machine)));
            }
            if let Ok(dir) = api::read::<Directory>(&api_on(scope, "/api/agents")).await {
                let guide = guide_from_directory(dir.guide.as_ref());
                let agents = dir.agents.iter().map(from_directory_agent).collect();
                return Ok(board_entries(guide, agents, Some(&machine)));
            }
            let mut entries = from_cached_machine(&machine);
            if let Some(guide) = guide_from_directory(fallback_guide.as_ref()) {
                entries.insert(
                    0,
                    CardEntry {
                        machine_id: Some(machine.id.clone()),
                        machine_name: Some(machine.name.clone()),
                        agent_access: true,
                        offline_status: None,
                        agent: guide,
                    },
                );
            }
            Ok(entries)
        }
    }
}

pub(crate) fn page(route_machine: Option<String>) -> impl IntoView {
    let visible = super::workspace_visible();
    let lifecycle = expect_context::<Lifecycle>();
    let directory = use_context::<ReadSignal<Option<Result<Directory, String>>>>();
    let machines = use_context::<ReadSignal<Option<Result<Machines, String>>>>();
    let selected_device = use_context::<SelectedDevice>().map(|d| d.0);
    let pending = expect_context::<ReadSignal<Option<Vec<attention::Notice>>>>();

    let remote = expect_context::<super::remote_guide::RemoteGuide>();

    let cards = RwSignal::new(None::<Result<Vec<CardEntry>, String>>);
    let loading = RwSignal::new(false);
    let failed = RwSignal::new(false);
    let generation = RwSignal::new(0u32);
    let route_machine = StoredValue::new(route_machine);

    let paired_machines = Memo::new(move |_| {
        machines
            .and_then(|sig| sig.get())
            .and_then(Result::ok)
            .map(|m| m.machines)
            .unwrap_or_default()
    });

    let active_mode = Memo::new(move |_| {
        let paired = paired_machines.get();
        if let Some(id) = route_machine.get_value() {
            return DeviceFilter::Remote(id);
        }
        match selected_device.map(|s| s.get()) {
            Some(DeviceFilter::All) if !paired.is_empty() => DeviceFilter::All,
            Some(DeviceFilter::Remote(id)) if paired.iter().any(|m| m.id == id) => {
                DeviceFilter::Remote(id)
            }
            _ => DeviceFilter::ThisDevice,
        }
    });

    let reload = Callback::new(move |()| {
        let mode = active_mode.get_untracked();
        let local_guide = directory
            .and_then(|d| d.get_untracked())
            .and_then(Result::ok)
            .and_then(|d| d.guide);
        let remote_guide = match &mode {
            DeviceFilter::Remote(id) => remote.on(id),
            _ => None,
        };
        let paired = machines
            .and_then(|sig| sig.get_untracked())
            .and_then(Result::ok)
            .map(|m| m.machines)
            .unwrap_or_default();
        let rev = generation.get_untracked().wrapping_add(1);
        generation.set(rev);
        loading.set(true);
        leptos::task::spawn_local(async move {
            let result = match mode {
                DeviceFilter::ThisDevice => fetch_machine_board(None, local_guide).await,
                DeviceFilter::Remote(id) => match paired.into_iter().find(|m| m.id == id) {
                    Some(machine) => fetch_machine_board(Some(machine), remote_guide).await,
                    None => Err("Paired machine not found.".into()),
                },
                DeviceFilter::All => {
                    let mut groups = Vec::new();
                    if let Ok(local) = fetch_machine_board(None, local_guide).await {
                        groups.push(local);
                    }
                    for machine in paired {
                        if let Ok(remote) = fetch_machine_board(Some(machine), None).await {
                            groups.push(remote);
                        }
                    }
                    Ok(flatten_device_groups(groups))
                }
            };
            if generation.try_get_untracked() != Some(rev) {
                return;
            }
            loading.try_set(false);
            match result {
                Ok(rows) => {
                    failed.try_set(false);
                    cards.try_maybe_update(|cur| {
                        let next = Some(Ok(rows));
                        if *cur == next {
                            (false, ())
                        } else {
                            *cur = next;
                            (true, ())
                        }
                    });
                }
                Err(err) => {
                    failed.try_set(true);
                    cards.try_set(Some(Err(err)));
                }
            }
        });
    });

    Effect::new(move |_| {
        if !visible.get() {
            return;
        }
        if let DeviceFilter::Remote(id) = active_mode.get() {
            let _ = remote.on(&id);
        }
        if let Some(dir) = directory {
            dir.track();
        }
        if let Some(m) = machines {
            m.track();
        }
        pending.track();
        reload.run(());
    });

    poll_with_backoff(
        4000,
        move || {
            (visible.get_untracked() && !loading.get_untracked()).then(|| failed.get_untracked())
        },
        move || reload.run(()),
    );

    let title = Signal::derive(move || match active_mode.get() {
        DeviceFilter::All => "All devices · Agents".to_owned(),
        DeviceFilter::ThisDevice => "Agents on This device".to_owned(),
        DeviceFilter::Remote(id) => paired_machines
            .get()
            .into_iter()
            .find(|m| m.id == id)
            .map_or_else(|| "Agents".to_owned(), |m| format!("Agents on {}", m.name)),
    });

    Effect::new(move |_| document().set_title(&format!("{} · Minarbot", title.get())));

    let heading = NodeRef::<leptos::html::H1>::new();
    heading.on_load(|heading| {
        if !document().active_element().is_some_and(|el| {
            el.matches(".sidebar-settings, .sidebar-reveal")
                .unwrap_or(false)
        }) {
            let _ = heading.focus();
        }
    });

    let new_agent_meta = Signal::derive(move || match active_mode.get() {
        DeviceFilter::Remote(id) => match paired_machines.get().into_iter().find(|m| m.id == id) {
            Some(m) => {
                let ok = if m.agent_access {
                    m.status == "online"
                } else {
                    m.agent_setup.can_create(&m.status)
                };
                let target = if m.agent_access {
                    DialogTarget::Machine(m.id, None)
                } else {
                    DialogTarget::Create(Some(m.id))
                };
                (format!("New agent on {}", m.name), ok, target)
            }
            None => ("New agent".to_owned(), false, DialogTarget::Create(None)),
        },
        DeviceFilter::All | DeviceFilter::ThisDevice => {
            ("New agent".to_owned(), true, DialogTarget::Create(None))
        }
    });

    let restore_busy = RwSignal::new(String::new());
    let all_visible_count = Signal::derive(move || {
        cards.with(|state| {
            state
                .as_ref()
                .and_then(|res| res.as_ref().ok())
                .map(|rows| rows.iter().filter(|e| !e.agent.hidden).count())
        })
    });

    view! {
        <main class="chat page-view bs-root"><div class="page-scroll"><div class="page is-wide agents-board">
            <header class="k-page-head agents-board__header">
                <div class="k-page-head__text"><h1 node_ref=heading tabindex="-1">{title}</h1><p>{SUBTITLE}</p></div>
                <div class="k-page-head__actions">
                    <button type="button" class="k-btn k-btn--md k-btn--primary"
                        aria-label=move || new_agent_meta.with(|(l, _, _)| l.clone())
                        disabled=move || new_agent_meta.with(|(_, ok, _)| !*ok)
                        on:click=move |_| {
                            let (_, ok, target) = new_agent_meta.get_untracked();
                            if ok { lifecycle.open(target); }
                        }><Icon name="plus" /><span>"New agent"</span></button>
                </div>
            </header>
            {render_device_filter_bar(active_mode, selected_device, paired_machines, all_visible_count)}
            {crate::system::kit::error(lifecycle.error)}
            {move || {
                let show_device = active_mode.get() == DeviceFilter::All;
                let paired = paired_machines.get();
                match cards.get() {
                    None => view! { <p class="k-empty" role="status">"Loading agents…"</p> }.into_any(),
                    Some(Err(err)) => view! {
                        <div class="k-alert is-error" role="alert"><div class="k-alert__body">{err}</div>
                            <div class="k-alert__actions"><button type="button" class="k-btn k-btn--sm k-btn--secondary" on:click=move |_| reload.run(())>"Retry"</button></div>
                        </div>
                    }.into_any(),
                    Some(Ok(entries)) => {
                        let (hidden_rows, visible_rows): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| e.agent.hidden);
                        let grid = if visible_rows.is_empty() {
                            view! {
                                <nav class="agents-board__empty" aria-label="Choose agent"><div class="k-empty">
                                    <div class="k-empty__title">"No active agents here yet"</div>
                                    <p class="k-field__hint">"Create a specialist agent to work in direct chats or project rooms."</p>
                                </div></nav>
                            }.into_any()
                        } else if show_device {
                            let groups = group_by_device(visible_rows, &paired);
                            view! {
                                <nav class="agents-board__sections" aria-label="Choose agent">
                                    {groups.into_iter().map(|group| {
                                        render_device_group_section(group, move |entry| {
                                            render_card(entry, lifecycle, true).into_any()
                                        })
                                    }).collect_view()}
                                </nav>
                            }.into_any()
                        } else {
                            view! {
                                <nav class="agents-board__grid" aria-label="Choose agent">
                                    {visible_rows.into_iter().map(|entry| render_card(entry, lifecycle, false)).collect_view()}
                                </nav>
                            }.into_any()
                        };
                        let hidden_count = hidden_rows.len();
                        view! {
                            {grid}
                            {(hidden_count > 0).then(|| view! {
                                <footer class="agents-board__footer">
                                    <details class="agents-board__hidden">
                                        <summary class="agents-board__hidden-toggle"><span>{format!("{hidden_count} hidden")}</span><Icon name="chevron-down" /></summary>
                                        <div class="agents-board__hidden-list" role="region" aria-label="Hidden agents">
                                            {hidden_rows.into_iter().map(|entry| {
                                                let id = entry.agent.id.clone();
                                                let busy_id = id.clone();
                                                let name = entry.agent.name.clone();
                                                let rev = entry.agent.visibility_revision;
                                                let is_guide = entry.agent.builtin || id.eq_ignore_ascii_case(VULP_AGENT_ID);
                                                let machine_id = entry.machine_id.clone();
                                                let tone = DeviceTone::for_entry(
                                                    machine_id.as_deref(),
                                                    entry.machine_name.as_deref(),
                                                );
                                                let can_manage = entry.agent_access;
                                                let href = agent_on(machine_id.as_deref(), &id, &name);
                                                let scoped = match &machine_id { Some(m) => lifecycle.on_machine(m.clone()), None => lifecycle };
                                                let stored_id = StoredValue::new(id.clone());
                                                let actions = can_manage.then(|| agent_profile::row_actions(scoped, id, name.clone(), true, rev, is_guide));
                                                let device_label = show_device.then(|| {
                                                    entry
                                                        .machine_name
                                                        .clone()
                                                        .filter(|name| !name.is_empty())
                                                        .unwrap_or_else(|| "This device".to_owned())
                                                });
                                                view! {
                                                    <div class="agents-board__hidden-row">
                                                        <a class="agents-board__hidden-link" href=href>
                                                            <span class="avatar bs-avatar agent-hidden-avatar" aria-hidden="true">{crate::mascot::face(&name)}</span>
                                                            <span class="agents-board__hidden-name">{name.clone()}</span>
                                                            {device_label.map(|d| view! {
                                                                <span class="agent-card__device" data-device-kind=tone.kind data-device-tone=tone.tone>
                                                                    {device_icon(tone.kind)}
                                                                    <span>{d}</span>
                                                                </span>
                                                            })}
                                                        </a>
                                                        {can_manage.then(|| view! {
                                                            <div class="agents-board__hidden-actions">
                                                                <Button label="Restore" aria=format!("Restore {name}") variant="ghost" size="sm"
                                                                    busy=move || restore_busy.with(|v| v == &busy_id)
                                                                    disabled=move || !restore_busy.with(String::is_empty)
                                                                    click=Callback::new(move |()| agent_profile::restore(scoped, stored_id, rev, restore_busy)) />
                                                                {actions}
                                                            </div>
                                                        })}
                                                    </div>
                                                }
                                            }).collect_view()}
                                        </div>
                                    </details>
                                </footer>
                            })}
                        }.into_any()
                    }
                }
            }}
        </div></div></main>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_agent(id: &str, name: &str, builtin: bool, hidden: bool) -> BoardAgent {
        BoardAgent {
            id: id.to_owned(),
            name: name.to_owned(),
            builtin,
            hidden,
            ..BoardAgent::default()
        }
    }

    fn sample_machine(id: &str, name: &str) -> Result<Machine, String> {
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "status": "online",
            "agentAccess": true,
            "agents": []
        }))
        .map_err(|err| err.to_string())
    }

    #[test]
    fn chief_of_staff_is_first_and_other_builtins_stay_out() -> Result<(), String> {
        let parsed: BoardResponse = serde_json::from_str(
            &json!({
                "agents": [],
                "guide": {
                    "id": VULP_AGENT_ID,
                    "name": "Orion",
                    "role": "Chief of Staff",
                    "hidden": false,
                    "mood": "idle"
                }
            })
            .to_string(),
        )
        .map_err(|err| err.to_string())?;
        let guide = guide_from_board(parsed.guide).ok_or("expected Chief of Staff card")?;
        if !guide.builtin {
            return Err("guide must be marked builtin".into());
        }
        let legacy: BoardResponse = serde_json::from_str(
            &json!({
                "agents": [],
                "guide": {"id": VULP_AGENT_ID, "runnable": true}
            })
            .to_string(),
        )
        .map_err(|err| err.to_string())?;
        if guide_from_board(legacy.guide).is_some() {
            return Err("legacy minimal guide stub must trigger directory fallback".into());
        }
        let entries = board_entries(
            Some(guide),
            vec![
                sample_agent("a1", "Ezra", false, false),
                sample_agent("b1", "Internal", true, false),
            ],
            None,
        );
        let names: Vec<_> = entries.iter().map(|e| e.agent.name.as_str()).collect();
        if names != ["Orion", "Ezra"] {
            return Err(format!("unexpected order: {names:?}"));
        }
        Ok(())
    }

    #[test]
    fn all_devices_groups_by_device_with_chief_of_staff_first_and_respects_hidden(
    ) -> Result<(), String> {
        let workshop = sample_machine("m1", "Workshop")?;
        let studio_cards = board_entries(
            Some(sample_agent(VULP_AGENT_ID, "Orion", true, false)),
            vec![sample_agent("a1", "Nora", false, false)],
            None,
        );
        let workshop_cards = board_entries(
            Some(sample_agent(VULP_AGENT_ID, "Aster", true, false)),
            vec![sample_agent("a2", "Ezra", false, false)],
            Some(&workshop),
        );
        let flat = flatten_device_groups(vec![studio_cards, workshop_cards]);
        let groups = group_by_device(flat, &[workshop]);
        let summary: Vec<_> = groups
            .iter()
            .map(|g| {
                let names: Vec<_> = g.entries.iter().map(|e| e.agent.name.as_str()).collect();
                (g.label.as_str(), names)
            })
            .collect();
        if summary
            != [
                ("This device", vec!["Orion", "Nora"]),
                ("Workshop", vec!["Aster", "Ezra"]),
            ]
        {
            return Err(format!("unexpected all-devices grouping: {summary:?}"));
        }

        let hidden_board = board_entries(
            Some(sample_agent(VULP_AGENT_ID, "Orion", true, true)),
            vec![sample_agent("a1", "Nora", false, false)],
            None,
        );
        let (hidden_rows, visible_rows): (Vec<_>, Vec<_>) =
            hidden_board.into_iter().partition(|e| e.agent.hidden);
        if visible_rows.len() != 1 || visible_rows[0].agent.name != "Nora" {
            return Err("hidden Chief of Staff appeared in visible grid".into());
        }
        if hidden_rows.len() != 1 || hidden_rows[0].agent.name != "Orion" {
            return Err("hidden Chief of Staff missing from hidden list".into());
        }
        Ok(())
    }
}
