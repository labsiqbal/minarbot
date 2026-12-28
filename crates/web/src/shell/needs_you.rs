//! Which conversations wait for the owner: the number on each project row and
//! the "Needs you" list above Projects. This machine's come live with every
//! request; a paired machine's come with its project list.
use super::{
    attention::{kind_label, Notice},
    DeviceFilter, Directory, Machines, Projects, RemoteProjectsMap,
};
use crate::{
    machine_scope::page_on,
    projects::{Project, Request, Section, Thread},
};
use leptos::prelude::*;

pub(super) type Pending = ReadSignal<Option<Vec<Notice>>>;

/// The live requests that decide for a project: this machine's, once known.
pub(super) fn live<'a>(
    machine: Option<&str>,
    notices: Option<&'a Vec<Notice>>,
) -> Option<&'a [Notice]> {
    notices
        .filter(|_| machine.is_none())
        .map(|notices| notices.as_slice())
}

pub(super) fn section_waits(section: &Section, live: Option<&[Notice]>) -> bool {
    !section.archived
        && live.map_or(section.needs_you, |notices| {
            notices
                .iter()
                .any(|notice| notice.channel.as_deref() == Some(section.id.as_str()))
        })
}

pub(super) fn thread_waits(thread: &Thread, live: Option<&[Notice]>) -> bool {
    !thread.archived
        && live.map_or(thread.needs_you, |notices| {
            notices.iter().any(|notice| {
                notice.channel.is_none() && notice.thread.as_deref() == Some(thread.id.as_str())
            })
        })
}

/// How many of the project's sections and conversations wait for the owner.
/// Several requests in one of them count once.
pub(super) fn count(project: &Project, live: Option<&[Notice]>) -> usize {
    if project.archived {
        return 0;
    }
    let sections = project.sections.iter().filter(|s| section_waits(s, live));
    let threads = project.threads.iter().filter(|t| thread_waits(t, live));
    sections.count() + threads.count()
}

pub(super) fn phrase(count: usize) -> String {
    format!("{count} need{} you", if count == 1 { "s" } else { "" })
}

/// The mark on a waiting section or conversation, which its project's number
/// adds up. The row's own label says "Needs you".
pub(super) fn mark() -> impl IntoView {
    view! { <span class="k-badge is-warn project-navigation__needs-you" aria-hidden="true">"1"</span> }
}

/// Follows one section or conversation of an open project page. `loaded` is
/// what the page read, used until the sidebar's own data is in.
pub(crate) fn watch(machine: Option<String>, id: String, loaded: bool) -> Signal<bool> {
    let pending = use_context::<Pending>();
    let remote = use_context::<ReadSignal<RemoteProjectsMap>>();
    Signal::derive(move || {
        let Some(machine) = &machine else {
            return pending
                .and_then(|pending| {
                    pending.with(|notices| {
                        notices
                            .as_ref()
                            .map(|notices| notices.iter().any(|notice| notice.conversation() == id))
                    })
                })
                .unwrap_or(loaded);
        };
        remote
            .and_then(|remote| {
                remote.with(|map| {
                    let projects = &map.get(machine)?.as_ref().ok()?.projects;
                    projects.iter().find_map(|project| {
                        let section = project.sections.iter().find(|s| s.id == id);
                        let thread = project.threads.iter().find(|t| t.id == id);
                        section
                            .map(|s| section_waits(s, None))
                            .or_else(|| thread.map(|t| thread_waits(t, None)))
                    })
                })
            })
            .unwrap_or(loaded)
    })
}

#[derive(Clone, PartialEq)]
enum Target {
    /// Opens the conversation at the request that waited longest.
    Request(Box<Notice>),
    Page(String),
}

/// One conversation in the list.
#[derive(Clone, PartialEq)]
struct Row {
    title: String,
    /// Project, agent and paired machine, as far as each is known.
    place: Vec<String>,
    kinds: Vec<&'static str>,
    target: Target,
}

impl Row {
    fn label(&self) -> String {
        let mut parts = vec![self.title.clone()];
        parts.extend(self.kinds.iter().map(|kind| (*kind).to_owned()));
        parts.extend(self.place.iter().cloned());
        parts.join(", ")
    }

    fn href(&self) -> String {
        match &self.target {
            Target::Request(notice) => notice.focused_href(),
            Target::Page(path) => path.clone(),
        }
    }

    /// Identifies the row and everything it shows, so an unchanged row keeps
    /// its element and the keyboard focus on it.
    fn key(&self) -> String {
        format!("{}\n{}", self.href(), self.label())
    }
}

fn name_or(name: &str, fallback: &str) -> String {
    let name = name.trim();
    if name.is_empty() { fallback } else { name }.to_owned()
}

