//! The messaging roster intentionally omits the Chief of Staff. Only read the
//! selected machine's directory while it grants this device agent access.

use super::{Agent, DeviceFilter, Machines};
use crate::{api, connection_ui, machine_scope::api_on, workspace_route::VULP_AGENT_ID};
use leptos::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Directory {
    guide: Option<Agent>,
}

#[derive(Clone, Copy)]
pub(super) struct RemoteGuide {
    guide: Signal<Option<(String, Agent)>>,
    loading: Signal<Option<String>>,
}

impl RemoteGuide {
    pub(super) fn loading(self, machine: &str) -> bool {
        self.loading.with(|id| id.as_deref() == Some(machine))
    }

    pub(super) fn on(self, machine: &str) -> Option<Agent> {
        self.guide.with(|value| {
            let (id, guide) = value.as_ref()?;
            (id == machine).then(|| guide.clone())
        })
    }
}

pub(super) fn provide(
    selected: RwSignal<DeviceFilter>,
    machines: ReadSignal<Option<Result<Machines, String>>>,
) {
    let visible = super::workspace_visible();
    let target = Memo::new(move |_| {
        let DeviceFilter::Remote(id) = selected.get() else {
            return None;
        };
        machines.with(|data| {
            data.as_ref()?
                .as_ref()
                .ok()?
                .machines
                .iter()
                .find(|peer| peer.id == id && peer.status == "online" && peer.agent_access)
                .map(|_| id)
        })
    });
    let directory = connection_ui::query_request(move || {
        if !visible.get_untracked() {
            return None;
        }
        let id = target.get_untracked()?;
        Some(async move {
            let path = api_on(Some(&id), "/api/agents");
            let data = api::read::<Directory>(&path).await?;
            let guide = data.guide.filter(|g| g.id == VULP_AGENT_ID && !g.hidden);
            Ok((id, guide))
        })
    });
    Effect::new(move |previous: Option<Option<String>>| {
        let id = target.get();
        let active = visible.get();
        if let Some(previous) = previous {
            if previous != id {
                directory.data.set(None);
            }
            if active {
                directory.reload.run(());
            } else {
                directory.invalidate();
            }
        }
        id
    });
    directory.poll(15_000, move || {
        visible.get_untracked() && target.with_untracked(Option::is_some)
    });
    provide_context(RemoteGuide {
        guide: Signal::derive(move || {
            let id = target.get()?;
            let (peer, guide) = directory.data.get()?;
            guide.filter(|_| peer == id).map(|agent| (id, agent))
        }),
        loading: Signal::derive(move || {
            let id = target.get()?;
            let ready = directory
                .data
                .with(|data| data.as_ref().is_some_and(|(peer, _)| *peer == id));
            (!ready && directory.error.with(String::is_empty)).then_some(id)
        }),
    });
}
