//! Keep the sidebar's projects in sync with the machines we can still use.
use super::{api, Projects, RemoteProjectsMap};
use crate::settings::MachineList;
use leptos::prelude::*;

pub(super) fn watch(
    machines: MachineList,
    projects: RwSignal<RemoteProjectsMap>,
) -> impl Fn(bool) + Copy + Send + Sync + 'static {
    let visible = super::workspace_visible();
    let online = Memo::new(move |_| {
        machines.with(|list| {
            list.as_ref()
                .and_then(|list| list.as_ref().ok())
                .into_iter()
                .flat_map(|list| &list.machines)
                .filter(|peer| peer.status == "online" && peer.agent_access)
                .map(|peer| peer.id.clone())
                .collect::<Vec<_>>()
        })
    });
    let generation = RwSignal::new(0u32);
    let last_read = StoredValue::new(0.0);
    let refresh = move |force: bool| {
        let now = js_sys::Date::now();
        if !visible.get_untracked() || (!force && now - last_read.get_value() < 10_000.0) {
            return;
        }
        last_read.set_value(now);
        let current = generation.get_untracked().wrapping_add(1);
        generation.set(current);
        for id in online.get_untracked() {
            leptos::task::spawn_local(async move {
                if generation.try_get_untracked() != Some(current)
                    || visible.try_get_untracked() != Some(true)
                    || online.try_with_untracked(|ids| ids.contains(&id)) != Some(true)
                {
                    return;
                }
                let url = format!("/api/machines/{id}/forward/projects");
                let result = api::read_status::<Projects>(&url).await;
                if generation.try_get_untracked() != Some(current)
                    || online.try_with_untracked(|ids| ids.contains(&id)) != Some(true)
                {
                    return;
                }
                if matches!(result, Err((403, _))) {
                    // A read already in flight when access changed must not
                    // leave the previous machine's project names on screen.
                    projects.maybe_update(|map| map.remove(&id).is_some());
                    super::attention::machines_changed();
                    return;
                }
                let result = result.map_err(|(_, message)| message);
                projects.maybe_update(|map| {
                    if map.get(&id) == Some(&result) {
                        return false;
                    }
                    map.insert(id, result);
                    true
                });
            });
        }
    };
    Effect::new(move |_| {
        let targets = online.get();
        projects.maybe_update(|map| {
            let previous = map.len();
            map.retain(|id, _| targets.contains(id));
            map.len() != previous
        });
        // The modal hides the workspace. Resume immediately when it closes.
        if visible.get() {
            refresh(true);
        }
    });
    refresh
}
