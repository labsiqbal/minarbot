//! The machines whose automations a page shows, and lists read from all of
//! them as one.
use super::*;
use crate::shell::{DeviceFilter, Machine, Machines, SelectedDevice};
use std::{collections::BTreeMap, future::Future, pin::Pin, task::Poll};

/// Names the paired machine a merged row came from; absent on this device.
const MACHINE: &str = "@machine";

/// The machine `row` belongs to.
pub(super) fn machine_of(row: &Value) -> Option<String> {
    row[MACHINE].as_str().map(str::to_owned)
}

/// Marks `row` as belonging to `machine`.
pub(super) fn on(machine: Option<&str>, mut row: Value) -> Value {
    if let (Some(machine), Some(fields)) = (machine, row.as_object_mut()) {
        fields.insert(MACHINE.into(), json!(machine));
    }
    row
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub machine: Option<String>,
    pub name: String,
}

impl Place {
    fn here() -> Self {
        Self {
            machine: None,
            name: "This device".into(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Member {
    pub id: String,
    pub name: String,
    pub machine: Option<String>,
}

/// The machines `filter` shows, and what the owner should know about one it
/// leaves out.
fn choose(filter: &DeviceFilter, machines: Option<&[Machine]>) -> (Vec<Place>, String) {
    let place = |machine: &Machine| Place {
        machine: Some(machine.id.clone()),
        name: machine.name.clone(),
    };
    match filter {
        DeviceFilter::ThisDevice => (vec![Place::here()], String::new()),
        DeviceFilter::All => {
            let own = machines
                .unwrap_or_default()
                .iter()
                .filter(|machine| machine.same_owner && machine.agent_access);
            let (online, away): (Vec<_>, Vec<_>) =
                own.partition(|machine| machine.status == "online");
            let mut places = vec![Place::here()];
            places.extend(online.into_iter().map(place));
            let note = match away.as_slice() {
                [] => String::new(),
                [machine] => format!(
                    "{} is offline. Its automations are not shown.",
                    machine.name
                ),
                machines => format!(
                    "{} are offline. Their automations are not shown.",
                    machines
                        .iter()
                        .map(|machine| machine.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            (places, note)
        }
        DeviceFilter::Remote(id) => {
            let Some(machines) = machines else {
                return (Vec::new(), "Checking machine access…".into());
            };
            let Some(machine) = machines.iter().find(|machine| machine.id == *id) else {
                return (Vec::new(), "This machine is no longer paired.".into());
            };
            let name = &machine.name;
            let note = if !machine.same_owner {
                format!("Pair {name} again with its owner code to use its automations here.")
            } else if !machine.agent_access {
                format!(
                    "Agent access is off on {name}. Turn it on there under Settings → Machines."
                )
            } else if machine.status != "online" {
                format!("{name} is offline. Its automations return when it reconnects.")
            } else {
                return (vec![place(machine)], String::new());
            };
            (Vec::new(), note)
        }
    }
}

/// The machines a page covers.
#[derive(Clone, Copy)]
pub(super) struct Fleet {
    pub places: Memo<Vec<Place>>,
    pub note: Memo<String>,
    pub members: Memo<Vec<Member>>,
}

impl Fleet {
    fn new(chosen: Memo<(Vec<Place>, String)>) -> Self {
        let places = Memo::new(move |_| chosen.with(|(places, _)| places.clone()));
        Self {
            places,
            note: Memo::new(move |_| chosen.with(|(_, note)| note.clone())),
            members: Memo::new(move |_| {
                places
                    .get()
                    .into_iter()
                    .flat_map(|place| {
                        agents_of(place.machine.as_deref())
                            .into_iter()
                            .map(move |(id, name)| Member {
                                id,
                                name,
                                machine: place.machine.clone(),
                            })
                    })
                    .collect()
            }),
        }
    }

    /// The devices chosen in the sidebar.
    pub fn shown() -> Self {
        let selected = use_context::<SelectedDevice>().map(|selected| selected.0);
        let machines = use_context::<ReadSignal<Option<Result<Machines, String>>>>();
        Self::new(Memo::new(move |_| {
            let filter = selected.map_or(DeviceFilter::ThisDevice, |selected| selected.get());
            let Some(machines) = machines else {
                return choose(&filter, None);
            };
            machines.with(|list| {
                let list = list.as_ref().and_then(|list| list.as_ref().ok());
                choose(&filter, list.map(|list| list.machines.as_slice()))
            })
        }))
    }

    /// Only the machine of the current view.
    pub fn here() -> Self {
        let machine = machine_scope::current();
        Self::new(Memo::new(move |_| {
            let place = Place {
                machine: machine.clone(),
                ..Place::here()
            };
            (vec![place], String::new())
        }))
    }

    /// The name of `machine` when rows need one to tell machines apart.
    pub fn label(self, machine: Option<&str>) -> Option<String> {
        self.places.with(|places| {
            (places.len() > 1)
                .then(|| {
                    places
                        .iter()
                        .find(|place| place.machine.as_deref() == machine)
                        .map(|place| place.name.clone())
                })
                .flatten()
        })
    }

    /// `name` with its machine, when it is not on this device.
    pub fn named(self, name: &str, machine: Option<&str>) -> String {
        match machine.and_then(|machine| self.label(Some(machine))) {
            Some(machine) => format!("{name} · {machine}"),
            None => name.to_owned(),
        }
    }

    pub fn agents(self) -> Signal<Vec<(String, String)>> {
        Signal::derive(move || {
            self.members.with(|members| {
                members
                    .iter()
                    .map(|member| {
                        let name = self.named(&member.name, member.machine.as_deref());
                        (member.id.clone(), name)
                    })
                    .collect()
            })
        })
    }

    /// The machine of agent `id`; agent IDs differ between machines.
    pub fn home(self, id: &str) -> Option<String> {
        self.members.with(|members| {
            members
                .iter()
                .find(|member| member.id == id)
                .and_then(|member| member.machine.clone())
        })
    }

    /// Rows of `rows` from the shown machines, read from the path each one
    /// gets, a page at a time. A machine without a path is left out.
    pub fn list(
        self,
        rows: &'static str,
        cursor: &'static str,
        path: impl Fn(&Place, Option<&str>) -> Option<String> + Send + Sync + 'static,
    ) -> List {
        let cursors = RwSignal::new(Vec::<String>::new());
        let known = StoredValue::new(BTreeMap::<String, Value>::new());
        let attempt = StoredValue::new(0_u64);
        let slot = StoredValue::new(None::<ui::Query<Value>>);
        let query = ui::query_request(move || {
            let after = cursors
                .with_untracked(|cursors| cursors.last().cloned())
                .and_then(|cursor| serde_json::from_str::<Value>(&cursor).ok());
            let asked = self.places.with_untracked(|places| {
                places
                    .iter()
                    .filter_map(|place| {
                        let after = match &after {
                            None => None,
                            // A machine absent from the cursor has no more pages.
                            Some(after) => Some(after[key(place)].as_str()?.to_owned()),
                        };
                        let path = path(place, after.as_deref())?;
                        let url = machine_scope::api_on(place.machine.as_deref(), &path);
                        Some((place.clone(), url))
                    })
                    .collect::<Vec<_>>()
            });
            if asked.is_empty() {
                return None;
            }
            attempt.update_value(|attempt| *attempt += 1);
            let current = attempt.get_value();
            let reads = asked
                .iter()
                .map(|(_, url)| {
                    let url = url.clone();
                    async move { api::read_status::<Value>(&url).await }
                })
                .collect();
            Some(async move {
                // One slow machine does not hold up the others.
                let progress = |answers: &[Option<Answer>]| {
                    let merged =
                        known.try_with_value(|known| merge(&asked, answers, known, rows, cursor));
                    if let (Some(Ok(page)), Some(Some(query))) = (merged, slot.try_get_value()) {
                        if attempt.try_get_value() == Some(current) {
                            query.data.try_maybe_update(|shown| {
                                let new = shown.as_ref() != Some(&page);
                                if new {
                                    *shown = Some(page);
                                }
                                (new, ())
                            });
                        }
                    }
                };
                let answers = all(reads, progress).await;
                let merged = known
                    .try_with_value(|known| merge(&asked, &answers, known, rows, cursor))
                    .unwrap_or_else(|| Err(String::new()));
                known.try_update_value(|known| {
                    known.retain(|url, _| asked.iter().any(|(_, asked)| asked == url));
                    for ((_, url), answer) in asked.iter().zip(answers) {
                        if let Some(Ok(value)) = answer {
                            known.insert(url.clone(), value);
                        }
                    }
                });
                merged
            })
        });
        slot.set_value(Some(query));
        let list = List { query, cursors };
        Effect::watch(
            move || self.places.get(),
            move |places, _, _| {
                // Rows of machines no longer shown go at once.
                query.data.update(|shown| {
                    let Some(page) = shown.as_mut() else { return };
                    let kept = super::rows(&page[rows])
                        .iter()
                        .filter(|row| {
                            let machine = machine_of(row);
                            places.iter().any(|place| place.machine == machine)
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    if kept.is_empty() {
                        *shown = None;
                    } else {
                        page[rows] = json!(kept);
                    }
                });
                if cursors.with_untracked(Vec::is_empty) {
                    query.reload.run(());
                } else {
                    list.reset();
                }
            },
            false,
        );
        list
    }
}

type Answer = Result<Value, (u16, String)>;

/// Waits for every read, reporting each answer that arrives before the last.
async fn all<F: Future<Output = Answer>>(
    reads: Vec<F>,
    progress: impl Fn(&[Option<Answer>]),
) -> Vec<Option<Answer>> {
    let mut reads: Vec<Pin<Box<F>>> = reads.into_iter().map(Box::pin).collect();
    let mut answers: Vec<Option<Answer>> = reads.iter().map(|_| None).collect();
    std::future::poll_fn(move |context| {
        let mut arrived = false;
        for (read, answer) in reads.iter_mut().zip(&mut answers) {
            if answer.is_none() {
                if let Poll::Ready(value) = read.as_mut().poll(context) {
                    *answer = Some(value);
                    arrived = true;
                }
            }
        }
        if answers.iter().all(Option::is_some) {
            return Poll::Ready(std::mem::take(&mut answers));
        }
        if arrived {
            progress(&answers);
        }
        Poll::Pending
    })
    .await
}

fn key(place: &Place) -> &str {
    place.machine.as_deref().unwrap_or("here")
}

/// One page out of the machines' answers. A machine that has not answered,
/// or failed, keeps the rows it last sent; `failed` says which ones failed.
fn merge(
    asked: &[(Place, String)],
    answers: &[Option<Answer>],
    known: &BTreeMap<String, Value>,
    rows: &str,
    cursor: &str,
) -> Result<Value, String> {
    let mut merged = Vec::new();
    let mut next = serde_json::Map::new();
    let mut page = json!({});
    let mut failed = Vec::new();
    let mut found = false;
    for ((place, url), answer) in asked.iter().zip(answers) {
        let value = match answer {
            Some(Ok(value)) => Some(value),
            Some(Err((status, message))) => {
                failed.push(match (&place.machine, *status) {
                    (Some(_), 403..=405) => format!(
                        "Update Minarbot on {} to use its automations from here.",
                        place.name
                    ),
                    (Some(_), _) => format!("{}: {message}", place.name),
                    (None, _) => message.clone(),
                });
                known.get(url)
            }
            None => known.get(url),
        };
        let Some(value) = value else {
            continue;
        };
        found = true;
        merged.extend(
            super::rows(&value[rows])
                .iter()
                .map(|row| on(place.machine.as_deref(), row.clone())),
        );
        match &value[cursor] {
            Value::Null => {}
            Value::String(after) => {
                next.insert(key(place).to_owned(), json!(after));
            }
            after => {
                next.insert(key(place).to_owned(), json!(after.to_string()));
            }
        }
        page["unread"] = json!(number(&page["unread"]) + number(&value["unread"]));
        page["truncated"] = json!(enabled(&page["truncated"]) || enabled(&value["truncated"]));
        if page["zone"].is_null() {
            page["zone"] = value["zone"].clone();
        }
    }
    if !found && !failed.is_empty() {
        return Err(failed.join(" "));
    }
    page[rows] = json!(merged);
    page["next"] = if next.is_empty() {
        Value::Null
    } else {
        json!(Value::Object(next).to_string())
    };
    page["failed"] = json!(failed.join(" "));
    Ok(page)
}

/// A paged list from the shown machines.
#[derive(Clone, Copy)]
pub(super) struct List {
    pub query: ui::Query<Value>,
    cursors: RwSignal<Vec<String>>,
}

impl List {
    /// Reads the first page again.
    pub fn reset(self) {
        self.cursors.set(Vec::new());
        self.query.data.set(None);
        self.query.reload.run(());
    }

    pub fn first(self) -> bool {
        self.cursors.with(Vec::is_empty)
    }

    fn next(self) -> Option<String> {
        let page = self.query.data.get()?;
        page["next"].as_str().map(str::to_owned)
    }

    fn turn(self, next: bool) {
        if next {
            if let Some(cursor) = untrack(move || self.next()) {
                self.cursors.update(|cursors| cursors.push(cursor));
            }
        } else {
            self.cursors.update(|cursors| {
                cursors.pop();
            });
        }
        self.query.data.set(None);
        self.query.reload.run(());
    }
}

#[component]
pub(super) fn Pager(
    list: List,
    previous: &'static str,
    next: &'static str,
    #[prop(default = Signal::stored(false), into)] busy: Signal<bool>,
) -> impl IntoView {
    view! {
        <div class="k-pager" hidden=move || list.first() && list.next().is_none()>
            <button type="button" class="k-icon-btn" aria-label=previous disabled=move || list.first() || busy.get()
                on:click=move |_| list.turn(false)>{kit::icon(kit::icons().left)}</button>
            <button type="button" class="k-icon-btn" aria-label=next disabled=move || list.next().is_none() || busy.get()
                on:click=move |_| list.turn(true)>{kit::icon(kit::icons().right)}</button>
        </div>
    }
}

/// What the owner should know about machines missing from `list`.
#[component]
pub(super) fn Missing(fleet: Fleet, list: List) -> impl IntoView {
    let failed = Memo::new(move |_| {
        list.query.data.with(|page| {
            page.as_ref()
                .map(|page| text(&page["failed"]).to_owned())
                .unwrap_or_default()
        })
    });
    view! {
        <Show when=move || !failed.with(String::is_empty)>
            <kit::Alert tone="warn">{failed}</kit::Alert>
        </Show>
        <Show when=move || !fleet.note.with(String::is_empty)>
            <p class="k-field__hint" role="status">{fleet.note}</p>
        </Show>
    }
}

/// Shown where an automation needs an agent and the shown machines have none.
pub(super) fn no_agents() -> impl IntoView {
    view! {
        <kit::Alert actions=kit::content(|| view! {
            <a class="k-btn k-btn--sm k-btn--secondary" href="/agents">"Open agents"</a>
        })>"Every automation belongs to an agent. Create one first."</kit::Alert>
    }
}

/// Builds `children` as views of `machine`.
#[component]
pub(super) fn On(machine: Option<String>, children: Children) -> impl IntoView {
    view! { <leptos::context::Provider value=machine_scope::MachineScope(machine)>{children()}</leptos::context::Provider> }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(id: &str, status: &str, owned: bool, access: bool) -> Result<Machine, String> {
        serde_json::from_value(json!({
            "id": id, "name": format!("Machine {id}"), "origin": null, "status": status,
            "agents": [], "agentAccess": access, "sameOwner": owned,
        }))
        .map_err(|error| error.to_string())
    }

    fn ids(places: &[Place]) -> Vec<Option<&str>> {
        places
            .iter()
            .map(|place| place.machine.as_deref())
            .collect()
    }

    #[test]
    fn all_devices_show_every_reachable_machine_of_the_owner() -> Result<(), String> {
        let machines = [
            machine("a", "online", true, true)?,
            machine("b", "offline", true, true)?,
            machine("c", "online", false, true)?,
            machine("d", "online", true, false)?,
        ];
        let (places, note) = choose(&DeviceFilter::All, Some(&machines));
        assert_eq!(ids(&places), [None, Some("a")]);
        assert_eq!(note, "Machine b is offline. Its automations are not shown.");
        let (places, note) = choose(&DeviceFilter::ThisDevice, Some(&machines));
        assert_eq!((ids(&places), note.as_str()), (vec![None], ""));
        let (places, note) = choose(&DeviceFilter::Remote("a".into()), Some(&machines));
        assert_eq!((ids(&places), note.as_str()), (vec![Some("a")], ""));
        for id in ["b", "c", "d", "gone"] {
            let (places, note) = choose(&DeviceFilter::Remote(id.into()), Some(&machines));
            assert!(places.is_empty() && !note.is_empty(), "{id}: {note}");
        }
        Ok(())
    }

    #[test]
    fn machines_merge_into_one_page_and_a_failed_one_keeps_its_rows() -> Result<(), String> {
        let place = |machine: Option<&str>| Place {
            machine: machine.map(str::to_owned),
            name: machine.unwrap_or("This device").to_owned(),
        };
        let asked = [
            (place(None), "/here".to_owned()),
            (place(Some("m")), "/m".to_owned()),
        ];
        let local = json!({"routines":[{"id":"1"}],"next_after":"1"});
        let remote = json!({"routines":[{"id":"2"}],"next_after":null});
        let known = BTreeMap::new();
        let page = merge(
            &asked,
            &[Some(Ok(local.clone())), Some(Ok(remote.clone()))],
            &known,
            "routines",
            "next_after",
        )?;
        assert_eq!(
            page["routines"],
            json!([{"id":"1"},{"id":"2","@machine":"m"}])
        );
        assert_eq!(page["next"], json!(r#"{"here":"1"}"#));
        assert_eq!(machine_of(&page["routines"][1]).as_deref(), Some("m"));

        let known = BTreeMap::from([("/m".to_owned(), remote)]);
        let failed = Some(Err((503, "Paired machine is offline.".to_owned())));
        let page = merge(
            &asked,
            &[Some(Ok(local)), failed.clone()],
            &known,
            "routines",
            "next_after",
        )?;
        assert_eq!(rows(&page["routines"]).len(), 2);
        assert_eq!(page["failed"], "m: Paired machine is offline.");
        let nothing = merge(
            &asked[1..],
            &[failed],
            &BTreeMap::new(),
            "routines",
            "next_after",
        );
        assert_eq!(nothing, Err("m: Paired machine is offline.".into()));
        Ok(())
    }
}
