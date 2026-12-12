//! The open project follows the same host and revisions as its sidebar entry.
use super::{overview, Commands, Member, Project};
use crate::{
    api, connection_ui as ui, general::ErrorAlert, machine_scope, settings::MachineList, shell,
    workspace,
};
use leptos::prelude::*;

#[derive(Clone, PartialEq)]
enum Access {
    Checking,
    Granted,
    Blocked(String, &'static str),
}

fn check_access(machines: MachineList, target: &str) -> Access {
    machines.with(|state| {
        let list = match state {
            None => return Access::Checking,
            Some(Err(_)) => return Access::Blocked(
                "Could not check machine access".into(),
                "Check the connection in Settings → Machines.",
            ),
            Some(Ok(list)) => list,
        };
        let Some(peer) = list.machines.iter().find(|peer| peer.id == target) else {
            return Access::Blocked(
                "This machine is no longer paired".into(),
                "Pair it again in Settings → Machines to open this project.",
            );
        };
        if peer.status != "online" {
            Access::Blocked(
                format!("{} is unavailable", peer.name),
                "This project will reopen when the machine reconnects.",
            )
        } else if !peer.agent_access {
            Access::Blocked(
                format!("Agent access is off on {}", peer.name),
                "On that machine, open Settings → Machines, select this device, and turn on Agent access.",
            )
        } else {
            Access::Granted
        }
    })
}

pub fn page(machine: Option<String>, id: String, error_icon: String) -> impl IntoView {
    let Some(host) = machine else {
        return detail(None, id, error_icon).into_any();
    };
    let machines = expect_context::<MachineList>();
    let target = host.clone();
    let access = Memo::new(move |_| check_access(machines, &target));
    (move || match access.get() {
        Access::Granted => detail(Some(host.clone()), id.clone(), error_icon.clone()).into_any(),
        Access::Checking => view! {
            <main class="chat page-view bs-root"><div class="page"><ui::Loading label="Checking machine access…" /></div></main>
        }.into_any(),
        Access::Blocked(title, help) => {
            document().set_title("Project · Minarbot");
            let href = machine_scope::access_settings(&host);
            view! {
                <main class="chat page-view bs-root"><div class="page-scroll"><div class="page legacy is-wide k-page project-home">
                    {workspace::heading("Project".into(), String::new())}
                    <div role="status">
                        <ui::Empty title=title icon="folder">
                            <div class="k-empty__text">{help}</div>
                            <a class="k-btn k-btn--md k-btn--secondary" href=href>"View machine access"</a>
                        </ui::Empty>
                    </div>
                </div></div></main>
            }.into_any()
        }
    }).into_any()
}

fn detail(machine: Option<String>, id: String, error_icon: String) -> impl IntoView {
    provide_context(crate::machine_scope::MachineScope(machine.clone()));
    let remote_dir = machine.as_ref().map(|_| {
        let dir = RwSignal::new(None::<Result<shell::Directory, String>>);
        provide_context(dir.read_only());
        dir
    });
    let agents_url = StoredValue::new(
        machine
            .as_deref()
            .map(|m| crate::machine_scope::api_on(Some(m), "/api/agents")),
    );
    let displayed = RwSignal::new(None::<Result<Project, String>>);
    let path = StoredValue::new(crate::machine_scope::api_on(
        machine.as_deref(),
        &format!("/api/projects/{id}"),
    ));
    let error_icon = StoredValue::new(error_icon);
    let reload = move || {
        if let (Some(dir), Some(url)) = (remote_dir, agents_url.get_value()) {
            leptos::task::spawn_local(async move {
                dir.try_set(Some(api::read(&url).await));
            });
        }
        leptos::task::spawn_local(async move {
            // Creating a conversation can navigate away before this reload starts.
            let Some(path) = path.try_get_value() else {
                return;
            };
            let result = api::read::<Project>(&path).await;
            displayed.try_maybe_update(|current| {
                if let (Some(Ok(active)), Ok(incoming)) = (&*current, &result) {
                    if active.revision > incoming.revision {
                        return (false, ());
                    }
                }
                *current = Some(result);
                (true, ())
            });
        });
    };
    let commands = expect_context::<Commands>();
    Effect::new(move |_| {
        commands.version.get();
        reload();
    });
    view! {
        <main class="chat page-view bs-root"><div class="page-scroll">
            {move || match displayed.get() {
                None => view! { <p class="k-empty" role="status">"Loading project…"</p> }.into_any(),
                Some(Err(error)) => view! {
                    <div class="page legacy is-wide k-page bs-root project-home">
                        {workspace::heading("Project unavailable".into(), String::new())}
                        <ErrorAlert message=RwSignal::new(error) icon=error_icon.get_value() />
                        <button type="button" class="k-btn k-btn--sm k-btn--secondary" on:click=move |_| reload()>"Reload projects"</button>
                    </div>
                }.into_any(),
                Some(Ok(project)) => overview(project, displayed).into_any(),
            }}
        </div></main>
    }
}

pub(super) type Displayed = RwSignal<Option<Result<Project, String>>>;

#[derive(Clone, Copy)]
pub(super) struct Draft {
    pub name: RwSignal<String>,
    pub description: RwSignal<String>,
    pub members: RwSignal<Vec<Member>>,
    pub folders: RwSignal<Vec<String>>,
    pub open: RwSignal<bool>,
}

impl Draft {
    // Keep text typed here when only access changed elsewhere. Membership and
    // folder changes are one decision: never merge two different grants.
    fn apply(self, before: &Project, next: &Project) -> bool {
        let name = self.name.get_untracked();
        let description = self.description.get_untracked();
        let access_changed = before.members != next.members || before.folders != next.folders;
        if (access_changed
            && (self.members.with_untracked(|m| *m != before.members)
                || self.folders.with_untracked(|f| *f != before.folders)))
            || (name != before.name && name != next.name && before.name != next.name)
            || (description != before.description
                && description != next.description
                && before.description != next.description)
        {
            return false;
        }
        if before.name != next.name {
            self.name.set(next.name.clone());
        }
        if before.description != next.description {
            self.description.set(next.description.clone());
        }
        if access_changed {
            self.members.set(next.members.clone());
            self.folders.set(next.folders.clone());
        }
        true
    }
}

pub(super) struct Updates {
    pub conflict: ReadSignal<bool>,
    pub access: ReadSignal<(Vec<Member>, bool)>,
}

/// Use the complete snapshots already fetched by the sidebar. A message or
/// unread count alone does not change the project revision or replace its UI.
pub(super) fn follow(
    displayed: Displayed,
    current: StoredValue<Project>,
    draft: Draft,
    action: RwSignal<&'static str>,
    tab: RwSignal<&'static str>,
    commands: Commands,
) -> Updates {
    let local = use_context::<ReadSignal<Option<Result<shell::Projects, String>>>>();
    let remote = use_context::<ReadSignal<shell::RemoteProjectsMap>>();
    let machine = machine_scope::current();
    let (id, revision) = current.with_value(|p| (p.id.clone(), p.revision));
    // Badges behind an open editor show the host's decision, even when an
    // edit conflicts and the form must keep its unsaved selection.
    let access = |p: &Project| (p.members.clone(), !p.folders.is_empty());
    let saved = RwSignal::new(current.with_value(access));
    let conflict = RwSignal::new(false);
    Effect::new(move |_| {
        if tab.get() != "overview"
            || commands.journal.locked()
            || commands.confirmation.with(Option::is_some)
        {
            return;
        }
        let newer = |list: &shell::Projects| {
            list.projects
                .iter()
                .find(|p| p.id == id && p.revision > revision)
                .cloned()
        };
        let next = match &machine {
            Some(host) => {
                remote.and_then(|all| all.with(|by_host| newer(by_host.get(host)?.as_ref().ok()?)))
            }
            None => local.and_then(|all| all.with(|list| newer(list.as_ref()?.as_ref().ok()?))),
        };
        let Some(next) = next else {
            return;
        };
        saved.set(access(&next));
        if draft.open.get() {
            let ok = current.with_value(|before| {
                next.revision <= before.revision || draft.apply(before, &next)
            });
            conflict.set(!ok);
            if ok && current.with_value(|p| p.revision < next.revision) {
                current.set_value(next);
            }
        } else if !action.with(|kind| kind.is_empty()) {
            conflict.set(true);
        } else {
            displayed.set(Some(Ok(next)));
        }
    });
    Updates {
        conflict: conflict.read_only(),
        access: saved.read_only(),
    }
}

pub(super) fn warning(conflict: ReadSignal<bool>) -> impl IntoView {
    view! {
        <Show when=move || conflict.get()>
            <crate::connection_ui::Alert tone="warn">
                "This project changed on another device. Copy any edits you want to keep, then close this form to review the latest changes."
            </crate::connection_ui::Alert>
        </Show>
    }
}
