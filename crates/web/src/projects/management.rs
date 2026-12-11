use super::{folder_browser_on, Project, Section as ProjectSection};
use crate::{
    api,
    connection_ui::*,
    machine_scope::{api_on, page_on},
    settings_recovery::{Command, Journal, UUID},
    shell,
};
use leptos::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone, Copy)]
pub struct Commands {
    pub journal: Journal,
    pub confirmation: Confirm,
    pub version: RwSignal<u64>,
    pub create: RwSignal<bool>,
    pub create_machine: RwSignal<Option<String>>,
    name: RwSignal<Option<NameDialog>>,
    refresh: UiAction,
}

#[derive(Clone)]
struct NameDialog {
    path: String,
    revision: u64,
    title: &'static str,
    name: String,
}

fn split_machine_api(path: &str) -> (Option<String>, String) {
    if let Some(rest) = path.strip_prefix("/api/machines/") {
        if let Some((machine, tail)) = rest.split_once("/forward/") {
            return (Some(machine.to_owned()), format!("/api/{tail}"));
        }
    }
    (None, path.to_owned())
}

impl Commands {
    pub fn new(refresh: UiAction) -> Self {
        Self {
            journal: Journal::new("minarbot:project-command", 160_000, |command| {
                command.valid(
                    &format!(
                        "^/api/(machines/{UUID}/forward/)?projects(/{UUID}/(edit|archive|restore|delete|thread|sections(/{UUID}/edit)?))?$"
                    ),
                    &[
                        "revision",
                        "name",
                        "description",
                        "folders",
                        "members",
                        "confirmWrite",
                        "agent",
                        "folder",
                        "codegraphEnabled",
                        "allowInstallationApps",
                        "confirmed",
                        "archived",
                        "position",
                    ],
                )
            }),
            confirmation: Confirm::new(None),
            version: RwSignal::new(0),
            create: RwSignal::new(false),
            create_machine: RwSignal::new(None),
            name: RwSignal::new(None),
            refresh,
        }
    }

    pub fn open_create(self, machine: Option<String>) {
        self.create_machine.set(machine);
        self.create.set(true);
    }

    pub fn execute(self, command: Command, done: Option<Callback<Value>>) {
        let (target_machine, local_path) = split_machine_api(&command.path);
        let create = local_path == "/api/projects";
        let archived = local_path
            .strip_suffix("/archive")
            .and_then(|path| path.strip_prefix("/api/projects/"))
            .map(str::to_owned);
        self.journal.run(command, None, move |result| {
            let Some(result) = result else {
                return;
            };
            self.name.set(None);
            self.version.update(|version| *version += 1);
            self.refresh.run(());
            let scope = target_machine.as_deref();
            if create {
                self.create.set(false);
                self.create_machine.set(None);
                if let Some(channel) = result["channel"]
                    .as_str()
                    .filter(|id| crate::workspace_route::valid_id(id))
                {
                    crate::router::open(&page_on(scope, &format!("/rooms/{channel}")));
                }
            }
            if archived.is_some_and(|id| {
                let path = window().location().pathname().unwrap_or_default();
                path == page_on(scope, &format!("/projects/{id}"))
                    || result["sections"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|row| {
                            row["id"].as_str().is_some_and(|section| {
                                path == page_on(scope, &format!("/rooms/{section}"))
                            })
                        })
                    || result["threads"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|row| {
                            let (Some(agent), Some(thread)) =
                                (row["agent"].as_str(), row["id"].as_str())
                            else {
                                return false;
                            };
                            path == page_on(
                                scope,
                                &format!("/agents/{agent}/conversations/{thread}"),
                            )
                        })
            }) {
                crate::router::open(&page_on(scope, "/agents"));
            }
            if let Some(done) = done {
                done.run(result);
            }
        });
    }

