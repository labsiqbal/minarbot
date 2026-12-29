use crate::{
    connection_ui::{self as ui, Menu, MenuItem, Select, UiAction},
    shell, workspace,
};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

mod conversations;
mod live;
#[cfg(feature = "workspace")]
pub use live::page;
pub(crate) mod management;
pub(crate) use management::Commands;

fn folder_access_hint(no_folders: bool) -> &'static str {
    if no_folders {
        "Add a folder to choose which agents can edit project files."
    } else {
        "Read only lets agents inspect files. Can edit also lets them create, change, and delete files."
    }
}

fn confirm_write(state: ui::Confirm, action: UiAction) {
    ui::confirm(
        state,
        "Grant project write access?",
        "Selected agents can create, change, and delete files in this project. Agents set to bypass permissions may also run commands that change files outside the project without asking you.",
        "Grant write access",
        false,
        action,
    );
}

fn bool_or_int<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Value::deserialize(deserializer)? {
        Value::Bool(flag) => Ok(flag),
        Value::Number(num) => Ok(num.as_i64().unwrap_or(0) != 0),
        _ => Ok(false),
    }
}

#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct CodegraphIndex {
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) files: u64,
    #[serde(default)]
    pub(crate) errors: u64,
}

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Project {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) archived: bool,
    #[serde(default)]
    pub(crate) revision: u64,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    members: Vec<Member>,
    pub(crate) sections: Vec<Section>,
    #[serde(default)]
    pub(crate) threads: Vec<Thread>,
    #[serde(default)]
    allow_installation_apps: bool,
    #[serde(default)]
    codegraph_index: Option<CodegraphIndex>,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Member {
    agent: String,
    write: bool,
}

/// What a waiting section or conversation asks the owner for.
#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Request {
    pub(crate) agent: String,
    /// The message that shows it.
    pub(crate) focus: String,
    pub(crate) kind: String,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Section {
    pub id: String,
    pub name: String,
    pub archived: bool,
    #[serde(default)]
    pub position: u64,
    #[serde(default)]
    pub activity: u64,
    #[serde(default)]
    pub read_position: u64,
    #[serde(default, deserialize_with = "bool_or_int")]
    pub needs_you: bool,
    #[serde(default)]
    pub(crate) requests: Vec<Request>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(crate) struct Thread {
    pub(crate) id: String,
    pub(crate) agent: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) folder: Option<String>,
    #[serde(default, deserialize_with = "bool_or_int")]
    pub(crate) needs_you: bool,
    #[serde(default)]
    pub(crate) requests: Vec<Request>,
    #[serde(default, deserialize_with = "bool_or_int")]
    pub(crate) archived: bool,
}

fn directory() -> impl Fn() -> Vec<shell::Agent> + Copy {
    let signal = use_context::<ReadSignal<Option<Result<shell::Directory, String>>>>();
    move || {
        signal
            .and_then(|signal| signal.get())
            .and_then(Result::ok)
            .map(|directory| directory.agents)
            .unwrap_or_default()
    }
}

use conversations::folder_browser;
pub(crate) use conversations::folder_browser_on;

fn avatar(agent: shell::Agent) -> impl IntoView {
    avatar_on(crate::machine_scope::current().as_deref(), agent)
}

pub(crate) fn avatar_on(machine: Option<&str>, agent: shell::Agent) -> impl IntoView {
    let src = (agent.avatar_revision > 0).then(|| {
        crate::machine_scope::api_on(
            machine,
            &format!(
                "/api/agents/{}/avatar/image?v={}",
                agent.id, agent.avatar_revision
            ),
        )
    });
    view! {
        <span class="avatar bs-avatar project-member-avatar" aria-hidden="true">
            {if let Some(src) = src {
                view! { <img src=src alt="" /> }.into_any()
            } else {
                crate::mascot::face(&agent.name)
            }}
        </span>
    }
}

