use super::{
    card::{CardEntry, Mood},
    machine_status, DeviceFilter, Machine,
};
use crate::shell::machine_from_path;
use leptos::prelude::*;

const REMOTE_TONE_COUNT: u32 = 6;

/// Visual identity metadata for distinguishing devices on the Agents board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DeviceTone {
    pub kind: &'static str,
    pub tone: &'static str,
}

impl DeviceTone {
    pub fn local() -> Self {
        Self {
            kind: "local",
            tone: "local",
        }
    }

    pub fn for_entry(machine_id: Option<&str>, machine_name: Option<&str>) -> Self {
        let key = machine_id
            .filter(|id| !id.is_empty())
            .or_else(|| machine_name.filter(|name| !name.is_empty()));
        match key {
            Some(seed) => Self::remote(seed),
            None => Self::local(),
        }
    }

    pub fn remote(seed: &str) -> Self {
        let idx = fnv1a_32(seed) % REMOTE_TONE_COUNT;
        let tone = match idx {
            0 => "0",
            1 => "1",
            2 => "2",
            3 => "3",
            4 => "4",
            _ => "5",
        };
        Self {
            kind: "remote",
            tone,
        }
    }
}

fn fnv1a_32(input: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in input.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Crisp 12x12 inline SVG device glyph (`aria-hidden`, geometry only so `.textContent` stays clean).
pub(super) fn device_icon(kind: &'static str) -> impl IntoView {
    if kind == "remote" {
        view! {
            <svg class="device-glyph" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <rect x="2" y="2.5" width="12" height="4.5" rx="1.2" />
                <rect x="2" y="9" width="12" height="4.5" rx="1.2" />
                <circle cx="5" cy="4.75" r="0.65" fill="currentColor" stroke="none" />
                <circle cx="5" cy="11.25" r="0.65" fill="currentColor" stroke="none" />
            </svg>
        }
        .into_any()
    } else {
        view! {
            <svg class="device-glyph" width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                <rect x="2.25" y="3" width="11.5" height="7.75" rx="1.5" />
                <path d="M1.25 13h13.5" />
            </svg>
        }
        .into_any()
    }
}

/// One device's section on the `All devices · Agents` board.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DeviceGroup {
    pub machine_id: Option<String>,
    pub label: String,
    pub status_label: String,
    pub is_online: bool,
    pub tone: DeviceTone,
    pub entries: Vec<CardEntry>,
    pub total: usize,
    pub working: usize,
    pub needs_you: usize,
}

impl DeviceGroup {
    fn from_entries(
        machine_id: Option<String>,
        label: String,
        status_label: String,
        is_online: bool,
        entries: Vec<CardEntry>,
    ) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        let mut working = 0usize;
        let mut needs_you = 0usize;
        for entry in &entries {
            match Mood::from_agent(&entry.agent) {
                Mood::Working => working += 1,
                Mood::NeedsYou => needs_you += 1,
                Mood::Done | Mood::Idle => {}
            }
        }
        let total = entries.len();
        let tone = DeviceTone::for_entry(machine_id.as_deref(), Some(&label));
        Some(Self {
            machine_id,
            label,
            status_label,
            is_online,
            tone,
            entries,
            total,
            working,
            needs_you,
        })
    }
}

/// Groups visible agent entries by device, keeping `This device` first and preserving
/// each device's internal ordering (Chief of Staff first).
pub(super) fn group_by_device(
    visible_rows: Vec<CardEntry>,
    paired_machines: &[Machine],
) -> Vec<DeviceGroup> {
    let mut local = Vec::new();
    let mut buckets: Vec<(Option<String>, String, Vec<CardEntry>)> = Vec::new();

    for entry in visible_rows {
        if entry.machine_id.is_none() {
            local.push(entry);
            continue;
        }
        let key = entry.machine_id.clone();
        if let Some((_, _, list)) = buckets.iter_mut().find(|(k, _, _)| *k == key) {
            list.push(entry);
        } else {
            let label = entry
                .machine_name
                .clone()
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    key.as_deref().and_then(|id| {
                        paired_machines
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| m.name.clone())
                    })
                })
                .unwrap_or_else(|| "Paired device".to_owned());
            buckets.push((key, label, vec![entry]));
        }
    }

    let mut groups = Vec::with_capacity(buckets.len() + 1);
    if let Some(group) = DeviceGroup::from_entries(
        None,
        "This device".to_owned(),
        "Local".to_owned(),
        true,
        local,
    ) {
        groups.push(group);
    }
    for (machine_id, label, list) in buckets {
        let machine = machine_id
            .as_deref()
            .and_then(|id| paired_machines.iter().find(|m| m.id == id));
        let is_online = machine.is_none_or(|m| m.status == "online");
        let status_label = match machine {
            Some(m) if m.status == "online" => "Online".to_owned(),
            Some(m) => machine_status(&m.status).to_owned(),
            None => "Online".to_owned(),
        };
        if let Some(group) =
            DeviceGroup::from_entries(machine_id, label, status_label, is_online, list)
        {
            groups.push(group);
        }
    }
    groups
}