    pub fn recovery(self) -> impl IntoView {
        let journal = self.journal;
        view! {
            <ErrorNotice error=journal.error.into() retry=self.refresh label="Reload projects" />
            <Show when=move || journal.invalid.get() || journal.pending.with(Option::is_some)>
                <Show when=move || journal.busy.get() fallback=move || view! {
                    <Alert tone="warn" actions=Box::new(move || view! {
                        <Show when=move || journal.pending.with(Option::is_some)>
                            <Button size="sm" label="Retry project change" click=UiAction::new(move |()| {
                                if let Some(command) = journal.pending.get_untracked() { self.execute(command, None); }
                            }) />
                        </Show>
                        <Button size="sm" label="Clear request" click=UiAction::new(move |()| {
                            confirm(self.confirmation, "Clear project request?",
                                "Check project state first. Changes already saved and folders already created remain. Clearing this request does not undo them.",
                                "Clear request", false, UiAction::new(move |()| {
                                    journal.discard(self.refresh);
                                    self.version.update(|version| *version += 1);
                                }));
                        }) />
                    }.into_any())>
                        {move || if journal.invalid.get() { "Saved project request could not be read" } else { "Project change is not confirmed" }}
                    </Alert>
                }><span class="k-progress" role="status"><span class="k-spinner" aria-hidden="true"></span>"Applying change..."</span></Show>
            </Show>
        }
    }

    pub fn dialogs(self, root: Signal<String>) -> impl IntoView {
        #[cfg(not(feature = "hub"))]
        let create = move || {
            self.create.get().then(|| {
                crate::lazy_view::load("new project dialog", move || {
                    create_dialog(self, root, None)
                })
            })
        };
        #[cfg(feature = "hub")]
        let (create, _) = ((), root);
        view! {
            {create}
            {move || self.name.get().map(|dialog| name_dialog(self, dialog))}
            <ConfirmDialog state=self.confirmation />
        }
    }
}

#[cfg(not(feature = "hub"))]
#[leptos::wasm_split::wasm_split(project_dialog, wasm_split_path = leptos::wasm_split, fallible)]
fn create_dialog(
    commands: Commands,
    root: Signal<String>,
    setup: Option<(String, UiAction, UiAction)>,
) -> crate::lazy_view::ChunkView {
    Ok(create_project(commands, root, setup).into_any())
}

#[cfg(feature = "workspace")]
pub(crate) fn setup_form(agent: String, back: UiAction, skip: UiAction) -> impl IntoView {
    let commands = expect_context::<Commands>();
    let projects = query::<Value>(|| "/api/projects".into());
    let root = Signal::derive(move || {
        projects.data.with(|data| {
            data.as_ref()
                .and_then(|data| data["root"].as_str())
                .unwrap_or_default()
                .to_owned()
        })
    });
    crate::lazy_view::load("new project form", move || {
        create_dialog(commands, root, Some((agent.clone(), back, skip)))
    })
}

pub fn change_on(
    machine: Option<&str>,
    project: &str,
    revision: u64,
    operation: &str,
    mut body: Value,
) -> Command {
    body["revision"] = json!(revision);
    Command::new(
        api_on(machine, &format!("/api/projects/{project}/{operation}")),
        body,
    )
}