const TABS: &[(&str, &str)] = &[
    ("overview", "Overview"),
    #[cfg(feature = "workspace")]
    ("memory", "Memory"),
    ("calendar", "Calendar"),
    ("apps", "Connected apps"),
    ("environment", "Environment"),
    #[cfg(feature = "workspace")]
    ("development", "Development"),
    ("mcp", "MCP"),
    ("skills", "Skills"),
];

fn overview(project: Project, displayed: live::Displayed) -> impl IntoView {
    let agents = directory();
    let icons = use_context::<shell::Icons>().unwrap_or_default();
    let hash = StoredValue::new(icons.hash);
    let chevron = StoredValue::new(icons.chevron);
    let folder_icon = StoredValue::new(icons.folder);
    document().set_title(&format!("{} · Minarbot", project.name));
    let edit_name = RwSignal::new(project.name.clone());
    let edit_description = RwSignal::new(project.description.clone());
    let edit_members = RwSignal::new(project.members.clone());
    let edit_folders = RwSignal::new(project.folders.clone());
    let folder_path = RwSignal::new(String::new());
    let editing = RwSignal::new(false);
    let browsing = RwSignal::new(false);
    let archived = project.archived;
    let machine = StoredValue::new(crate::machine_scope::current());
    let project = StoredValue::new(project);
    let project_url = project.with_value(|project| {
        crate::machine_scope::page_on(
            machine.get_value().as_deref(),
            &format!("/projects/{}", project.id),
        )
    });
    let current_tab = move || {
        if archived {
            return "overview";
        }
        window()
            .location()
            .search()
            .ok()
            .and_then(|query| {
                web_sys::UrlSearchParams::new_with_str(&query)
                    .ok()?
                    .get("projectTab")
            })
            .and_then(|id| TABS.iter().find(|(tab, _)| *tab == id).map(|(tab, _)| *tab))
            .unwrap_or("overview")
    };
    let tab = RwSignal::new(current_tab());
    let visible = shell::workspace_visible();
    let tabs = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        let id = tab.get();
        if visible.get() {
            if let Some(button) = tabs.get().and_then(|list| {
                list.query_selector(&format!("#project-{id}-tab"))
                    .ok()
                    .flatten()
            }) {
                let options = web_sys::ScrollIntoViewOptions::new();
                options.set_block(web_sys::ScrollLogicalPosition::Nearest);
                options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
                button.scroll_into_view_with_scroll_into_view_options(&options);
            }
        }
    });
    let project_url = StoredValue::new(project_url);
    let select_tab = move |next: &'static str| {
        if archived || next == tab.get_untracked() {
            return;
        }
        let mut url = project_url.get_value();
        if next != "overview" {
            url.push_str("?projectTab=");
            url.push_str(next);
        }
        if crate::router::push(&url) {
            tab.set(next);
        } else {
            let _ = window().location().assign(&url);
        }
    };
    let listener = window_event_listener(leptos::ev::popstate, move |_| tab.set(current_tab()));
    on_cleanup(move || listener.remove());
    let commands = expect_context::<Commands>();
    let busy = commands.journal.busy;
    let error = commands.journal.error;
    // Share pending requests but keep validation feedback inside the active form.
    let edit_error = RwSignal::new(String::new());
    let mut editor = commands;
    editor.journal.error = edit_error;
    let action = RwSignal::new("");
    let name = RwSignal::new(String::new());
    let member = RwSignal::new(String::new());
    let folder = RwSignal::new(
        project.with_value(|value| value.folders.first().cloned().unwrap_or_default()),
    );
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let updates = live::follow(
        displayed,
        project,
        live::Draft {
            name: edit_name,
            description: edit_description,
            members: edit_members,
            folders: edit_folders,
            open: editing,
        },
        action,
        tab,
        commands,
    );
    let conflict = updates.conflict;
    let locked = move || archived || conflict.get() || commands.journal.locked();
    let close_edit = move || {
        editing.set(false);
        browsing.set(false);
        edit_error.set(String::new());
    };
    let run = move |operation: &str, body: Value| {
        let commands = if editing.get_untracked() {
            editor
        } else {
            commands
        };
        let project_id = project.with_value(|project| project.id.clone());
        let done = if operation == "sections" {
            Some(Callback::new(move |_: Value| {
                if let Some(dialog) = dialog.get_untracked() {
                    dialog.close();
                }
            }))
        } else if operation == "thread" {
            let known = project.with_value(|project| {
                project
                    .threads
                    .iter()
                    .map(|thread| thread.id.clone())
                    .collect::<Vec<_>>()
            });
            Some(Callback::new(move |result: Value| {
                if let Some(thread) =
                    result["threads"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|thread| {
                            thread["id"]
                                .as_str()
                                .is_some_and(|id| !known.iter().any(|old| old == id))
                        })
                {
                    if let (Some(agent), Some(id)) =
                        (thread["agent"].as_str(), thread["id"].as_str())
                    {
                        crate::router::open(&crate::machine_scope::page_on(
                            machine.get_value().as_deref(),
                            &format!("/agents/{agent}/conversations/{id}"),
                        ));
                    }
                }
            }))
        } else {
            None
        };
        project.with_value(|project| {
            commands.execute(
                management::change_on(
                    machine.get_value().as_deref(),
                    &project_id,
                    project.revision,
                    operation,
                    body,
                ),
                done,
            )
        });
    };
    let addable = Signal::derive(move || {
        let mut rows = agents()
            .into_iter()
            .filter(|agent| {
                edit_members.with(|members| !members.iter().any(|entry| entry.agent == agent.id))
            })
            .map(|agent| (agent.id, agent.name))
            .collect::<Vec<_>>();
        rows.insert(0, (String::new(), "Add member...".into()));
        rows
    });
    let edit = move |browse: bool| {
        project.with_value(|value| {
            edit_name.set(value.name.clone());
            edit_description.set(value.description.clone());
            edit_members.set(value.members.clone());
            edit_folders.set(value.folders.clone());
        });
        folder_path.set(String::new());
        browsing.set(browse);
        editing.set(true);
    };
    let save = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if locked() {
            return;
        }
        let mut members = edit_members.get_untracked();
        let mut folders = edit_folders.get_untracked();
        let pending_folder = folder_path.get_untracked();
        let trimmed = pending_folder.trim();
        if !trimmed.is_empty()
            && folders.len() < 32
            && !folders.iter().any(|existing| existing == trimmed)
        {
            folders.push(trimmed.to_owned());
            edit_folders.set(folders.clone());
            folder_path.set(String::new());
        }
        if folders.is_empty() {
            members.iter_mut().for_each(|member| member.write = false);
        }
        let grant_write = project.with_value(|value| {
            members.iter().any(|member| {
                member.write
                    && (!value
                        .members
                        .iter()
                        .any(|old| old.agent == member.agent && old.write)
                        || folders.iter().any(|folder| !value.folders.contains(folder)))
            })
        });
        let body = json!({
                "name": edit_name.get_untracked(), "description": edit_description.get_untracked(),
                "members": members, "folders": folders, "confirmWrite": grant_write,
        });
        if grant_write {
            confirm_write(
                commands.confirmation,
                UiAction::new(move |()| run("edit", body.clone())),
            );
        } else {
            run("edit", body);
        }
    };
    let show = move |kind| {
        if locked() {
            return;
        }
        action.set(kind);
        name.set(String::new());
        if let Some(dialog) = dialog.get_untracked() {
            let _ = dialog.show_modal();
        }
    };
    let submit_form = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if locked() {
            return;
        }
        match action.get_untracked() {
            "sections" if !name.get_untracked().trim().is_empty() => {
                run("sections", json!({ "name": name.get_untracked() }))
            }
            "thread" if !member.get_untracked().is_empty() => {
                let raw = name.get_untracked();
                let title = raw.trim();
                let title = if title.is_empty() {
                    "New conversation"
                } else {
                    title
                };
                run(
                    "thread",
                    json!({ "name": title, "agent": member.get_untracked(), "folder": folder.get_untracked() }),
                )
            }
            _ => {}
        }
    };
    let member_name = move |id: &str| {
        agents()
            .into_iter()
            .find(|agent| agent.id == id)
            .map_or_else(|| "Agent".into(), |agent| agent.name)
    };
    let label = move || {
        if action.get() == "sections" {
            "New section"
        } else {
            "New conversation"
        }
    };
    #[cfg(feature = "workspace")]
    let calendar_panel = view! {
                <Show when=move || tab.get() == "calendar">
                    <div id="project-calendar-panel" class="k-tabs__panel" role="tabpanel" aria-labelledby="project-calendar-tab">
                        {crate::automation::project_calendar(project.with_value(|row| json!({"id":row.id,"archived":row.archived,"members":row.members})))}
                    </div>
                </Show>
    };
    #[cfg(not(feature = "workspace"))]
    let calendar_panel = ();
    let owned = crate::machine_scope::owned(machine.get_value());
    let routine_url = project.with_value(|row| format!("/routines?project={}&new=1", row.id));
    let new_routine = view! {
        <Show when=move || cfg!(feature = "workspace") && !archived && owned.get()>
            <a class="k-btn k-btn--md k-btn--secondary" href=routine_url.clone()><ui::Icon name="plus" />"New routine"</a>
        </Show>
    };
    let mcp_first_page = StoredValue::new(None);
    let apps_catalog = StoredValue::new(None);
    let environment_data = StoredValue::new(None);
    let items = if archived {
        vec![management::restore_item_on(
            commands,
            machine.get_value().as_deref(),
            project.get_value(),
        )]
    } else {
        vec![
            MenuItem::new(
                "Edit project",
                UiAction::new(move |()| {
                    select_tab("overview");
                    edit(false);
                }),
            ),
            management::archive_item_on(
                commands,
                machine.get_value().as_deref(),
                project.get_value(),
                "Archive project",
            ),
        ]
    };
    view! {
        <div class="page legacy is-wide"><div class="k-page bs-root project-home">
            <header class="k-page-head">
                {workspace::heading_text(project.with_value(|project| project.name.clone()), project.with_value(|project| project.description.clone()))}
                <div class="k-page-head__actions">
                    {new_routine}
                    <Menu label="Project menu" disabled=move || commands.journal.locked() items=items />
                </div>
            </header>
            {commands.recovery()}
            <div class="k-tabs">
                <div class="k-tabs__list" node_ref=tabs role="tablist" aria-label="Project sections"
                    on:keydown=move |event| crate::settings::move_focus(&event, "[role=tablist]", true)>
                    {TABS.iter().map(|&(id, label)| {
                        let selected = move || tab.get() == id;
                        view! {
                            <button type="button" class="k-tabs__tab" role="tab" id=format!("project-{id}-tab")
                                aria-controls=format!("project-{id}-panel") aria-selected=move || selected().to_string()
                                tabindex=move || if selected() { 0 } else { -1 }
                                disabled=archived && id != "overview"
                                data-state=move || if selected() { "active" } else { "inactive" }
                                on:click=move |_| select_tab(id)>{label}</button>
                        }
                    }).collect_view()}
                </div>
                {calendar_panel}
                {move || {
                    {
                        let id = tab.get();
                        let members = || project.with_value(|row| row.members.iter().map(|member| member.agent.clone()).collect::<Vec<_>>());
                        let project_id = || project.with_value(|row| row.id.clone());
                        let panel = match id {
                            "apps" => crate::connected_apps::scoped_panel(Some(crate::connected_apps::ProjectApps {
                                id: StoredValue::new(project_id()), members: StoredValue::new(members()),
                                inherited: project.with_value(|row| row.allow_installation_apps),
                                change: Callback::new(move |enabled| run("edit", json!({"allowInstallationApps":enabled,"confirmed":enabled}))),
                                locked: Signal::derive(locked),
                                catalog: apps_catalog,
                            })).into_any(),
                            #[cfg(feature = "workspace")]
                            "memory" => crate::memory::panel(crate::machine_scope::api(&format!("/api/projects/{}/memory",project_id())), false, archived, Callback::new(move |()|select_tab("overview"))).into_any(),
                            "environment" => crate::project_integrations::environment::panel(project_id(), archived, environment_data).into_any(),
                            #[cfg(feature = "workspace")]
                            "development" => crate::project_integrations::development::panel(project_id()).into_any(),
                            "mcp" => crate::mcp_connections::scoped_panel(Some(project_id()), Some(members()), Some(mcp_first_page)).into_any(),
                            "skills" => crate::skills_extras::project_skills_panel(project_id()).into_any(),
                            _ => return ().into_any(),
                        };
                        view! { <div id=format!("project-{id}-panel") class="k-tabs__panel" role="tabpanel" aria-labelledby=format!("project-{id}-tab")>{panel}</div> }.into_any()
                    }
                }}
            <div id="project-overview-panel" class="k-tabs__panel" role="tabpanel" aria-labelledby="project-overview-tab" hidden=move || tab.get() != "overview">
            {move || editing.get().then(|| view! {
            <ui::Modal title="Edit project".into() size="lg" busy=busy
                close=UiAction::new(move |()| close_edit())
                footer=Box::new(move || view! {
                    <button type="button" class="k-btn k-btn--md k-btn--secondary" disabled=busy on:click=move |_| close_edit()>"Cancel"</button>
                    <button type="submit" form="project-edit" class="k-btn k-btn--md k-btn--primary" disabled=locked>"Save project"</button>
                }.into_any())>
            <form id="project-edit" class="k-stack" on:submit=save
                on:input=move |_| edit_error.set(String::new())>
                {live::warning(conflict)}
                <section class="k-section">
                    <label class="k-field" for="edit-project-name"><span class="k-field__label">"Project name"</span><input id="edit-project-name" name="name" class="k-input" required maxlength="80" prop:value=edit_name readonly=locked on:input=move |event| edit_name.set(event_target_value(&event)) /></label>
                    <label class="k-field" for="edit-project-description"><span class="k-field__label">"Description"</span><textarea id="edit-project-description" name="description" class="k-input k-textarea" maxlength="2000" prop:value=edit_description readonly=locked on:input=move |event| edit_description.set(event_target_value(&event)) /></label>
                </section>
                <section class="k-section">
                    <div class="k-section__head"><h2 class="k-section__title">"Members"</h2></div>
                    <Show when=move || !edit_members.with(Vec::is_empty)>
                        <div class="k-card">{move || edit_members.get().into_iter().map(|member| {
                            let agent_id = member.agent.clone();
                            let agent = StoredValue::new(member.agent);
                            let profile = agents().into_iter().find(|row| agent.with_value(|id| id == &row.id));
                            let name = profile.as_ref().map_or_else(|| "Agent".to_owned(), |row| row.name.clone());
                            let select_id = format!("edit-project-access-{agent_id}");
                            view! {
                                <div class="k-row">
                                    <div class="k-row__main">
                                        {profile.map(|row| view! { <span class="k-row__leading">{avatar(row)}</span> })}
                                        <span class="k-row__text"><span class="k-row__title">{name.clone()}</span></span>
                                    </div>
                                    <div class="k-row__trailing">
                                        <span class="connection-select">
                                            <select id=select_id.clone() name=select_id class="k-input k-select" aria-label=format!("Access for {name}")
                                                disabled=move || locked() || edit_folders.with(Vec::is_empty)
                                                title=move || edit_folders.with(|f| f.is_empty()).then_some("Add a project folder first to configure file access")
                                                on:change=move |event| edit_members.update(|members| {
                                                    if let Some(member) = members.iter_mut().find(|entry| agent.with_value(|id| id == &entry.agent)) {
                                                        member.write = event_target_value(&event) == "write";
                                                    }
                                                })>
                                                <option selected=move || !member.write || edit_folders.with(Vec::is_empty) value="read">"Read only"</option>
                                                <option selected=move || member.write && !edit_folders.with(Vec::is_empty) value="write">"Can edit"</option>
                                            </select>
                                            <span class="k-select__chev"><ui::Icon name="chevron-down" /></span>
                                        </span>
                                        <button type="button" class="k-icon-btn" aria-label=format!("Remove {name} from project") disabled=locked
                                            on:click=move |_| edit_members.update(|members| members.retain(|entry| agent.with_value(|id| id != &entry.agent)))><ui::Icon name="close" /></button>
                                    </div>
                                </div>
                            }
                        }).collect_view()}</div>
                    </Show>
                    <Show when=move || addable.with(|rows| rows.len() > 1)>
                        <Select name="edit-project-member" label="Add project member" value=Signal::stored(String::new()) options=addable disabled=Signal::derive(locked)
                            change=Callback::new(move |agent: String| if !agent.is_empty() { edit_members.update(|members| members.push(Member { agent, write: !edit_folders.with_untracked(Vec::is_empty) })); }) />
                    </Show>
                    <p class="k-field__hint">{move || folder_access_hint(edit_folders.with(Vec::is_empty))}</p>
                </section>
                <section class="k-section">
                    <div class="k-section__head"><h2 class="k-section__title">"Folders"</h2></div>
                    <Show when=move || !editor.journal.locked() fallback=move || editor.recovery()>
                        <ui::ErrorNotice error=edit_error.into() />
                    </Show>
                    <Show when=move || !edit_folders.with(Vec::is_empty)>
                        <div class="k-card">{move || edit_folders.get().into_iter().map(|folder| {
                            let remove = folder.clone();
                            view! {
                                <div class="k-row">
                                    <div class="k-row__main"><span class="k-row__leading" inner_html=folder_icon.get_value()></span>
                                        <span class="k-row__text"><span class="k-row__title project-path">{folder.clone()}</span></span></div>
                                    <div class="k-row__trailing"><button type="button" class="k-icon-btn" disabled=locked aria-label=format!("Remove folder {folder}")
                                        on:click=move |_| {
                                            edit_folders.update(|folders| folders.retain(|path| path != &remove));
                                            edit_error.set(String::new());
                                        }><ui::Icon name="close" /></button></div>
                                </div>
                            }
                        }).collect_view()}</div>
                    </Show>
                    <label class="k-field" for="edit-project-folder-path"><span class="k-field__label">"Add existing folder"</span>
                        <input id="edit-project-folder-path" name="folder_path" class="k-input" placeholder="/home/you/work/project" prop:value=folder_path readonly=locked on:input=move |event| folder_path.set(event_target_value(&event)) /></label>
                    <div class="k-row-actions">
                        <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=move || locked() || folder_path.with(|path| path.trim().is_empty()) || edit_folders.with(|folders| folders.len() >= 32)
                            on:click=move |_| {
                                let path = folder_path.get_untracked();
                                let trimmed = path.trim().to_owned();
                                if !trimmed.is_empty() {
                                    edit_folders.update(|folders| { if !folders.contains(&trimmed) && folders.len() < 32 { folders.push(trimmed); } });
                                }
                                folder_path.set(String::new());
                            }><ui::Icon name="plus" />"Add folder"</button>
                        <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=locked on:click=move |_| browsing.set(true)>"Browse folders"</button>
                    </div>
                    <Show when=move || browsing.get()>
                        {folder_browser(Callback::new(move |picked: String| {
                            let trimmed = picked.trim().to_owned();
                            if !trimmed.is_empty() {
                                edit_folders.update(|folders| {
                                    if !folders.contains(&trimmed) && folders.len() < 32 {
                                        folders.push(trimmed);
                                    }
                                });
                            }
                            folder_path.set(String::new());
                        }), browsing)}
                    </Show>
                </section>
            </form>
            </ui::Modal>
            })}
            <section class="k-section">
                <div class="k-section__head"><h2 class="k-section__title">"Members"</h2>
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=locked on:click=move |_| edit(false)>"Manage members & folders"</button></div>
                <div class="k-card">{move || updates.access.with(|(members, has_folders)| {
                    if members.is_empty() { return view! { <div class="k-empty"><div class="k-empty__title">"No members yet"</div></div> }.into_any(); }
                    members.iter().map(|member| {
                        let agent = agents().into_iter().find(|agent| agent.id == member.agent);
                        let name = agent.as_ref().map_or_else(|| "Agent".into(), |agent| agent.name.clone());
                        let (badge, tip) = if !*has_folders {
                            (
                                if member.write { "Can edit · no folder" } else { "Read only · no folder" },
                                Some("Add a project folder so this permission applies to project files."),
                            )
                        } else if member.write {
                            ("Can edit", None)
                        } else {
                            ("Read only", None)
                        };
                        view! { <div class="k-row"><div class="k-row__main">
                            {agent.map(|agent| view! { <span class="k-row__leading">{avatar(agent)}</span> })}
                            <span class="k-row__text"><span class="k-row__title">{name}</span></span>
                        </div><span class="k-row__trailing"><span class="k-badge is-neutral" title=tip>{badge}</span></span></div> }
                    }).collect_view().into_any()
                })}</div>
            </section>
            <section class="k-section">
                <div class="k-section__head"><h2 class="k-section__title">"Folders"</h2>
                    <div class="k-section__actions">
                        {project.with_value(|project| project.codegraph_index.as_ref().filter(|idx| idx.state != "noFolders").map(|idx| {
                            let (tone, label) = if idx.errors > 0 {
                                ("is-danger", format!("CodeGraph: {} errors", idx.errors))
                            } else if idx.state == "ready" {
                                let unit = if idx.files == 1 { "file" } else { "files" };
                                ("is-success", format!("CodeGraph: Ready ({} {unit})", idx.files))
                            } else if idx.state == "indexing" || idx.state == "running" {
                                ("is-warn", "CodeGraph: Indexing…".to_owned())
                            } else {
                                ("is-neutral", format!("CodeGraph: {}", if idx.state.is_empty() { "Idle" } else { &idx.state }))
                            };
                            let tip = format!("CodeGraph index state: {}, {} files indexed, {} errors", idx.state, idx.files, idx.errors);
                            view! { <span class=format!("k-badge {tone}") title=tip>{label}</span> }
                        }))}
                        <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=locked on:click=move |_| edit(true)>
                            <crate::connection_ui::Icon name="plus" />"Add folder"</button>
                    </div>
                </div>
                {project.with_value(|project| if project.folders.is_empty() {
                    view! { <p class="k-field__hint">"No folders"</p> }.into_any()
                } else {
                    view! { <div class="k-card">{project.folders.iter().enumerate().map(|(index, path)| view! {
                        <div class="k-row"><div class="k-row__main"><span class="k-row__leading" inner_html=folder_icon.get_value()></span><span class="k-row__text">
                            <span class="k-row__title project-path">{path.clone()}</span>
                            <span class="k-row__meta">{if index == 0 { "Default folder for sections" } else { "Available to project sections and conversations" }}</span>
                        </span></div></div>
                    }).collect_view()}</div> }.into_any()
                })}
            </section>
            <section class="k-section">
                <div class="k-section__head"><h2 class="k-section__title">"Sections"</h2>
                    <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=locked on:click=move |_| show("sections")>
                        <crate::connection_ui::Icon name="plus" />"New section"</button></div>
                <p class="k-field__hint">"Use sections for separate discussions. Save decisions in project memory so every section can catch up."</p>
                <div class="k-card">{project.with_value(|project| project.sections.iter().map(|section| {
                    let room_href = crate::machine_scope::page_on(
                        machine.get_value().as_deref(),
                        &format!("/rooms/{}", section.id),
                    );
                    let needs_you = shell::needs_you(machine.get_value(), section.id.clone(), section.needs_you);
                    view! {
                    <div class="k-row is-clickable project-section"><a class="k-row__main" href=room_href>
                        <span class="k-row__leading" inner_html=hash.get_value()></span><span class="k-row__text">
                        <span class="k-row__title">{section.name.clone()}</span>
                        {section.archived.then(|| view! { <span class="k-row__meta">"Archived"</span> })}
                    </span>{move || needs_you.get().then(|| view! { <span class="k-badge is-warn">"Needs you"</span> })}
                    <span class="k-row__chev" inner_html=chevron.get_value()></span></a>
                    <div class="project-section__actions">{management::section_menu_on(commands, machine.get_value(), project.clone(), section.clone())}</div>
                    </div>
                }}).collect_view())}</div>
            </section>
            {conversations::section(
                project,
                commands,
                folder,
                locked,
                member_name,
                Callback::new(move |()| {
                    if project.with_value(|project| project.members.is_empty()) {
                        edit(false);
                    } else {
                        show("thread");
                    }
                }),
            )}
            <Show when=move || visible.get() && tab.get() == "overview" && !folder.with(String::is_empty)>
                {move || crate::project_integrations::git::panel(StoredValue::new(project.with_value(|row| row.id.clone())), folder.get())}
            </Show>
            </div></div>
            <dialog class="k-dialog bs-root project-dialog" aria-labelledby="project-dialog-title" node_ref=dialog
                on:close=move |_| { action.try_set(""); }>
                <div class="k-dialog__head"><h2 id="project-dialog-title" class="k-dialog__title">{label}</h2></div>
                <form class="k-dialog__body k-stack" id="project-action" on:submit=submit_form>
                    {live::warning(conflict)}
                    <Show when=move || !error.with(String::is_empty)><ui::Alert>{error}</ui::Alert></Show>
                    <label class="k-field" for="project-section-name" hidden=move || action.get() != "sections"><span class="k-field__label">"Section name"</span>
                        <input id="project-section-name" name="section_name" class="k-input" required=move || action.get() == "sections" maxlength="80" prop:value=name on:input=move |event| name.set(event_target_value(&event)) /></label>
                    <label class="k-field" for="project-thread-title" hidden=move || action.get() != "thread"><span class="k-field__label">"Title" <span class="k-field__optional">"(optional)"</span></span>
                        <input id="project-thread-title" name="thread_title" class="k-input" maxlength="80" placeholder="Auto-titled from first message" prop:value=name on:input=move |event| name.set(event_target_value(&event)) /></label>
                    <label class="k-field" for="project-thread-agent" hidden=move || action.get() != "thread"><span class="k-field__label">"Agent"</span>
                        <span class="connection-select"><select id="project-thread-agent" name="agent" class="k-input k-select" required=move || action.get() == "thread" prop:value=member on:change=move |event| member.set(event_target_value(&event))>
                            <option value="">"Choose agent"</option>
                            {move || project.with_value(|project| project.members.iter().map(|agent| view! { <option value=agent.agent.clone()>{member_name(&agent.agent)}</option> }).collect_view())}
                        </select><span class="k-select__chev"><ui::Icon name="chevron-down" /></span></span></label>
                    <label class="k-field" for="project-thread-folder" hidden=move || action.get() != "thread" || project.with_value(|project| project.folders.len() < 2)>
                        <span class="k-field__label">"Conversation folder"</span><span class="connection-select"><select id="project-thread-folder" name="folder" class="k-input k-select" prop:value=folder on:change=move |event| folder.set(event_target_value(&event))>
                            {project.with_value(|project| project.folders.iter().map(|path| view! { <option value=path.clone()>{path.clone()}</option> }).collect_view())}
                        </select><span class="k-select__chev"><ui::Icon name="chevron-down" /></span></span>
                    </label>
                </form>
                <div class="k-dialog__foot"><button type="button" class="k-btn k-btn--md k-btn--secondary" on:click=move |_| {
                    if let Some(dialog) = dialog.get_untracked() { dialog.close(); }
                }>"Cancel"</button><button type="submit" form="project-action" class="k-btn k-btn--md k-btn--primary" disabled=locked>
                    {move || if action.get() == "sections" { "Create section" } else { "Create conversation" }}
                </button></div>
            </dialog>
        </div></div>
    }
}
