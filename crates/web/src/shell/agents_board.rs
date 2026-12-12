mod card;

use super::{
    attention, machine_status, Agent, DeviceFilter, Directory, Machine, Machines, SelectedDevice,
};
use crate::{
    agent_profile::{self, DialogTarget, Lifecycle},
    api,
    connection_ui::{poll_with_backoff, Button, Icon},
    machine_scope::{api_on, page_on},
    workspace_route::valid_id,
};
use card::{render_card, BoardAgent, BoardResponse, CardEntry};
use leptos::prelude::*;
use serde_json::Value;

const GUIDE_ID: &str = "00000000-0000-4000-8000-000000000005";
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

fn extract_guide_id(guide: Option<&Value>) -> Option<String> {
    let value = guide?;
    if value.is_null() || value == &Value::Bool(false) {
        return None;
    }
    if value == &Value::Bool(true) {
        return Some(GUIDE_ID.to_owned());
    }
    if value["hidden"] == Value::Bool(true) {
        return None;
    }
    value["id"]
        .as_str()
        .filter(|id| valid_id(id))
        .map(str::to_owned)
        .or_else(|| Some(GUIDE_ID.to_owned()))
}

async fn fetch_machine_board(
    machine: Option<Machine>,
) -> Result<(Vec<CardEntry>, Option<String>), String> {
    match machine {
        None => match api::read::<BoardResponse>("/api/agents/board").await {
            Ok(board) => {
                let guide = extract_guide_id(board.guide.as_ref());
                let entries = board
                    .agents
                    .into_iter()
                    .filter(|a| !a.builtin)
                    .map(|agent| CardEntry {
                        machine_id: None,
                        machine_name: None,
                        agent_access: true,
                        offline_status: None,
                        agent,
                    })
                    .collect();
                Ok((entries, guide))
            }
            Err(_) => {
                let dir = api::read::<Directory>("/api/agents").await?;
                let guide = dir
                    .guide
                    .as_ref()
                    .filter(|g| !g.hidden)
                    .map(|g| g.id.clone());
                let entries = dir
                    .agents
                    .iter()
                    .filter(|a| !a.builtin)
                    .map(|a| CardEntry {
                        machine_id: None,
                        machine_name: None,
                        agent_access: true,
                        offline_status: None,
                        agent: from_directory_agent(a),
                    })
                    .collect();
                Ok((entries, guide))
            }
        },
        Some(machine) => {
            if machine.status != "online" || !machine.agent_access {
                return Ok((from_cached_machine(&machine), None));
            }
            let scope = Some(machine.id.as_str());
            if let Ok(board) = api::read::<BoardResponse>(&api_on(scope, "/api/agents/board")).await
            {
                let entries = board
                    .agents
                    .into_iter()
                    .filter(|a| !a.builtin)
                    .map(|agent| CardEntry {
                        machine_id: Some(machine.id.clone()),
                        machine_name: Some(machine.name.clone()),
                        agent_access: true,
                        offline_status: None,
                        agent,
                    })
                    .collect();
                return Ok((entries, None));
            }
            if let Ok(dir) = api::read::<Directory>(&api_on(scope, "/api/agents")).await {
                let entries = dir
                    .agents
                    .iter()
                    .filter(|a| !a.builtin)
                    .map(|a| CardEntry {
                        machine_id: Some(machine.id.clone()),
                        machine_name: Some(machine.name.clone()),
                        agent_access: true,
                        offline_status: None,
                        agent: from_directory_agent(a),
                    })
                    .collect();
                return Ok((entries, None));
            }
            Ok((from_cached_machine(&machine), None))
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

    let cards = RwSignal::new(None::<Result<Vec<CardEntry>, String>>);
    let guide_id = RwSignal::new(None::<String>);
    let loading = RwSignal::new(false);
    let failed = RwSignal::new(false);
    let generation = RwSignal::new(0u32);
    let route_machine = StoredValue::new(route_machine);

    let paired_machines = move || {
        machines
            .and_then(|sig| sig.get())
            .and_then(Result::ok)
            .map(|m| m.machines)
            .unwrap_or_default()
    };

    let active_mode = Memo::new(move |_| {
        let paired = paired_machines();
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
                DeviceFilter::ThisDevice => fetch_machine_board(None).await,
                DeviceFilter::Remote(id) => match paired.into_iter().find(|m| m.id == id) {
                    Some(machine) => fetch_machine_board(Some(machine)).await,
                    None => Err("Paired machine not found.".into()),
                },
                DeviceFilter::All => {
                    let mut all = Vec::new();
                    let mut guide = None;
                    if let Ok((local, g)) = fetch_machine_board(None).await {
                        all.extend(local);
                        guide = g;
                    }
                    for machine in paired {
                        if let Ok((remote, _)) = fetch_machine_board(Some(machine)).await {
                            all.extend(remote);
                        }
                    }
                    Ok((all, guide))
                }
            };
            if generation.try_get_untracked() != Some(rev) {
                return;
            }
            loading.try_set(false);
            match result {
                Ok((rows, guide)) => {
                    failed.try_set(false);
                    guide_id.try_set(guide);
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
        let _ = active_mode.get();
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
        DeviceFilter::Remote(id) => paired_machines()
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
        DeviceFilter::Remote(id) => match paired_machines().into_iter().find(|m| m.id == id) {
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

    let remote = expect_context::<super::remote_guide::RemoteGuide>();
    let guide_link = Signal::derive(move || {
        if let DeviceFilter::Remote(id) = active_mode.get() {
            let guide = remote.on(&id)?;
            let href = crate::machine_scope::agent_on(Some(&id), &guide.id, &guide.name);
            return Some((href, guide.id, guide.name, guide.avatar_revision, Some(id)));
        }
        let from_dir = directory
            .and_then(|d| d.get())
            .and_then(Result::ok)
            .and_then(|d| d.guide)
            .filter(|g| !g.hidden);
        if let Some(g) = from_dir {
            let href = crate::workspace_route::agent_path(&g.id, Some(&g.name));
            return Some((href, g.id, g.name, g.avatar_revision, None));
        }
        guide_id.get().map(|id| {
            let href = crate::workspace_route::agent_path(&id, Some("Vulp"));
            (href, id, "Vulp".to_owned(), 0, None)
        })
    });

    let restore_busy = RwSignal::new(String::new());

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
            {crate::system::kit::error(lifecycle.error)}
            {move || {
                let show_device = active_mode.get() == DeviceFilter::All;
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
                        } else {
                            view! {
                                <nav class="agents-board__grid" aria-label="Choose agent">
                                    {visible_rows.into_iter().map(|entry| render_card(entry, lifecycle, show_device)).collect_view()}
                                </nav>
                            }.into_any()
                        };
                        let hidden_count = hidden_rows.len();
                        view! {
                            {grid}
                            <footer class="agents-board__footer">
                                <div class="agents-board__footer-guide">
                                    {move || guide_link.get().map(|(href, id, name, avatar_rev, machine)| {
                                        let avatar_view = if avatar_rev > 0 {
                                            let src = api_on(machine.as_deref(), &format!("/api/agents/{id}/avatar/image?v={avatar_rev}"));
                                            view! { <img src=src alt="" /> }.into_any()
                                        } else {
                                            crate::mascot::face(&name)
                                        };
                                        view! {
                                            <a class="agents-board__guide-pill" href=href>
                                                <span class="agents-board__guide-avatar" aria-hidden="true">{avatar_view}</span>
                                                <span>"Ask "<strong>{name}</strong></span>
                                                <span class="agents-board__guide-cta" aria-hidden="true">"→"</span>
                                            </a>
                                        }
                                    })}
                                </div>
                                {(hidden_count > 0).then(|| view! {
                                    <details class="agents-board__hidden">
                                        <summary class="agents-board__hidden-toggle"><span>{format!("{hidden_count} hidden")}</span><Icon name="chevron-down" /></summary>
                                        <div class="agents-board__hidden-list" role="region" aria-label="Hidden agents">
                                            {hidden_rows.into_iter().map(|entry| {
                                                let id = entry.agent.id.clone();
                                                let busy_id = id.clone();
                                                let name = entry.agent.name.clone();
                                                let rev = entry.agent.visibility_revision;
                                                let machine_id = entry.machine_id.clone();
                                                let can_manage = entry.agent_access;
                                                let href = page_on(machine_id.as_deref(), &format!("/agents/{id}"));
                                                let scoped = match &machine_id { Some(m) => lifecycle.on_machine(m.clone()), None => lifecycle };
                                                let stored_id = StoredValue::new(id.clone());
                                                let actions = can_manage.then(|| agent_profile::row_actions(scoped, id, name.clone(), true, rev, false));
                                                view! {
                                                    <div class="agents-board__hidden-row">
                                                        <a class="agents-board__hidden-link" href=href>
                                                            <span class="avatar bs-avatar agent-hidden-avatar" aria-hidden="true">{crate::mascot::face(&name)}</span>
                                                            <span class="agents-board__hidden-name">{name.clone()}</span>
                                                            {entry.machine_name.filter(|_| show_device).map(|d| view! { <span class="agent-card__device">{d}</span> })}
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
                                })}
                            </footer>
                        }.into_any()
                    }
                }
            }}
        </div></div></main>
    }
}