fn name_dialog(commands: Commands, dialog: NameDialog) -> impl IntoView {
    let value = RwSignal::new(dialog.name);
    let first_focus = RwSignal::new(true);
    let title = dialog.title;
    let close = UiAction::new(move |()| commands.name.set(None));
    let locked = move || commands.journal.locked();
    view! {
        <Modal title=title.into() busy=commands.journal.busy close=close footer=Box::new(move || view! {
            <Button label="Cancel" disabled=commands.journal.busy click=close />
            <Button label=if title == "New section" { "Create section" } else { "Save name" }
                busy=commands.journal.busy variant="primary" submit=true form="project-name-form"
                disabled=move || locked() || value.with(|name| name.trim().is_empty()) />
        }.into_any())>
            <form id="project-name-form" class="k-stack" on:submit=move |event: web_sys::SubmitEvent| {
                event.prevent_default();
                if locked() { return; }
                commands.execute(Command::new(dialog.path.clone(), json!({"revision":dialog.revision, "name":value.get_untracked()})), None);
            }>
                <Field label=if title == "Rename project" { "Project name" } else { "Section name" } name="project-name">
                    <input class="k-input" id="project-name" name="name" required maxlength="80" prop:value=value disabled=locked
                        on:focus=move |event| {
                            if first_focus.get_untracked() {
                                first_focus.set(false);
                                let input = event_target::<web_sys::HtmlInputElement>(&event);
                                request_animation_frame(move || {
                                    if input.matches(":focus").is_ok_and(|focused| focused) {
                                        input.select();
                                    }
                                });
                            }
                        }
                        on:input=move |event| value.set(event_target_value(&event)) />
                </Field>
                {commands.recovery()}
            </form>
        </Modal>
    }
}

pub fn archive_item_on(
    commands: Commands,
    machine: Option<&str>,
    project: Project,
    label: &'static str,
) -> MenuItem {
    let command = change_on(
        machine,
        &project.id,
        project.revision,
        "archive",
        json!({"confirmed":true}),
    );
    MenuItem::new(label, UiAction::new(move |()| {
        let command = command.clone();
        confirm(commands.confirmation, format!("Archive project {}?", project.name),
            "Sections and conversations become read-only. History, members, folder settings, and files stay saved.",
            "Archive project", true, UiAction::new(move |()| commands.execute(command.clone(), None)));
    })).danger()
}

pub fn restore_item_on(commands: Commands, machine: Option<&str>, project: Project) -> MenuItem {
    let command = change_on(
        machine,
        &project.id,
        project.revision,
        "restore",
        json!({"confirmed":true}),
    );
    MenuItem::new(
        "Restore project",
        UiAction::new(move |()| {
            let command = command.clone();
            confirm(
                commands.confirmation,
                format!("Restore project {}?", project.name),
                "The project returns to the sidebar.",
                "Restore project",
                false,
                UiAction::new(move |()| commands.execute(command.clone(), None)),
            );
        }),
    )
}

pub fn project_menu_on(
    commands: Commands,
    machine: Option<String>,
    project: Project,
) -> impl IntoView {
    let id = project.id.clone();
    let revision = project.revision;
    let scope = machine.as_deref();
    let new_section = NameDialog {
        path: api_on(scope, &format!("/api/projects/{id}/sections")),
        revision,
        title: "New section",
        name: String::new(),
    };
    let rename = NameDialog {
        path: api_on(scope, &format!("/api/projects/{id}/edit")),
        revision,
        title: "Rename project",
        name: project.name.clone(),
    };
    let settings_href = page_on(scope, &format!("/projects/{id}"));
    let label = format!("Menu project {}", project.name);
    let items = if project.archived {
        vec![restore_item_on(commands, scope, project)]
    } else {
        vec![
            MenuItem::new(
                "Open project",
                UiAction::new(move |()| {
                    crate::router::open(&settings_href);
                }),
            ),
            MenuItem::new(
                "New section",
                UiAction::new(move |()| commands.name.set(Some(new_section.clone()))),
            ),
            MenuItem::new(
                "Rename",
                UiAction::new(move |()| commands.name.set(Some(rename.clone()))),
            ),
            archive_item_on(commands, scope, project, "Archive"),
        ]
    };
    view! { <Menu label=label items=items disabled=move || commands.journal.locked() /> }
}