/// This machine's waiting conversations, the longest waiting first.
fn live_rows(notices: &[Notice], agent_name: &dyn Fn(&str) -> Option<String>) -> Vec<Row> {
    let mut rows = Vec::<(&str, Row)>::new();
    for notice in notices {
        let kind = notice.kind_label();
        let conversation = notice.conversation();
        if let Some((_, row)) = rows.iter_mut().find(|(id, _)| *id == conversation) {
            if !row.kinds.contains(&kind) {
                row.kinds.push(kind);
            }
            // Agents in one section can each ask for something.
            if let Some(name) = agent_name(&notice.agent).filter(|name| !row.place.contains(name)) {
                row.place.push(name);
            }
            continue;
        }
        let place = notice
            .project_name
            .iter()
            .cloned()
            .chain(agent_name(&notice.agent))
            .collect();
        rows.push((
            conversation,
            Row {
                title: name_or(notice.title.as_deref().unwrap_or_default(), "Conversation"),
                place,
                kinds: vec![kind],
                target: Target::Request(Box::new(notice.clone())),
            },
        ));
    }
    rows.into_iter().map(|(_, row)| row).collect()
}

/// The waiting conversations a project list reports. An older paired machine
/// says only that they wait.
fn listed_rows(
    projects: &[Project],
    machine: Option<(&str, &str)>,
    agent_name: &dyn Fn(&str) -> Option<String>,
) -> Vec<Row> {
    let row = |title: String,
               project: &Project,
               agent: Option<&str>,
               requests: &[Request],
               path: String| {
        let mut place = vec![project.name.clone()];
        let mut kinds = Vec::new();
        let asking = requests.iter().map(|request| request.agent.as_str());
        for name in agent.into_iter().chain(asking).filter_map(agent_name) {
            if !place.contains(&name) {
                place.push(name);
            }
        }
        for request in requests {
            let kind = kind_label(&request.kind);
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        place.extend(machine.map(|(_, name)| name.to_owned()));
        let path = match requests.first() {
            Some(request) => format!("{path}?focus={}", request.focus),
            None => path,
        };
        Row {
            title,
            place,
            kinds,
            target: Target::Page(page_on(machine.map(|(id, _)| id), &path)),
        }
    };
    let mut rows = Vec::new();
    for project in projects.iter().filter(|project| !project.archived) {
        for s in project.sections.iter().filter(|s| section_waits(s, None)) {
            let path = format!("/rooms/{}", s.id);
            rows.push(row(
                name_or(&s.name, "Section"),
                project,
                None,
                &s.requests,
                path,
            ));
        }
        for t in project.threads.iter().filter(|t| thread_waits(t, None)) {
            let path = format!("/agents/{}/conversations/{}", t.agent, t.id);
            let title = name_or(&t.name, "Conversation");
            rows.push(row(title, project, Some(&t.agent), &t.requests, path));
        }
    }
    rows
}

#[derive(Clone, Copy)]
struct Sources {
    selected_device: RwSignal<DeviceFilter>,
    pending: Pending,
    directory: RwSignal<Option<Result<Directory, String>>>,
    projects: RwSignal<Option<Result<Projects, String>>>,
    remote_projects: RwSignal<RemoteProjectsMap>,
    machines: RwSignal<Option<Result<Machines, String>>>,
    on_navigate: Callback<()>,
}

/// The project badges stay in the sidebar. Download the detailed list
/// only after a conversation first needs the owner, on any device.
pub(super) fn list(
    selected_device: RwSignal<DeviceFilter>,
    pending: Pending,
    directory: RwSignal<Option<Result<Directory, String>>>,
    projects: RwSignal<Option<Result<Projects, String>>>,
    remote_projects: RwSignal<RemoteProjectsMap>,
    machines: RwSignal<Option<Result<Machines, String>>>,
    on_navigate: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let sources = Sources {
        selected_device,
        pending,
        directory,
        projects,
        remote_projects,
        machines,
        on_navigate: Callback::new(move |()| on_navigate()),
    };
    let needed = Memo::new(move |loaded: Option<&bool>| {
        let waiting = |projects: &Projects| projects.projects.iter().any(|p| count(p, None) != 0);
        loaded == Some(&true)
            || pending.with(|notices| match notices {
                Some(notices) => !notices.is_empty(),
                None => projects
                    .with(|data| data.as_ref().is_some_and(|p| p.as_ref().is_ok_and(waiting))),
            })
            || remote_projects.with(|map| map.values().any(|data| data.as_ref().is_ok_and(waiting)))
    });
    view! {
        <Show when=move || needed.get()>
            {
                #[cfg(not(feature = "hub"))]
                {move || crate::lazy_view::load("waiting conversations", move || requests_chunk(sources))}
                #[cfg(feature = "hub")]
                {requests(sources)}
            }
        </Show>
    }
}

#[cfg(not(feature = "hub"))]
#[leptos::wasm_split::wasm_split(sidebar_needs_you, wasm_split_path = leptos::wasm_split, fallible)]
fn requests_chunk(sources: Sources) -> crate::lazy_view::ChunkView {
    Ok(requests(sources).into_any())
}

fn requests(sources: Sources) -> impl IntoView {
    let Sources {
        selected_device,
        pending,
        directory,
        projects,
        remote_projects,
        machines,
        on_navigate,
    } = sources;
    let on_navigate = move || on_navigate.run(());
    let rows = Memo::new(move |_| {
        let filter = selected_device.get();
        let mut rows = Vec::new();
        if !matches!(filter, DeviceFilter::Remote(_)) {
            let agent_name = |id: &str| {
                directory.with(|directory| {
                    let directory = directory.as_ref()?.as_ref().ok()?;
                    let mut agents = directory.agents.iter().chain(directory.guide.iter());
                    agents.find(|a| a.id == id).map(|a| a.name.clone())
                })
            };
            rows = pending.with(|notices| match notices {
                Some(notices) => live_rows(notices, &agent_name),
                None => projects.with(|projects| match projects {
                    Some(Ok(data)) => listed_rows(&data.projects, None, &agent_name),
                    _ => Vec::new(),
                }),
            });
        }
        machines.with(|machines| {
            let Some(Ok(list)) = machines else { return };
            for machine in list.machines.iter().filter(|machine| {
                machine.status == "online"
                    && machine.agent_access
                    && match &filter {
                        DeviceFilter::All => true,
                        DeviceFilter::ThisDevice => false,
                        DeviceFilter::Remote(id) => *id == machine.id,
                    }
            }) {
                let agent_name = |id: &str| {
                    let mut agents = machine.agents.iter();
                    agents.find(|a| a.id == id).map(|a| a.name.clone())
                };
                remote_projects.with(|map| {
                    if let Some(Ok(data)) = map.get(&machine.id) {
                        let on = Some((machine.id.as_str(), machine.name.as_str()));
                        rows.extend(listed_rows(&data.projects, on, &agent_name));
                    }
                });
            }
        });
        rows
    });
    let any = Memo::new(move |_| rows.with(|rows| !rows.is_empty()));
    view! {
        <Show when=move || any.get()>
            <details id="workspace-panel-needs-you" class="sidebar__section" open>
                <summary class="sidebar__section-head">
                    <span>"Needs you"</span>
                    <span class="sidebar__section-actions">
                        <span class="k-badge is-warn">{move || rows.with(Vec::len)}</span>
                        <span class="sidebar__section-chev" aria-hidden="true"><crate::connection_ui::Icon name="chevron-down" /></span>
                    </span>
                </summary>
                <nav class="needs-you" aria-label="Needs you">
                    <For each=move || rows.get() key=Row::key children=move |row| entry(row, on_navigate) />
                </nav>
            </details>
        </Show>
    }
}

fn entry(row: Row, on_navigate: impl Fn() + Copy + Send + Sync + 'static) -> impl IntoView {
    let label = row.label();
    let href = row.href();
    let place = row.place.join(" · ");
    let kinds = row
        .kinds
        .iter()
        .map(|kind| view! { <span class="k-badge is-warn">{*kind}</span> })
        .collect_view();
    let target = row.target;
    view! {
        <a class="needs-you__row" href=href aria-label=label on:click=move |event| {
            if event.ctrl_key() || event.meta_key() || event.shift_key() || event.alt_key() {
                return;
            }
            on_navigate();
            if let Target::Request(notice) = &target {
                event.prevent_default();
                notice.open();
            }
        }>
            <span class="needs-you__head">
                <span class="needs-you__title">{row.title}</span>
                {kinds}
            </span>
            <span class="needs-you__place">{place}</span>
        </a>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AGENT: &str = "00000000-0000-4000-8000-000000000001";
    const SECTION: &str = "00000000-0000-4000-8000-000000000002";
    const THREAD: &str = "00000000-0000-4000-8000-000000000003";
    const TURN: &str = "00000000-0000-4000-8000-000000000004";

    fn project(needs_you: bool) -> Result<Project, serde_json::Error> {
        serde_json::from_value(json!({
            "id": "p", "name": "Minarbot", "description": "", "archived": false,
            "sections": [
                {"id": SECTION, "name": "Fix jitter", "archived": false, "needs_you": needs_you},
                {"id": "old", "name": "Old", "archived": true, "needs_you": needs_you},
            ],
            "threads": [
                {"id": THREAD, "agent": AGENT, "name": "", "needs_you": needs_you},
                {"id": "quiet", "agent": AGENT, "name": "Quiet"},
            ],
        }))
    }

    fn notice(place: (&str, &str), kind: &str, request: &str) -> Result<Notice, serde_json::Error> {
        serde_json::from_value(json!({
            "agent": AGENT, place.0: place.1, "turn": TURN, "focus": TURN,
            "kind": kind, "request": request, "title": "Fix jitter", "projectName": "Minarbot",
        }))
    }

    #[test]
    fn a_project_counts_each_waiting_conversation_once() -> Result<(), serde_json::Error> {
        let stale = project(true)?;
        let requests = [
            notice(("channel", SECTION), "question", "q1")?,
            notice(("channel", SECTION), "app", "a1")?,
            notice(("thread", THREAD), "harness", "h1")?,
            notice(("thread", TURN), "question", "elsewhere")?,
        ];
        assert_eq!(count(&stale, Some(&requests)), 2);
        assert_eq!(count(&stale, Some(&requests[..2])), 1);
        // An answered request leaves before the project list is read again.
        assert_eq!(count(&stale, Some(&[])), 0);
        // Without live requests the project list decides; archived rows never count.
        assert_eq!(count(&stale, None), 2);
        assert_eq!(count(&project(false)?, None), 0);
        let mut archived = project(true)?;
        archived.archived = true;
        assert_eq!(count(&archived, None), 0);
        Ok(())
    }

    #[test]
    fn a_paired_machine_follows_its_own_project_list() -> Result<(), serde_json::Error> {
        let here = vec![notice(("channel", SECTION), "question", "q1")?];
        assert_eq!(live(Some("machine"), Some(&here)).map(<[_]>::len), None);
        assert_eq!(live(None, Some(&here)).map(<[_]>::len), Some(1));
        let rows = listed_rows(&[project(true)?], Some((AGENT, "Laptop")), &|_| {
            Some("Raka".into())
        });
        let labels = rows.iter().map(Row::label).collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "Fix jitter, Minarbot, Laptop",
                "Conversation, Minarbot, Raka, Laptop"
            ]
        );
        assert_eq!(rows[0].href(), format!("/machines/{AGENT}/rooms/{SECTION}"));

        // A current machine also names who asks, for what and where.
        let mut named = project(true)?;
        named.sections[0].requests = serde_json::from_value(json!([
            {"agent": AGENT, "focus": TURN, "kind": "question"},
            {"agent": THREAD, "focus": AGENT, "kind": "app"},
        ]))?;
        let rows = listed_rows(&[named], Some((AGENT, "Laptop")), &|id| {
            Some(if id == AGENT { "Raka" } else { "Sari" }.into())
        });
        assert_eq!(
            rows[0].label(),
            "Fix jitter, Question, App approval, Minarbot, Raka, Sari, Laptop"
        );
        assert_eq!(
            rows[0].href(),
            format!("/machines/{AGENT}/rooms/{SECTION}?focus={TURN}")
        );
        Ok(())
    }

    #[test]
    fn the_list_names_each_conversation_and_what_it_asks() -> Result<(), serde_json::Error> {
        let rows = live_rows(
            &[
                notice(("channel", SECTION), "question", "q1")?,
                notice(("channel", SECTION), "question", "q2")?,
                notice(("channel", SECTION), "computer", "c1")?,
                notice(("thread", THREAD), "app", "a1")?,
            ],
            &|_| Some("Raka".into()),
        );
        let labels = rows.iter().map(Row::label).collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "Fix jitter, Question, Computer, Minarbot, Raka",
                "Fix jitter, App approval, Minarbot, Raka"
            ]
        );
        assert_eq!(rows[0].href(), format!("/rooms/{SECTION}?focus={TURN}"));
        Ok(())
    }

    #[test]
    fn agents_asking_in_one_section_are_each_named() -> Result<(), serde_json::Error> {
        let mut second = notice(("channel", SECTION), "app", "a1")?;
        second.agent = THREAD.into();
        let rows = live_rows(
            &[notice(("channel", SECTION), "question", "q1")?, second],
            &|id| Some(if id == AGENT { "Raka" } else { "Sari" }.into()),
        );
        let labels = rows.iter().map(Row::label).collect::<Vec<_>>();
        let expected = "Fix jitter, Question, App approval, Minarbot, Raka, Sari";
        assert_eq!(labels, [expected]);
        Ok(())
    }

    #[test]
    fn the_spoken_count_agrees_in_number() {
        assert_eq!(phrase(1), "1 needs you");
        assert_eq!(phrase(2), "2 need you");
    }
}
