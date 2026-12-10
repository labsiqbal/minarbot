//! Live visual System Monitor panel for Vulp (replaces the Computer tab on Vulp).

mod topology;

use super::computer_popup::ComputerPopup;
use crate::conversation::*;
use serde::Deserialize;
use serde_json::json;
use topology::{topology_card, SelectedNode};

pub(super) const MONITOR_ICON: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 12h4l3-7 4 14 3-7h4"/></svg>"#;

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
    pub(super) failed_turns: Vec<MonitorFailedTurn>,
    pub(super) alert_count: usize,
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

fn format_idle_remaining(ms: Option<u64>, always_on: bool) -> String {
    if always_on {
        return "Always on".into();
    }
    let Some(ms) = ms else {
        return String::new();
    };
    let mins = (ms / 60_000).max(1);
    format!("Stops in ~{mins}m")
}

fn swarm_badge(status: &str) -> (&'static str, &'static str) {
    match status {
        "running" => ("Running", "is-brand"),
        "completed" => ("Completed", "is-success"),
        "partial" => ("Partial", "is-warn"),
        "failed" => ("Failed", "is-danger"),
        _ => ("Stopped", "is-idle"),
    }
}

pub(super) fn panel(
    chat: Chat,
    computer_popup: ComputerPopup,
    profile: Callback<()>,
) -> impl IntoView {
    let data = RwSignal::new(None::<Result<MonitorSnapshot, String>>);
    let selected = RwSignal::new(SelectedNode::Vulp);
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
        leptos::task::spawn_local(async move {
            let result = crate::api::read::<MonitorSnapshot>(&url).await;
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
            let active = chat.details.try_get_untracked() == Some(true)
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
        <div class="right-panel__body vulp-mon" aria-label="Vulp System Monitor">
            <div class="vulp-mon__bar">
                <span class="vulp-mon__live">
                    <span class="vulp-mon__dot is-success"></span>
                    "Live Telemetry"
                </span>
                <button type="button" class="k-btn k-btn--sm" on:click=move |_| fetch_now()
                    disabled=move || reading.get()>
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
                    <div class="vulp-mon-loading" role="status">"Loading live telemetry…"</div>
                }.into_any(),
                Some(Err(err)) => view! {
                    <div class="k-alert k-alert--danger" role="alert">
                        <span>{err}</span>
                        <button type="button" class="k-btn k-btn--sm" on:click=move |_| fetch_now()>"Retry"</button>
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
        // 1. Live workspace KPI tiles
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

        // 2. Interactive SVG Live Workspace Topology Map + Node Inspector
        {topology_card(snap_sig, selected, computer_popup, profile)}

        // 3. Mini Live Computer Preview Tiles
        <section class="vulp-mon-card" aria-label="Agent computers">
            <div class="vulp-mon-card__head">
                <h3 class="vulp-mon-card__title">"Live Agent Computers"</h3>
                <span class="vulp-mon-card__hint">
                    {format!("{}/{} active", kpi.running_desktops, kpi.max_desktops)}
                </span>
            </div>
            {if desktops.is_empty() {
                view! {
                    <div class="vulp-mon-empty">
                        <p class="vulp-mon-empty__text">"No agent desktops running right now."</p>
                        {(!enabled_agents.is_empty()).then(|| view! {
                            <div class="vulp-mon-quick-list">
                                {enabled_agents.into_iter().map(|a| {
                                    let aid = a.agent_id.clone();
                                    let aname = a.agent_name.clone();
                                    let label = format!("Open {}'s Computer", a.agent_name);
                                    view! {
                                        <button type="button" class="k-btn k-btn--sm"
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
        <section class="vulp-mon-card" aria-label="Swarm status">
            <div class="vulp-mon-card__head">
                <h3 class="vulp-mon-card__title">"Swarm Status"</h3>
                <span class="vulp-mon-card__hint">"Honest worker outcomes"</span>
            </div>
            {if swarms.is_empty() {
                view! { <p class="vulp-mon-empty__text">"No active or recent swarms."</p> }.into_any()
            } else {
                view! {
                    <div class="vulp-mon-swarms">
                        {swarms.into_iter().map(swarm_row).collect_view()}
                    </div>
                }.into_any()
            }}
        </section>

        // 5. System Health LED Strip
        <section class="vulp-mon-card" aria-label="System health">
            <div class="vulp-mon-card__head">
                <h3 class="vulp-mon-card__title">"System Health"</h3>
                <span class="vulp-mon-card__hint">
                    {if health.alert_count == 0 {
                        "All clear".to_owned()
                    } else {
                        format!("{} alert{}", health.alert_count, if health.alert_count == 1 { "" } else { "s" })
                    }}
                </span>
            </div>
            <div class="vulp-mon-leds">
                {health.providers.into_iter().map(|p| {
                    let cls = match p.status.as_str() {
                        "ready" => "vulp-mon-led is-success",
                        "error" => "vulp-mon-led is-danger",
                        _ => "vulp-mon-led is-idle",
                    };
                    view! {
                        <a class=cls href="/settings/providers" title=p.detail.clone()>
                            <span class="vulp-mon-led__dot"></span>
                            <span>{format!("{} · {}", p.name, p.detail)}</span>
                        </a>
                    }
                }).collect_view()}
                {health.machines.into_iter().map(|m| {
                    let cls = match m.status.as_str() {
                        "ready" => "vulp-mon-led is-success",
                        "error" => "vulp-mon-led is-danger",
                        _ => "vulp-mon-led is-warn",
                    };
                    view! {
                        <a class=cls href="/settings/machines" title=m.detail.clone()>
                            <span class="vulp-mon-led__dot"></span>
                            <span>{format!("{} · {}", m.name, m.detail)}</span>
                        </a>
                    }
                }).collect_view()}
            </div>
            {(!health.failed_turns.is_empty()).then(|| view! {
                <div class="vulp-mon-errors">
                    {health.failed_turns.into_iter().map(|e| view! {
                        <a class="vulp-mon-err-row" href=e.href>
                            <span class="vulp-mon-err-row__agent">{e.agent_name}</span>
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
        "You have control"
    } else {
        d.state.as_str()
    };
    let shot_base = d.screenshot_url.clone();
    let alt = format!("{}'s live desktop", d.agent_name);

    view! {
        <div class="vulp-mon-desktop">
            <div class="vulp-mon-desktop__head">
                <div class="vulp-mon-desktop__id">
                    <span class="vulp-mon__dot is-success"></span>
                    <span class="vulp-mon-desktop__name">{format!("{}'s Computer", d.agent_name)}</span>
                    <span class="vulp-mon-desktop__state">{ctrl_tag}</span>
                </div>
                <div class="vulp-mon-desktop__btns">
                    <button type="button" class="k-btn k-btn--primary k-btn--sm"
                        on:click=move |_| computer_popup.open(aid_watch.clone(), aname_watch.clone(), None)>
                        "Watch"
                    </button>
                    <button type="button" class="k-btn k-btn--sm vulp-mon-stop-btn"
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
                    <span class="vulp-mon-desktop__ttl">{meta}</span>
                </div>
            })}
        </div>
    }
}

fn swarm_row(s: MonitorSwarm) -> impl IntoView {
    let (badge_label, badge_cls) = swarm_badge(&s.honest_status);
    let mut segs: Vec<&'static str> = Vec::new();
    for _ in 0..s.done.clamp(0, 20) {
        segs.push("is-success");
    }
    for _ in 0..s.running.clamp(0, 20) {
        segs.push("is-brand");
    }
    for _ in 0..s.failed.clamp(0, 20) {
        segs.push("is-danger");
    }
    for _ in 0..s.stopped.clamp(0, 20) {
        segs.push("is-idle");
    }
    if segs.is_empty() {
        segs.push("is-idle");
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
                <span class=format!("vulp-mon-swarm__badge {badge_cls}")>{badge_label}</span>
            </div>
            <div class="vulp-mon-swarm__gauge" aria-label=summary.clone()>
                {segs.into_iter().map(|cls| view! { <span class=format!("vulp-mon-seg {cls}")></span> }).collect_view()}
            </div>
            <div class="vulp-mon-swarm__meta">{summary}</div>
            {s.error.map(|err| view! { <div class="vulp-mon-swarm__err">{err}</div> })}
        </a>
    }
}