pub fn section_menu_on(
    commands: Commands,
    machine: Option<String>,
    project: Project,
    section: ProjectSection,
) -> impl IntoView {
    let scope = machine.as_deref();
    let op = format!("sections/{}/edit", section.id);
    let label = format!("Menu section {} in {}", section.name, project.name);
    let active: Vec<_> = project
        .sections
        .iter()
        .filter(|row| !row.archived)
        .collect();
    let index = active.iter().position(|row| row.id == section.id);
    let archived = section.archived;
    let status = if archived {
        "Restore section"
    } else {
        "Archive section"
    };
    let command = change_on(
        scope,
        &project.id,
        project.revision,
        &op,
        json!({"archived": !archived}),
    );
    let toggle = MenuItem::new(
        status,
        UiAction::new(move |()| {
            confirm(
                commands.confirmation,
                format!("{status} {}?", section.name),
                if archived {
                    "The section returns to the sidebar."
                } else {
                    "History, memory, and files stay saved. View archived sections from project home."
                },
                status,
                !archived,
                UiAction::new({
                    let command = command.clone();
                    move |()| commands.execute(command.clone(), None)
                }),
            );
        }),
    );
    let mut items = Vec::new();
    if let Some(index) = index {
        let rename = NameDialog {
            path: api_on(scope, &format!("/api/projects/{}/{op}", project.id)),
            revision: project.revision,
            title: "Rename section",
            name: active[index].name.clone(),
        };
        items.push(MenuItem::new(
            "Rename section",
            UiAction::new(move |()| commands.name.set(Some(rename.clone()))),
        ));
        for (label, neighbor) in [
            (
                "Move section up",
                index.checked_sub(1).and_then(|i| active.get(i)),
            ),
            ("Move section down", active.get(index + 1)),
        ] {
            let cmd = neighbor.map(|row| {
                change_on(
                    scope,
                    &project.id,
                    project.revision,
                    &op,
                    json!({"position":row.position}),
                )
            });
            let disabled = cmd.is_none();
            items.push(MenuItem::new(
                label,
                UiAction::new(move |()| {
                    if let Some(command) = cmd.clone() {
                        commands.execute(command, None);
                    }
                }),
            ));
            if let Some(item) = items.last_mut() {
                item.disabled = disabled.into();
            }
        }
    }
    items.push(if archived { toggle } else { toggle.danger() });
    view! { <Menu label=label items=items disabled=move || project.archived || commands.journal.locked() /> }
}

#[derive(Clone)]
struct Folder {
    id: u32,
    existing: RwSignal<String>,
    mode: RwSignal<String>,
    browse: RwSignal<bool>,
}

