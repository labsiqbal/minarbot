//! Live visual System Monitor panel for Vulp (replaces the Computer tab on Vulp),
//! styled to match Swarm Studio and Swarm Mention Network.

mod topology;

use super::computer_popup::ComputerPopup;
use crate::conversation::*;
use serde::Deserialize;
use serde_json::json;
use topology::{topology_section, SelectedNode};

pub(super) const MONITOR_ICON: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 12h4l3-7 4 14 3-7h4"/></svg>"#;

const POLL_MS: u64 = 2500;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorSnapshot {
    pub(super) generated_at: String,
    pub(super) vulp: MonitorVulp,
    pub(super) kpi: MonitorKpi,
    pub(super) projects: Vec<MonitorProject>,
    pub(super) agents: Vec<MonitorAgent>,
    pub(super) desktops: Vec<MonitorDesktop>,
    pub(super) enabled_desktop_agents: Vec<EnabledDesktopAgent>,
    pub(super) swarms: Vec<MonitorSwarm>,
    pub(super) health: MonitorHealth,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorVulp {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) role: String,
    pub(super) decision_routing: bool,
    pub(super) decision_model: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorKpi {
    pub(super) active_agents: usize,
    pub(super) total_agents: usize,
    pub(super) active_swarm_workers: i64,
    pub(super) total_swarm_workers: i64,
    pub(super) running_desktops: usize,
    pub(super) max_desktops: usize,
    pub(super) alerts: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorProject {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) active_handoffs: i64,
    pub(super) member_ids: Vec<String>,
    pub(super) href: String,
    pub(super) section_name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorAgent {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) role: String,
    pub(super) model: String,
    pub(super) provider_name: String,
    pub(super) mood: String,
    pub(super) needs_you: i64,
    pub(super) project_id: Option<String>,
    pub(super) project_name: Option<String>,
    pub(super) place: String,
    pub(super) step: String,
    pub(super) href: String,
    pub(super) computer_state: String,
    pub(super) computer_enabled: bool,
    pub(super) computer_available: bool,
    pub(super) computer_control_mode: String,
    pub(super) computer_stops_in_ms: Option<u64>,
    pub(super) computer_waits: i64,
    pub(super) swarm_active: i64,
    pub(super) swarm_total: i64,
    pub(super) swarm_failed: i64,
    pub(super) swarm_status: Option<String>,
    pub(super) last_error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorDesktop {
    pub(super) agent_id: String,
    pub(super) agent_name: String,
    pub(super) state: String,
    pub(super) control_mode: String,
    pub(super) stops_in_ms: Option<u64>,
    pub(super) always_on: bool,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) place: String,
    pub(super) step: String,
    pub(super) screenshot_url: String,
    pub(super) href: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct EnabledDesktopAgent {
    pub(super) agent_id: String,
    pub(super) agent_name: String,
    pub(super) href: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorSwarm {
    pub(super) id: String,
    pub(super) agent_id: String,
    pub(super) agent_name: String,
    pub(super) title: String,
    pub(super) state: String,
    pub(super) honest_status: String,
    pub(super) running: i64,
    pub(super) done: i64,
    pub(super) failed: i64,
    pub(super) stopped: i64,
    pub(super) total: i64,
    pub(super) error: Option<String>,
    pub(super) href: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorHealth {
    pub(super) providers: Vec<MonitorProvider>,
    pub(super) machines: Vec<MonitorMachine>,
    pub(super) prerequisites: Vec<MonitorPrerequisite>,
    pub(super) failed_turns: Vec<MonitorFailedTurn>,
    pub(super) alert_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorPrerequisite {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) status: String,
    pub(super) detail: String,
    pub(super) fix: Option<String>,
    pub(super) fix_command: Option<String>,
    pub(super) href: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorProvider {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) enabled: bool,
    pub(super) status: String,
    pub(super) detail: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorMachine {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) status: String,
    pub(super) detail: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct MonitorFailedTurn {
    pub(super) turn_id: String,
    pub(super) agent_id: String,
    pub(super) agent_name: String,
    pub(super) error: String,
    pub(super) href: String,
    pub(super) created: String,
}

impl MonitorSnapshot {
    /// The snapshot with its links and pictures on `machine`.
    fn on(mut self, machine: Option<&str>) -> Self {
        let health = &mut self.health;
        let links = self
            .projects
            .iter_mut()
            .map(|row| &mut row.href)
            .chain(self.agents.iter_mut().map(|row| &mut row.href))
            .chain(self.desktops.iter_mut().map(|row| &mut row.href))
            .chain(
                self.enabled_desktop_agents
                    .iter_mut()
                    .map(|row| &mut row.href),
            )
            .chain(self.swarms.iter_mut().map(|row| &mut row.href))
            .chain(health.failed_turns.iter_mut().map(|row| &mut row.href))
            .chain(
                health
                    .prerequisites
                    .iter_mut()
                    .filter_map(|row| row.href.as_mut()),
            );
        for href in links {
            *href = crate::machine_scope::link_on(machine, href);
        }
        for desktop in &mut self.desktops {
            desktop.screenshot_url = crate::machine_scope::api_on(machine, &desktop.screenshot_url);
        }
        self
    }
}

fn format_idle_remaining(ms: Option<u64>, always_on: bool) -> String {
    if always_on {
        return "always on".into();
    }
    let Some(ms) = ms else {
        return String::new();
    };
    let mins = (ms / 60_000).max(1);
    format!("stops ~{mins}m")
}

fn swarm_tag(status: &str) -> (&'static str, &'static str) {
    match status {
        "running" => ("running", "swarm-mention"),
        "completed" => ("completed", "swarm-inline-tag is-success"),
        "partial" => ("partial", "swarm-inline-tag is-warn"),
        "failed" => ("failed", "swarm-inline-tag is-danger"),
        _ => ("stopped", "swarm-inline-tag"),
    }
}

pub(super) fn panel(
    chat: Chat,
    computer_popup: ComputerPopup,
    profile: Callback<()>,
) -> impl IntoView {
    crate::lazy_view::load("monitor", move || {
        monitor_chunk(chat, computer_popup, profile)
    })
}

#[leptos::wasm_split::wasm_split(vulp_monitor, wasm_split_path = leptos::wasm_split, fallible)]
fn monitor_chunk(
    chat: Chat,
    computer_popup: ComputerPopup,
    profile: Callback<()>,
) -> crate::lazy_view::ChunkView {
    Ok(body(chat, computer_popup, profile).into_any())
}

fn body(chat: Chat, computer_popup: ComputerPopup, profile: Callback<()>) -> impl IntoView {
    let data = RwSignal::new(None::<Result<MonitorSnapshot, String>>);
    let selected = RwSignal::new(SelectedNode::None);
    let live = RwSignal::new(true);
    let stopping = RwSignal::new(None::<String>);
    let action_error = RwSignal::new(String::new());
    let tick = RwSignal::new(0_u32);
    let reading = RwSignal::new(false);
    let failed = RwSignal::new(false);

    let fetch_now = move || {
        if reading.get_untracked() {
            return;
        }
        reading.set(true);
        let url = chat.api("/api/vulp/monitor");
        let machine = chat.machine();
        leptos::task::spawn_local(async move {
            let result = crate::api::read::<MonitorSnapshot>(&url)
                .await
                .map(|snapshot| snapshot.on(machine.as_deref()));
            let is_err = result.is_err();
            if data.try_set(Some(result)).is_some() {
                tick.update(|n| *n = n.wrapping_add(1));
                failed.try_set(is_err);
            }
            reading.try_set(false);
        });
    };

    fetch_now();
    crate::connection_ui::poll_with_backoff(
        POLL_MS,
        move || {
            let active = live.try_get_untracked() == Some(true)
                && chat.details.try_get_untracked() == Some(true)
                && chat.tab.try_get_untracked() == Some("monitor");
            (active && !reading.get_untracked()).then(|| failed.get_untracked())
        },
        fetch_now,
    );

    let stop_desktop = Callback::new(move |agent_id: String| {
        if stopping.get_untracked().is_some() {
            return;
        }
        stopping.set(Some(agent_id.clone()));
        action_error.set(String::new());
        let url = chat.api(&format!("/api/agents/{agent_id}/computer/stop"));
        leptos::task::spawn_local(async move {
            let res = crate::api::post::<Value>(&url, &json!({})).await;
            let _ = stopping.try_set(None);
            match res {
                Ok(_) => fetch_now(),
                Err(msg) => {
                    let _ = action_error.try_set(msg);
                }
            }
        });
    });

    view! {
        <div class="right-panel__body vulp-mon" role="region"
            aria-label=move || data.with(|value| {
                value.as_ref().and_then(|result| result.as_ref().ok())
                    .map(|snap| format!("{} System Monitor", snap.vulp.name))
                    .unwrap_or_else(|| "System Monitor".to_owned())
            })>
            <div class="vulp-mon__toolbar">
                <button type="button"
                    class="swarm-live-btn"
                    class:is-live=move || live.get()
                    aria-pressed=move || live.get().to_string()
                    on:click=move |_| {
                        let next = !live.get_untracked();
                        live.set(next);
                        if next {
                            fetch_now();
                        }
                    }>
                    <span class="swarm-live-dot"></span>
                    {move || if live.get() { "Live" } else { "Paused" }}
                </button>
                <span class="swarm-deck-meta">
                    {move || data.with(|v| {
                        v.as_ref()
                            .and_then(|r| r.as_ref().ok())
                            .map(|s| format!("{} agents · {} desktops", s.kpi.total_agents, s.kpi.running_desktops))
                            .unwrap_or_else(|| "Telemetry".into())
                    })}
                </span>
                <button type="button" class="swarm-export-btn vulp-mon__refresh"
                    disabled=move || reading.get()
                    on:click=move |_| fetch_now()>
                    "Refresh"
                </button>
            </div>

            {move || {
                let err = action_error.get();
                (!err.is_empty()).then(|| view! {
                    <div class="k-alert k-alert--danger" role="alert">{err}</div>
                })
            }}

            {move || match data.get() {
                None => view! {
                    <div class="swarm-sub-empty" role="status">"Loading live telemetry…"</div>
                }.into_any(),
                Some(Err(err)) => view! {
                    <div class="k-alert k-alert--danger" role="alert">
                        <span>{err}</span>
                        <button type="button" class="swarm-ov-action-btn" on:click=move |_| fetch_now()>"Retry"</button>
                    </div>
                }.into_any(),
                Some(Ok(snap)) => {
                    let snap_sig = Signal::derive(move || {
                        data.with(|v| v.as_ref().and_then(|r| r.as_ref().ok()).cloned().unwrap_or_default())
                    });
                    render_monitor(snap, snap_sig, selected, computer_popup, profile, stopping, stop_desktop, tick).into_any()
                }
            }}
        </div>
    }
}

#[allow(clippy::too_many_arguments)]
fn render_monitor(
    snap: MonitorSnapshot,
    snap_sig: Signal<MonitorSnapshot>,
    selected: RwSignal<SelectedNode>,
    computer_popup: ComputerPopup,
    profile: Callback<()>,
    stopping: RwSignal<Option<String>>,
    stop_desktop: Callback<String>,
    tick: RwSignal<u32>,
) -> impl IntoView {
    let kpi = snap.kpi.clone();
    let desktops = snap.desktops.clone();
    let enabled_agents = snap.enabled_desktop_agents.clone();
    let swarms = snap.swarms.clone();
    let health = snap.health.clone();
    let alerts_cls = if kpi.alerts > 0 {
        "vulp-mon-kpi is-danger"
    } else {
        "vulp-mon-kpi is-success"
    };

    view! {
        // 1. Calm Swarm-style KPI metrics strip
        <div class="vulp-mon-kpis" aria-label="Workspace metrics">
            <div class="vulp-mon-kpi">
                <div class="vulp-mon-kpi__val">{format!("{}/{}", kpi.active_agents, kpi.total_agents)}</div>
                <div class="vulp-mon-kpi__label">"Agents"</div>
            </div>
            <div class="vulp-mon-kpi is-brand">
                <div class="vulp-mon-kpi__val">{format!("{}/{}", kpi.active_swarm_workers, kpi.total_swarm_workers)}</div>
                <div class="vulp-mon-kpi__label">"Swarms"</div>
            </div>
            <div class="vulp-mon-kpi is-success">
                <div class="vulp-mon-kpi__val">{format!("{}/{}", kpi.running_desktops, kpi.max_desktops)}</div>
                <div class="vulp-mon-kpi__label">"Desktops"</div>
            </div>
            <div class=alerts_cls>
                <div class="vulp-mon-kpi__val">{kpi.alerts.to_string()}</div>
                <div class="vulp-mon-kpi__label">"Alerts"</div>
            </div>
        </div>

        // 2. Swarm-Mention-style Workspace Graph + Elevated Node Inspector
        {topology_section(snap_sig, selected, computer_popup, profile)}

        // 3. Live Agent Computers
        <section class="swarm-ov-goal" aria-label="Agent computers">
            <div class="swarm-ov-goal__top">
                <span class="swarm-ov-eyebrow">"AGENT COMPUTERS"</span>
                <span class="swarm-ov-goal__parallel">
                    {format!("{}/{} running", kpi.running_desktops, kpi.max_desktops)}
                </span>
            </div>
            {if desktops.is_empty() {
                view! {
                    <div class="vulp-mon-empty">
                        <p class="swarm-rich-text vulp-mon-muted">"No agent desktops running right now."</p>
                        {(!enabled_agents.is_empty()).then(|| view! {
                            <div class="vulp-mon-actions">
                                {enabled_agents.into_iter().map(|a| {
                                    let aid = a.agent_id.clone();
                                    let aname = a.agent_name.clone();
                                    let label = format!("Open {}'s Computer", a.agent_name);
                                    view! {
                                        <button type="button" class="swarm-ov-action-btn"
                                            on:click=move |_| computer_popup.open(aid.clone(), aname.clone(), None)>
                                            {label}
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                        })}
                    </div>
                }.into_any()
            } else {
                view! {
                    <div class="vulp-mon-desktops">
                        {desktops.into_iter().map(|d| desktop_tile(d, computer_popup, stopping, stop_desktop, tick)).collect_view()}
                    </div>
                }.into_any()
            }}
        </section>

        // 4. Honest Swarm Status Gauges
        <section class="swarm-ov-goal" aria-label="Swarm status">
            <div class="swarm-ov-goal__top">
                <span class="swarm-ov-eyebrow">"SWARM STATUS"</span>
                <span class="swarm-ov-goal__parallel">"honest outcomes"</span>
            </div>
            {if swarms.is_empty() {
                view! { <p class="swarm-rich-text vulp-mon-muted">"No active or recent swarms."</p> }.into_any()
            } else {
                view! {
                    <div class="vulp-mon-swarms">
                        {swarms.into_iter().map(swarm_row).collect_view()}
                    </div>
                }.into_any()
            }}
        </section>

        // 5. System Health LED Strip
        <section class="swarm-ov-goal" aria-label="System health">
            <div class="swarm-ov-goal__top">
                <span class="swarm-ov-eyebrow">"SYSTEM HEALTH"</span>
                <span class="swarm-ov-goal__parallel">
                    {if health.alert_count == 0 {
                        "all clear".to_owned()
                    } else {
                        format!("{} alert{}", health.alert_count, if health.alert_count == 1 { "" } else { "s" })
                    }}
                </span>
            </div>
            <div class="vulp-mon-leds">
                {health.prerequisites.iter().cloned().map(|p| {
                    let cls = match p.status.as_str() {
                        "ready" => "swarm-inline-tag is-success vulp-mon-led-link",
                        "error" => "swarm-inline-tag is-danger vulp-mon-led-link",
                        "warn" => "swarm-inline-tag is-warn vulp-mon-led-link",
                        _ => "swarm-inline-tag vulp-mon-led-link",
                    };
                    let title = p.fix.clone().unwrap_or_else(|| p.detail.clone());
                    let label = format!("{} · {}", p.name, p.detail);
                    if let Some(href) = p.href {
                        view! {
                            <a class=cls href=href title=title>
                                <span class="vulp-mon-led__dot"></span>
                                <span>{label}</span>
                            </a>
                        }.into_any()
                    } else {
                        view! {
                            <span class=cls title=title>
                                <span class="vulp-mon-led__dot"></span>
                                <span>{label}</span>
                            </span>
                        }.into_any()
                    }
                }).collect_view()}
                {health.providers.into_iter().map(|p| {
                    let cls = match p.status.as_str() {
                        "ready" => "swarm-inline-tag is-success vulp-mon-led-link",
                        "error" => "swarm-inline-tag is-danger vulp-mon-led-link",
                        _ => "swarm-inline-tag vulp-mon-led-link",
                    };
                    view! {
                        <a class=cls href=crate::machine_scope::link("/settings/providers") title=p.detail.clone()>
                            <span class="vulp-mon-led__dot"></span>
                            <span>{format!("{} · {}", p.name, p.detail)}</span>
                        </a>
                    }
                }).collect_view()}
                {health.machines.into_iter().map(|m| {
                    let cls = match m.status.as_str() {
                        "ready" => "swarm-inline-tag is-success vulp-mon-led-link",
                        "error" => "swarm-inline-tag is-danger vulp-mon-led-link",
                        _ => "swarm-inline-tag is-warn vulp-mon-led-link",
                    };
                    view! {
                        <a class=cls href="/settings/machines" title=m.detail.clone()>
                            <span class="vulp-mon-led__dot"></span>
                            <span>{format!("{} · {}", m.name, m.detail)}</span>
                        </a>
                    }
                }).collect_view()}
            </div>
            {(!health.prerequisites.iter().all(|p| !matches!(p.status.as_str(), "error" | "warn"))).then(|| {
                let issues: Vec<MonitorPrerequisite> = health
                    .prerequisites
                    .into_iter()
                    .filter(|p| matches!(p.status.as_str(), "error" | "warn"))
                    .collect();
                view! {
                    <div class="vulp-mon-errors">
                        {issues.into_iter().map(|p| {
                            let tag_cls = if p.status == "error" {
                                "swarm-inline-tag is-danger"
                            } else {
                                "swarm-inline-tag is-warn"
                            };
                            let fix_cmd = p.fix_command.filter(|s| !s.is_empty());
                            let fix_note = if fix_cmd.is_none() {
                                p.fix.filter(|s| !s.is_empty())
                            } else {
                                None
                            };
                            view! {
                                <div class="vulp-mon-err-row is-prereq">
                                    <div class="vulp-mon-err-row__head">
                                        <span class=tag_cls>{p.name}</span>
                                        <span class="vulp-mon-err-row__detail">{p.detail}</span>
                                    </div>
                                    {fix_cmd.map(|cmd| view! {
                                        <code class="vulp-mon-err-row__cmd" dir="ltr">{cmd}</code>
                                    })}
                                    {fix_note.map(|note| view! {
                                        <span class="vulp-mon-err-row__note">{note}</span>
                                    })}
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }
            })}
            {(!health.failed_turns.is_empty()).then(|| view! {
                <div class="vulp-mon-errors">
                    {health.failed_turns.into_iter().map(|e| view! {
                        <a class="vulp-mon-err-row" href=e.href>
                            <span class="swarm-inline-tag is-danger">{e.agent_name}</span>
                            <span class="vulp-mon-err-row__msg">{e.error}</span>
                        </a>
                    }).collect_view()}
                </div>
            })}
        </section>
    }
}

fn desktop_tile(
    d: MonitorDesktop,
    computer_popup: ComputerPopup,
    stopping: RwSignal<Option<String>>,
    stop_desktop: Callback<String>,
    tick: RwSignal<u32>,
) -> impl IntoView {
    let img_failed = RwSignal::new(false);
    let aid_watch = d.agent_id.clone();
    let aname_watch = d.agent_name.clone();
    let aid_tile = d.agent_id.clone();
    let aname_tile = d.agent_name.clone();
    let aid_stop = d.agent_id.clone();
    let aid_busy = d.agent_id.clone();
    let meta = format_idle_remaining(d.stops_in_ms, d.always_on);
    let ctrl_tag = if d.control_mode == "user" {
        "you control".to_owned()
    } else {
        d.state.clone()
    };
    let shot_base = d.screenshot_url.clone();
    let alt = format!("{}'s live desktop", d.agent_name);

    view! {
        <div class="vulp-mon-desktop">
            <div class="vulp-mon-desktop__head">
                <div class="vulp-mon-desktop__id">
                    <span class="swarm-live-dot vulp-mon-desktop__dot"></span>
                    <span class="swarm-net-event__sender">{format!("{}'s Computer", d.agent_name)}</span>
                    <span class="swarm-meta-pill">{ctrl_tag}</span>
                </div>
                <div class="vulp-mon-actions">
                    <button type="button" class="swarm-ov-action-btn is-brand"
                        on:click=move |_| computer_popup.open(aid_watch.clone(), aname_watch.clone(), None)>
                        "Watch"
                    </button>
                    <button type="button" class="swarm-ov-action-btn is-danger"
                        disabled=move || stopping.with(|s| s.as_deref() == Some(aid_busy.as_str()))
                        on:click=move |_| stop_desktop.run(aid_stop.clone())>
                        "Stop"
                    </button>
                </div>
            </div>
            <button type="button" class="vulp-mon-screen"
                aria-label=format!("Watch {}'s computer", d.agent_name)
                on:click=move |_| computer_popup.open(aid_tile.clone(), aname_tile.clone(), None)>
                {move || if !img_failed.get() {
                    let src = format!("{shot_base}?v={}", tick.get());
                    view! {
                        <img class="vulp-mon-screen__img" src=src alt=alt.clone()
                            on:error=move |_| img_failed.set(true) />
                    }.into_any()
                } else {
                    view! {
                        <div class="vulp-mon-screen__fallback">
                            <div class="vulp-mon-screen__chrome">
                                <span>{format!("{}×{}", d.width, d.height)}</span>
                                <span>{d.place.clone()}</span>
                            </div>
                            <div class="vulp-mon-screen__bars">
                                <span class="vulp-mon-screen__bar is-accent"></span>
                                <span class="vulp-mon-screen__bar"></span>
                            </div>
                        </div>
                    }.into_any()
                }}
            </button>
            {(!meta.is_empty() || !d.step.is_empty()).then(|| view! {
                <div class="vulp-mon-desktop__foot">
                    <span class="vulp-mon-desktop__step">{d.step}</span>
                    <span class="swarm-ov-goal__parallel">{meta}</span>
                </div>
            })}
        </div>
    }
}

fn swarm_row(s: MonitorSwarm) -> impl IntoView {
    let (badge_label, badge_cls) = swarm_tag(&s.honest_status);
    let mut segs: Vec<&'static str> = Vec::new();
    segs.extend(std::iter::repeat_n("is-done", s.done.clamp(0, 20) as usize));
    segs.extend(std::iter::repeat_n(
        "is-working",
        s.running.clamp(0, 20) as usize,
    ));
    segs.extend(std::iter::repeat_n(
        "is-danger",
        s.failed.clamp(0, 20) as usize,
    ));
    segs.extend(std::iter::repeat_n(
        "is-pending",
        s.stopped.clamp(0, 20) as usize,
    ));
    if segs.is_empty() {
        segs.push("is-pending");
    }
    let summary = format!(
        "{} done · {} running · {} failed / {}",
        s.done, s.running, s.failed, s.total
    );
    view! {
        <a class="vulp-mon-swarm" href=s.href>
            <div class="vulp-mon-swarm__top">
                <span class="vulp-mon-swarm__title">
                    {format!("{} · {}", s.agent_name, if s.title.is_empty() { "Swarm" } else { s.title.as_str() })}
                </span>
                <span class=badge_cls>{badge_label}</span>
            </div>
            <div class="vulp-mon-swarm__meter" aria-label=summary.clone()>
                {segs.into_iter().map(|cls| view! { <span class=format!("inline-swarm-bar__fill {cls}")></span> }).collect_view()}
            </div>
            <div class="swarm-ov-goal__parallel">{summary}</div>
            {s.error.map(|err| view! { <div class="vulp-mon-swarm__err">{err}</div> })}
        </a>
    }
}