/// Switches the active device using the same routing contract as the sidebar switcher.
fn switch_device(selected_device: Option<RwSignal<DeviceFilter>>, next: DeviceFilter) {
    let current = crate::router::get()
        .map(crate::router::Router::page_path)
        .or_else(|| window().location().pathname().ok())
        .and_then(|path| machine_from_path(&path));
    let nav_target = match &next {
        DeviceFilter::Remote(id) if current.as_ref() != Some(id) => {
            Some(format!("/machines/{id}/agents"))
        }
        DeviceFilter::All | DeviceFilter::ThisDevice if current.is_some() => {
            Some("/agents".to_owned())
        }
        _ => None,
    };
    if let Some(sig) = selected_device {
        sig.set(next);
    }
    if let Some(target) = nav_target {
        crate::router::open(&target);
    }
}

/// Quick in-page filter bar shown on the Agents board when paired machines exist.
/// Uses `aria-label="Filter agents by device"` so it stays distinct from the sidebar `"Devices"` group.
pub(super) fn render_device_filter_bar(
    active_mode: Memo<DeviceFilter>,
    selected_device: Option<RwSignal<DeviceFilter>>,
    paired_machines: Memo<Vec<Machine>>,
    all_visible_count: Signal<Option<usize>>,
) -> impl IntoView {
    move || {
        let paired = paired_machines.get();
        if paired.is_empty() {
            return None;
        }
        let mode = active_mode.get();
        let all_active = mode == DeviceFilter::All;
        let local_active = mode == DeviceFilter::ThisDevice;
        let total_badge = (all_active)
            .then(|| all_visible_count.get())
            .flatten()
            .map(|n| n.to_string());
        let local_tone = DeviceTone::local();
        Some(view! {
            <div class="agents-board__filters" role="group" aria-label="Filter agents by device">
                <button
                    type="button"
                    class="agents-board__filter-pill"
                    class:is-active=all_active
                    aria-pressed=all_active.to_string()
                    on:click=move |_| switch_device(selected_device, DeviceFilter::All)
                >
                    <span>"All devices"</span>
                    {total_badge.map(|count| view! { <span class="agents-board__filter-count">{count}</span> })}
                </button>
                <button
                    type="button"
                    class="agents-board__filter-pill"
                    class:is-active=local_active
                    data-device-kind=local_tone.kind
                    data-device-tone=local_tone.tone
                    aria-pressed=local_active.to_string()
                    on:click=move |_| switch_device(selected_device, DeviceFilter::ThisDevice)
                >
                    {device_icon(local_tone.kind)}
                    <span>"This device"</span>
                </button>
                {paired.into_iter().map(|machine| {
                    let id = machine.id.clone();
                    let click_id = id.clone();
                    let is_active = mode == DeviceFilter::Remote(id.clone());
                    let is_online = machine.status == "online";
                    let tone = DeviceTone::remote(&id);
                    let status_text = machine_status(&machine.status);
                    let title = format!("{} · {status_text}", machine.name);
                    let name = machine.name;
                    view! {
                        <button
                            type="button"
                            class="agents-board__filter-pill"
                            class:is-active=is_active
                            data-device-kind=tone.kind
                            data-device-tone=tone.tone
                            title=title
                            aria-pressed=is_active.to_string()
                            on:click=move |_| switch_device(selected_device, DeviceFilter::Remote(click_id.clone()))
                        >
                            <span class=if is_online { "device-pill__dot is-online" } else { "device-pill__dot is-offline" } aria-hidden="true"></span>
                            {device_icon(tone.kind)}
                            <span class="agents-board__filter-label">{name}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
        })
    }
}

/// Renders one device's grouped section header and card grid.
pub(super) fn render_device_group_section(
    group: DeviceGroup,
    render_card_fn: impl Fn(CardEntry) -> AnyView,
) -> impl IntoView {
    let count_text = if group.total == 1 {
        "1 agent".to_owned()
    } else {
        format!("{} agents", group.total)
    };
    let status_cls = if group.machine_id.is_none() {
        "agents-board__device-status is-local"
    } else if group.is_online {
        "agents-board__device-status is-online"
    } else {
        "agents-board__device-status is-offline"
    };
    let aria_label = group.label.clone();
    view! {
        <section
            class="agents-board__device-group"
            data-device-kind=group.tone.kind
            data-device-tone=group.tone.tone
            aria-label=aria_label
        >
            <header class="agents-board__device-head">
                <div class="agents-board__device-title">
                    <span class="agents-board__device-icon" aria-hidden="true">
                        {device_icon(group.tone.kind)}
                    </span>
                    <h2 class="agents-board__device-name">{group.label}</h2>
                    <span class=status_cls>
                        <span class="agents-board__device-status-dot" aria-hidden="true"></span>
                        <span>{group.status_label}</span>
                    </span>
                </div>
                <div class="agents-board__device-meta">
                    {(group.needs_you > 0).then(|| view! {
                        <span class="agents-board__device-stat is-needs-you">{format!("{} needs you", group.needs_you)}</span>
                    })}
                    {(group.working > 0).then(|| view! {
                        <span class="agents-board__device-stat is-working">{format!("{} working", group.working)}</span>
                    })}
                    <span class="agents-board__device-count">{count_text}</span>
                </div>
            </header>
            <div class="agents-board__grid">
                {group.entries.into_iter().map(render_card_fn).collect_view()}
            </div>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::agents_board::card::BoardAgent;
    use crate::workspace_route::VULP_AGENT_ID;
    use serde_json::json;

    fn sample_machine(id: &str, name: &str, status: &str) -> Result<Machine, String> {
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "status": status,
            "agentAccess": true,
            "agents": []
        }))
        .map_err(|err| err.to_string())
    }

    fn sample_entry(id: &str, name: &str, mood: &str, machine: Option<&Machine>) -> CardEntry {
        CardEntry {
            machine_id: machine.map(|m| m.id.clone()),
            machine_name: machine.map(|m| m.name.clone()),
            agent_access: true,
            offline_status: None,
            agent: BoardAgent {
                id: id.to_owned(),
                name: name.to_owned(),
                mood: mood.to_owned(),
                ..BoardAgent::default()
            },
        }
    }

    #[test]
    fn device_tone_is_deterministic_and_separates_local_from_remote() {
        let local = DeviceTone::for_entry(None, None);
        assert_eq!(local.kind, "local");
        assert_eq!(local.tone, "local");

        let first = DeviceTone::for_entry(Some("machine-linc"), Some("LINC"));
        let repeat = DeviceTone::for_entry(Some("machine-linc"), Some("LINC"));
        assert_eq!(first.kind, "remote");
        assert_eq!(first, repeat);
        assert!(matches!(first.tone, "0" | "1" | "2" | "3" | "4" | "5"));
    }

    #[test]
    fn group_by_device_keeps_local_first_and_summarizes_activity() -> Result<(), String> {
        let linc = sample_machine("m-linc", "LINC", "online")?;
        let vps = sample_machine("m-vps", "VPS", "offline")?;
        let rows = vec![
            sample_entry(VULP_AGENT_ID, "Alpha", "done", None),
            sample_entry("a1", "Gatra", "working", None),
            sample_entry(VULP_AGENT_ID, "Vulp", "idle", Some(&linc)),
            sample_entry("a2", "Raka", "needs_you", Some(&linc)),
            sample_entry("a3", "Sora", "idle", Some(&vps)),
        ];
        let groups = group_by_device(rows, &[linc, vps]);
        assert_eq!(groups.len(), 3);

        assert_eq!(groups[0].label, "This device");
        assert_eq!(groups[0].status_label, "Local");
        assert!(groups[0].is_online);
        assert_eq!(groups[0].total, 2);
        assert_eq!(groups[0].working, 1);
        assert_eq!(groups[0].needs_you, 0);
        assert_eq!(groups[0].entries[0].agent.name, "Alpha");
        assert_eq!(groups[0].entries[1].agent.name, "Gatra");

        assert_eq!(groups[1].label, "LINC");
        assert_eq!(groups[1].status_label, "Online");
        assert!(groups[1].is_online);
        assert_eq!(groups[1].total, 2);
        assert_eq!(groups[1].needs_you, 1);
        assert_eq!(groups[1].entries[0].agent.name, "Vulp");
        assert_eq!(groups[1].entries[1].agent.name, "Raka");

        assert_eq!(groups[2].label, "VPS");
        assert!(!groups[2].is_online);
        assert_eq!(groups[2].total, 1);
        Ok(())
    }
}