fn create_project(
    commands: Commands,
    root: Signal<String>,
    setup: Option<(String, UiAction, UiAction)>,
) -> impl IntoView {
    let target_machine = if setup.is_some() {
        None
    } else {
        commands.create_machine.get_untracked()
    };
    let remote_root = RwSignal::new(String::new());
    let remote_agents = RwSignal::new(Vec::<shell::Agent>::new());
    if let Some(ref m) = target_machine {
        let projects_url = api_on(Some(m), "/api/projects");
        let agents_url = api_on(Some(m), "/api/agents");
        leptos::task::spawn_local(async move {
            if let Ok(value) = api::read::<Value>(&projects_url).await {
                if let Some(path) = value["root"].as_str() {
                    remote_root.try_set(path.to_owned());
                }
            }
            if let Ok(dir) = api::read::<shell::Directory>(&agents_url).await {
                remote_agents.try_set(dir.agents);
            }
        });
    }
    let machine = StoredValue::new(target_machine);
    let effective_root = Signal::derive(move || {
        if machine.with_value(Option::is_some) {
            remote_root.get()
        } else {
            root.get()
        }
    });
    let available_agents = Signal::derive(move || {
        if machine.with_value(Option::is_some) {
            remote_agents.get()
        } else {
            local_agents()
        }
    });
    let modal_title = machine.with_value(|m| match m {
        Some(id) => use_context::<ReadSignal<Option<Result<shell::Machines, String>>>>()
            .and_then(|sig| sig.get_untracked())
            .and_then(Result::ok)
            .and_then(|list| list.machines.into_iter().find(|row| &row.id == id))
            .map_or_else(
                || "New project".to_owned(),
                |row| format!("New project on {}", row.name),
            ),
        None => "New project".to_owned(),
    });
    let name = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let folders = RwSignal::new(Vec::<Folder>::new());
    let next_folder = RwSignal::new(0_u32);
    let members = RwSignal::new(
        setup
            .as_ref()
            .map(|(agent, _, _)| super::Member {
                agent: agent.clone(),
                write: false,
            })
            .into_iter()
            .collect::<Vec<_>>(),
    );
    let locked = move || commands.journal.locked();
    let close = UiAction::new(move |()| {
        commands.create.set(false);
        commands.create_machine.set(None);
    });
    let needed = Signal::derive(move || {
        let mut rows: Vec<(String, String)> = available_agents
            .get()
            .into_iter()
            .filter(|agent| {
                !members.with(|members| members.iter().any(|member| member.agent == agent.id))
            })
            .map(|agent| (agent.id, agent.name))
            .collect();
        rows.insert(0, (String::new(), "Add member...".into()));
        rows
    });
    let inline = setup.is_some();
    let (back, cancel) = match setup {
        Some((_, back, skip)) => (Some(back), skip),
        None => (None, close),
    };
    let actions = move || {
        view! {
            {back.map(|back| view! { <Button label="Back" disabled=commands.journal.busy click=back /> })}
            <Button label=if inline { "Skip" } else { "Cancel" } disabled=commands.journal.busy click=cancel />
            <Button label="Create project" variant="primary" form="new-project" submit=true busy=commands.journal.busy
                disabled=move || locked() || name.with(|name| name.trim().is_empty()) />
        }
    };
    let body = view! {
            <form id="new-project" class="k-stack" on:submit=move |event: web_sys::SubmitEvent| {
                event.prevent_default();
                if locked() { return; }
                let members = members.get_untracked();
                let write = members.iter().any(|member| member.write);
                let folders = folders.with_untracked(|folders| folders.iter().map(|folder| {
                    if folder.mode.with_untracked(|mode| mode == "new") { json!({"mode":"new"}) }
                    else { json!({"mode":"existing", "path":folder.existing.get_untracked()}) }
                }).collect::<Vec<_>>());
                let endpoint = api_on(machine.get_value().as_deref(), "/api/projects");
                let command = Command::new(endpoint, json!({"name":name.get_untracked(), "description":description.get_untracked(),
                    "folders":folders, "members":members, "confirmWrite":write}));
                if write {
                    confirm(commands.confirmation, "Grant project write access?",
                        "Selected agents can create, change, and delete files in these folders while working in this project. Archiving the project keeps folder contents.",
                        "Grant write access", false, UiAction::new(move |()| commands.execute(command.clone(), None)));
                } else { commands.execute(command, None); }
            }>
                <Field label="Project name" name="new-project-name">
                    <input class="k-input" id="new-project-name" name="name" required maxlength="80" disabled=locked prop:value=name
                        on:input=move |event| name.set(event_target_value(&event)) />
                </Field>
                <Field label="Description" name="new-project-description" optional=true>
                    <textarea class="k-input k-textarea" id="new-project-description" name="description" maxlength="2000" disabled=locked prop:value=description
                        on:input=move |event| description.set(event_target_value(&event))></textarea>
                </Field>
                <Section title="Folders">
                    {move || folders.get().into_iter().enumerate().map(|(index, folder)| {
                        let number = index + 1;
                        let Folder { id, mode, existing, browse } = folder;
                        let label = format!("Folder {number}");
                        let input = format!("project-folder-{id}");
                        let mode_label = format!("{input}-mode");
                        let mode_for = mode_label.clone();
                        let mode_name = mode_label.clone();
                        view! { <div class="k-stack project-folder">
                            <div class="project-folder__row">
                                <label class="k-field" for=mode_for><span class="k-field__label">{label.clone()}</span>
                                    <span class="connection-select">
                                        <select class="k-input k-select" id=mode_label name=mode_name disabled=locked prop:value=mode on:change=move |event| {
                                            mode.set(event_target_value(&event)); existing.set(String::new()); browse.set(false);
                                        }><option value="new">"Create a new folder"</option><option value="existing">"Use an existing folder"</option></select>
                                        <span class="k-select__chev"><Icon name="chevron-down" /></span>
                                    </span>
                                </label>
                                <button type="button" class="k-icon-btn" aria-label=format!("Remove folder {number}") disabled=locked
                                    on:click=move |_| folders.update(|rows| rows.retain(|row| row.id != id))><Icon name="close" /></button>
                            </div>
                            <Show when=move || mode.with(|mode| mode == "existing") fallback=move || view! {
                                <p class="k-field__hint">"Creates a private folder under "<span class="project-path">{effective_root}</span>"."</p>
                            }>
                                <label class="k-field" for=input.clone()><span class="k-field__label">{format!("Existing folder path {number}")}</span>
                                    <input id=input.clone() name=input.clone() class="k-input" required placeholder="/home/you/work/project" disabled=locked
                                        prop:value=existing on:input=move |event| existing.set(event_target_value(&event)) />
                                </label>
                                <div><Button label="Browse folders" size="sm" disabled=locked click=UiAction::new(move |()| browse.set(true)) /></div>
                                <Show when=move || browse.get()>{move || folder_browser_on(machine.get_value(), Callback::new(move |picked| existing.set(picked)), browse)}</Show>
                            </Show>
                        </div> }
                    }).collect_view()}
                    <div><Button label="Add folder" size="sm" icon="plus" disabled=move || locked() || folders.with(|folders| folders.len() >= 32)
                        click=UiAction::new(move |()| {
                            let id = next_folder.get_untracked();
                            next_folder.set(id + 1);
                            let mode = if folders.with_untracked(Vec::is_empty) { "new" } else { "existing" };
                            folders.update(|folders| folders.push(Folder {
                                id, mode: RwSignal::new(mode.into()), existing: RwSignal::new(String::new()), browse: RwSignal::new(false),
                            }));
                        }) /></div>
                </Section>
                <Section title="Members">
                    <div class="k-stack">
                        {move || {
                            let rows = members.get();
                            (!rows.is_empty()).then(|| view! { <div class="k-card">{rows.into_iter().map(|member| {
                                let select_id = format!("new-project-access-{}", member.agent);
                                let id = StoredValue::new(member.agent);
                                let agent = available_agents.get().into_iter().find(|agent| id.with_value(|id| id == &agent.id));
                                let name = agent.as_ref().map_or_else(|| "Agent".into(), |agent| agent.name.clone());
                                let initial = Signal::stored(if member.write { "write".to_owned() } else { "read".to_owned() });
                                let scope = machine.get_value();
                                view! { <div class="k-row">
                                    <div class="k-row__main">
                                        {agent.map(|agent| view! { <span class="k-row__leading">{super::avatar_on(scope.as_deref(), agent)}</span> })}
                                        <span class="k-row__text"><span class="k-row__title">{name.clone()}</span></span></div>
                                    <div class="k-row__trailing">
                                        <span class="connection-select">
                                            <select id=select_id.clone() name=select_id class="k-input k-select" aria-label=format!("Access for {name}") prop:value=initial
                                                disabled=move || locked() || folders.with(Vec::is_empty)
                                                title=move || folders.with(|f| f.is_empty()).then_some("Add a project folder first to configure file access")
                                                on:change=move |event| members.update(|members| {
                                                    if let Some(row) = members.iter_mut().find(|row| id.with_value(|id| id == &row.agent)) {
                                                        row.write = event_target_value(&event) == "write";
                                                    }
                                                })><option value="read">"Read only"</option><option value="write">"Can edit"</option></select>
                                            <span class="k-select__chev"><Icon name="chevron-down" /></span>
                                        </span>
                                        <button class="k-icon-btn" type="button" aria-label=format!("Remove {name} from project")
                                            disabled=locked on:click=move |_| members.update(|rows| rows.retain(|row| id.with_value(|id| id != &row.agent)))><Icon name="close" /></button>
                                    </div>
                                </div> }
                            }).collect_view()}</div> })
                        }}
                        <Show when=move || needed.with(|rows| rows.len() > 1)>
                            <Select name="add-project-member" label="Add project member" value=Signal::stored(String::new()) options=needed disabled=locked
                                change=Callback::new(move |agent: String| {
                                    if !agent.is_empty() { members.update(|rows| rows.push(super::Member {agent, write:true})); }
                                }) />
                        </Show>
                        <p class="k-field__hint">{move || if folders.with(Vec::is_empty) {
                            "Add a project folder above to enable Read only / Can edit file permissions. Without a folder, access settings have no effect yet."
                        } else {
                            "Read only: inspect project files without editing (ideal for QA & review). Can edit: create, change, and delete project files."
                        }}</p>
                    </div>
                </Section>
                {commands.recovery()}
            </form>
    }.into_any();
    if inline {
        view! { {body}<footer class="first-run__actions">{actions()}</footer> }.into_any()
    } else {
        view! { <Modal title=modal_title size="lg" busy=commands.journal.busy close=close
        footer=Box::new(move || actions().into_any())>{body}</Modal> }
        .into_any()
    }
}

#[derive(Clone, Deserialize, PartialEq)]
struct Archive {
    projects: Vec<ArchivedProject>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct ArchivedProject {
    id: String,
    name: String,
    revision: u64,
}

pub fn archived_projects_section() -> impl IntoView {
    let Some(commands) = use_context::<Commands>() else {
        return ().into_any();
    };
    let machine = StoredValue::new(crate::machine_scope::current());
    let archive = query::<Archive>(move || {
        machine.with_value(|m| api_on(m.as_deref(), "/api/projects?archived=1"))
    });
    Effect::new(move |previous: Option<u64>| {
        let version = commands.version.get();
        if previous.is_some_and(|previous| previous != version) {
            archive.reload.run(());
        }
        version
    });
    view! {
        <crate::general::Section title="Archived projects">
            <ErrorNotice error=archive.error.into() retry=archive.reload />
            {move || archive.data.get().map(|data| {
                if data.projects.is_empty() {
                    view! {
                        <div class="k-card">
                            <div class="k-row">
                                <div class="k-row__main">
                                    <span class="k-row__text">
                                        <span class="k-row__title">"No archived projects"</span>
                                        <span class="k-row__meta">"Archived projects stay read-only and can be restored here at any time."</span>
                                    </span>
                                </div>
                            </div>
                        </div>
                    }.into_any()
                } else {
                    let scope = machine.get_value();
                    view! {
                        <div class="k-card">
                            {data.projects.into_iter().map(|row| {
                                let href = page_on(scope.as_deref(), &format!("/projects/{}", row.id));
                                let restore_cmd = change_on(scope.as_deref(), &row.id, row.revision, "restore", json!({"confirmed":true}));
                                let aria = format!("Restore project {}", row.name);
                                view! {
                                    <div class="k-row is-clickable">
                                        <button type="button" class="k-row__main" on:click=move |_| crate::router::open(&href)>
                                            <span class="k-row__text">
                                                <span class="k-row__title">{row.name}</span>
                                                <span class="k-row__meta">"Archived · Read-only"</span>
                                            </span>
                                        </button>
                                        <span class="k-row__trailing">
                                            <Button label="Restore" aria=aria size="sm" variant="secondary"
                                                disabled=move || commands.journal.locked()
                                                click=UiAction::new(move |()| commands.execute(restore_cmd.clone(), None)) />
                                        </span>
                                    </div>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any()
                }
            })}
        </crate::general::Section>
    }.into_any()
}
