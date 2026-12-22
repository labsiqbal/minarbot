use super::device::{device_icon, DeviceTone};
use crate::{
    agent_profile::{self, Lifecycle},
    machine_scope::{agent_on, api_on, page_on},
    mascot::{looks, Look},
    workspace_route::{valid_id, VULP_AGENT_ID},
};
use leptos::prelude::*;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

fn bool_or_int<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(match Option::<Value>::deserialize(deserializer)? {
        Some(Value::Bool(flag)) => flag,
        Some(Value::Number(num)) => num.as_i64().is_some_and(|n| n != 0),
        _ => false,
    })
}

fn u32_or_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    Ok(match Option::<Value>::deserialize(deserializer)? {
        Some(Value::Bool(flag)) => u32::from(flag),
        Some(Value::Number(num)) => num.as_u64().unwrap_or(0) as u32,
        _ => 0,
    })
}

fn string_or_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(match Option::<Value>::deserialize(deserializer)? {
        Some(Value::String(text)) => text,
        Some(Value::Number(num)) => num.to_string(),
        _ => String::new(),
    })
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct BoardResponse {
    pub agents: Vec<BoardAgent>,
    pub guide: Option<BoardAgent>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct BoardAgent {
    #[serde(deserialize_with = "string_or_null")]
    pub id: String,
    #[serde(deserialize_with = "string_or_null")]
    pub name: String,
    #[serde(deserialize_with = "string_or_null")]
    pub role: String,
    #[serde(deserialize_with = "string_or_null")]
    pub model: String,
    #[serde(alias = "providerInstance", deserialize_with = "string_or_null")]
    pub provider_name: String,
    #[serde(deserialize_with = "string_or_null")]
    pub isolation_mode: String,
    #[serde(deserialize_with = "bool_or_int")]
    pub hidden: bool,
    #[serde(deserialize_with = "bool_or_int")]
    pub builtin: bool,
    pub visibility_revision: u64,
    pub avatar_revision: u64,
    #[serde(deserialize_with = "bool_or_int")]
    pub runnable: bool,
    #[serde(deserialize_with = "string_or_null")]
    pub mood: String,
    #[serde(deserialize_with = "u32_or_bool")]
    pub needs_you: u32,
    pub active: Option<ActiveWork>,
    pub previous_tasks: Vec<PreviousTask>,
    pub next_routine: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ActiveWork {
    #[serde(deserialize_with = "string_or_null")]
    pub turn: String,
    #[serde(deserialize_with = "string_or_null")]
    pub place: String,
    #[serde(deserialize_with = "string_or_null")]
    pub href: String,
    pub started_at: Option<Value>,
    #[serde(deserialize_with = "string_or_null")]
    pub step: String,
    #[serde(deserialize_with = "string_or_null")]
    pub prev_step: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct PreviousTask {
    #[serde(deserialize_with = "string_or_null")]
    pub turn: String,
    #[serde(deserialize_with = "string_or_null")]
    pub title: String,
    #[serde(deserialize_with = "string_or_null")]
    pub place: String,
    #[serde(deserialize_with = "string_or_null")]
    pub href: String,
    pub finished_at: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mood {
    Working,
    NeedsYou,
    Done,
    Idle,
}

impl Mood {
    pub fn from_agent(agent: &BoardAgent) -> Self {
        if agent.needs_you > 0 || matches!(agent.mood.as_str(), "needs_you" | "needsYou") {
            Self::NeedsYou
        } else if matches!(agent.mood.as_str(), "working" | "running" | "queued") {
            Self::Working
        } else if matches!(agent.mood.as_str(), "done" | "finished") {
            Self::Done
        } else {
            Self::Idle
        }
    }

    pub fn card_class(self) -> &'static str {
        match self {
            Self::Working => "agent-card is-working",
            Self::NeedsYou => "agent-card is-needs-you",
            Self::Done => "agent-card is-done",
            Self::Idle => "agent-card is-idle",
        }
    }

    pub fn status_label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::NeedsYou => "Needs you",
            Self::Done => "Just finished",
            Self::Idle => "Calm · Standby",
        }
    }

    pub fn action_label(self) -> &'static str {
        match self {
            Self::Working => "Open ↗",
            Self::NeedsYou => "Reply →",
            Self::Done => "View result ↗",
            Self::Idle => "Start chat →",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct CardEntry {
    pub machine_id: Option<String>,
    pub machine_name: Option<String>,
    pub agent_access: bool,
    pub offline_status: Option<String>,
    pub agent: BoardAgent,
}

fn routine_summary(routine: Option<&Value>) -> Option<String> {
    let value = routine?;
    if let Some(text) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(format!("Next routine · {text}"));
    }
    let name = value["name"]
        .as_str()
        .or_else(|| value["title"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(format!("Next routine · {name}"))
}

fn format_place(place: &str) -> String {
    let trimmed = place.trim();
    if trimmed.is_empty() {
        return "Direct".to_owned();
    }
    if trimmed.starts_with('#')
        || trimmed.contains(char::is_whitespace)
        || trimmed.contains('/')
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "direct" | "routine" | "workflow"
        )
    {
        trimmed.to_owned()
    } else {
        format!("#{trimmed}")
    }
}

fn format_activity_place(place: &str) -> String {
    let formatted = format_place(place);
    if formatted.eq_ignore_ascii_case("direct") {
        "Direct chat".to_owned()
    } else {
        formatted
    }
}

fn isolation_tag(mode: &str) -> &'static str {
    match mode.trim().to_ascii_lowercase().as_str() {
        "sandbox" | "sandboxed" | "container" | "isolated" => "Sandboxed",
        _ => "Personal",
    }
}

fn model_tag(provider: &str, model: &str) -> Option<String> {
    let p = provider.trim();
    let m = model.trim();
    match (p.is_empty(), m.is_empty()) {
        (false, false) => Some(format!("{p} · {m}")),
        (false, true) => Some(p.to_owned()),
        (true, false) => Some(m.to_owned()),
        (true, true) => None,
    }
}

fn mascot_svg(name: &str, mood: Mood) -> impl IntoView {
    let look = Look::of(name);
    let catalog = looks();
    let shape = catalog.shapes.get(look.shape);
    let ruff = shape.map_or("", |s| s.ruff);
    let crown = shape.map_or("", |s| s.crown);
    let cut = shape.map_or("", |s| s.cut);
    let idle_eyes = shape.map_or("", |s| s.eyes);
    let fill = catalog.colors.get(look.color).map_or("#F27438", |c| c.fill);
    let body_anim = match mood {
        Mood::NeedsYou => "mascot-anim--attention",
        Mood::Working | Mood::Done | Mood::Idle => "mascot-anim--breathe",
    };
    let eyes = match mood {
        Mood::Working => view! {
            <path class="mascot-anim--scan"
                d="M27 53L42 56.5L40 59.5C35 59 30 57 27 53ZM73 53L58 56.5L60 59.5C65 59 70 57 73 53Z"
                fill="#FFFDF9" />
        }
        .into_any(),
        Mood::NeedsYou => view! {
            <g>
                <circle cx="35" cy="48" r="5.5" fill="#FFFDF9" />
                <circle cx="65" cy="48" r="5.5" fill="#FFFDF9" />
                <circle cx="35" cy="48" r="2.1" fill="#161311" />
                <circle cx="65" cy="48" r="2.1" fill="#161311" />
            </g>
        }
        .into_any(),
        Mood::Done => view! {
            <g fill="none" stroke="#FFFDF9" stroke-width="3.4" stroke-linecap="round" stroke-linejoin="round">
                <path d="M29 55Q35 49 41 55" />
                <path d="M59 55Q65 49 71 55" />
            </g>
        }
        .into_any(),
        Mood::Idle => view! {
            <path class="mascot-anim--blink" d=idle_eyes fill="#FFFDF9" />
        }
        .into_any(),
    };
    view! {
        <svg class="agent-card__crest" xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="72" height="72" aria-hidden="true">
            <circle cx="50" cy="50" r="50" fill="#161311" />
            <g class=body_anim>
                <path d=ruff fill="#F5EFE6" />
                <path d=crown fill=fill />
                {(!cut.is_empty()).then(|| view! { <path d=cut fill="#161311" /> })}
                {eyes}
            </g>
        </svg>
    }
}

pub(super) fn render_card(
    entry: CardEntry,
    lifecycle: Lifecycle,
    show_device_tag: bool,
) -> impl IntoView {
    let CardEntry {
        machine_id,
        machine_name,
        agent_access,
        offline_status,
        agent,
    } = entry;
    let scope = machine_id.as_deref();
    let is_guide = agent.builtin || agent.id.eq_ignore_ascii_case(VULP_AGENT_ID);
    let mood = Mood::from_agent(&agent);
    let chat_href = agent_on(scope, &agent.id, &agent.name);
    let direct_path = format!("/agents/{}", agent.id);
    let resolve_href = |raw: &str| {
        if raw == direct_path {
            chat_href.clone()
        } else {
            page_on(scope, raw)
        }
    };
    let avatar_src = (agent.avatar_revision > 0 && valid_id(&agent.id)).then(|| {
        api_on(
            scope,
            &format!(
                "/api/agents/{}/avatar/image?v={}",
                agent.id, agent.avatar_revision
            ),
        )
    });
    let actions = agent_access.then(|| {
        let scoped = match &machine_id {
            Some(m) => lifecycle.on_machine(m.clone()),
            None => lifecycle,
        };
        agent_profile::row_actions(
            scoped,
            agent.id.clone(),
            agent.name.clone(),
            agent.hidden,
            agent.visibility_revision,
            is_guide,
        )
    });
    let role_text = if agent.role.trim().is_empty() {
        if is_guide {
            "Chief of Staff".to_owned()
        } else {
            "Workspace specialist".to_owned()
        }
    } else {
        agent.role.clone()
    };
    let isolation = isolation_tag(&agent.isolation_mode);
    let model = model_tag(&agent.provider_name, &agent.model);
    let active = agent.active.as_ref();
    let latest_done = agent.previous_tasks.first();

    let activity_href = active
        .map(|a| a.href.trim())
        .filter(|h| !h.is_empty())
        .map(&resolve_href)
        .or_else(|| {
            (mood == Mood::Done)
                .then(|| latest_done.map(|t| t.href.trim()).filter(|h| !h.is_empty()))
                .flatten()
                .map(&resolve_href)
        })
        .unwrap_or_else(|| chat_href.clone());

    let activity_place = active
        .map(|a| a.place.trim())
        .filter(|p| !p.is_empty())
        .map(format_activity_place)
        .or_else(|| {
            (mood == Mood::Done)
                .then(|| {
                    latest_done
                        .map(|t| t.place.trim())
                        .filter(|p| !p.is_empty())
                })
                .flatten()
                .map(format_activity_place)
        })
        .unwrap_or_else(|| {
            offline_status
                .clone()
                .unwrap_or_else(|| "Direct chat".to_owned())
        });

    let step_text = active
        .map(|a| a.step.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| match mood {
            Mood::NeedsYou => "Waiting for your reply or approval".to_owned(),
            Mood::Working => "Working on active turn…".to_owned(),
            Mood::Done => latest_done
                .map(|t| t.title.trim())
                .filter(|t| !t.is_empty())
                .map_or_else(|| "Completed recent task".to_owned(), str::to_owned),
            Mood::Idle => routine_summary(agent.next_routine.as_ref())
                .unwrap_or_else(|| "Ready for a new task or direct chat".to_owned()),
        });
    let prev_step = active
        .map(|a| a.prev_step.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let previous: Vec<_> = agent
        .previous_tasks
        .iter()
        .take(3)
        .map(|task| {
            let href = if task.href.trim().is_empty() {
                chat_href.clone()
            } else {
                resolve_href(task.href.trim())
            };
            let title = if task.title.trim().is_empty() {
                "Completed task".to_owned()
            } else {
                task.title.clone()
            };
            (href, title, format_place(&task.place))
        })
        .collect();

    let name_for_face = agent.name.clone();
    let identity_label = match &machine_name {
        Some(machine) if !machine.is_empty() => format!("{} on {machine}", agent.name),
        _ => agent.name.clone(),
    };
    let device_tone = DeviceTone::for_entry(machine_id.as_deref(), machine_name.as_deref());
    let device_badge = show_device_tag.then(|| {
        machine_name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "This device".to_owned())
    });

    view! {
        <article
            class=mood.card_class()
            data-device-kind=device_tone.kind
            data-device-tone=device_tone.tone
        >
            <div class="agent-card__top">
                <div class="agent-card__top-badges">
                    <span class="agent-card__status">
                        <span class="agent-card__status-dot" aria-hidden="true"></span>
                        <span>{mood.status_label()}</span>
                    </span>
                    {device_badge.map(|device| view! {
                        <span
                            class="agent-card__device"
                            data-device-kind=device_tone.kind
                            data-device-tone=device_tone.tone
                            title=format!("On {device}")
                        >
                            {device_icon(device_tone.kind)}
                            <span>{device.clone()}</span>
                        </span>
                    })}
                </div>
                <div class="agent-card__menu">{actions}</div>
            </div>
            <a class="agent-card__identity" href=chat_href aria-label=identity_label>
                <span class="agent-card__mascot">
                    {if let Some(src) = avatar_src {
                        view! { <img class="agent-card__avatar" src=src alt="" /> }.into_any()
                    } else {
                        mascot_svg(&name_for_face, mood).into_any()
                    }}
                </span>
                <span class="agent-card__name">{agent.name}</span>
                <span class="agent-card__role">{role_text}</span>
                <span class="agent-card__tags">
                    <span class="agent-card__tag">{isolation}</span>
                    {model.map(|tag| view! { <span class="agent-card__tag agent-card__tag--model">{tag}</span> })}
                </span>
            </a>
            <a class="agent-card__activity" href=activity_href>
                <span class="agent-card__activity-head">
                    <span class="agent-card__activity-place">{activity_place}</span>
                    <span class="agent-card__activity-cta">{mood.action_label()}</span>
                </span>
                <span class="agent-card__activity-step">{step_text}</span>
                {prev_step.map(|prev| view! { <span class="agent-card__activity-prev">{prev}</span> })}
            </a>
            <div class="agent-card__history">
                <div class="agent-card__history-head"><span>"PREVIOUS 3 TASKS"</span><span>"DONE"</span></div>
                {if previous.is_empty() {
                    view! { <p class="agent-card__history-empty">"No completed tasks yet"</p> }.into_any()
                } else {
                    view! {
                        <div class="agent-card__tasks">
                            {previous.into_iter().map(|(href, title, place)| view! {
                                <a class="agent-card__task" href=href>
                                    <span class="agent-card__task-check" aria-hidden="true">"✓"</span>
                                    <span class="agent-card__task-title">{title}</span>
                                    <span class="agent-card__task-place">{place}</span>
                                </a>
                            }).collect_view()}
                        </div>
                    }.into_any()
                }}
            </div>
        </article>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_board_payload_with_bool_or_numeric_fields() -> Result<(), serde_json::Error> {
        let payload = r##"{
            "agents": [{
                "id": "00000000-0000-4000-8000-000000000011",
                "name": "Nadia",
                "role": "Landing Page Lead",
                "model": "gpt-5.4",
                "providerName": "Codex",
                "isolationMode": "sandbox",
                "hidden": false,
                "visibilityRevision": 2,
                "avatarRevision": 0,
                "runnable": 1,
                "mood": "working",
                "needsYou": true,
                "active": { "turn": "t1", "place": "general", "href": "/rooms/r1", "startedAt": 1700000000, "step": "Drafting hero" },
                "previousTasks": [{ "turn": "t0", "title": "Set up tokens", "place": "#design", "href": "/rooms/r0", "finishedAt": "2026-12-09T10:00:00Z" }]
            }],
            "guide": { "id": "00000000-0000-4000-8000-000000000005" }
        }"##;
        let parsed: BoardResponse = serde_json::from_str(payload)?;
        assert_eq!(parsed.agents.len(), 1);
        assert_eq!(Mood::from_agent(&parsed.agents[0]), Mood::NeedsYou);
        assert_eq!(isolation_tag(&parsed.agents[0].isolation_mode), "Sandboxed");
        assert_eq!(format_place("general"), "#general");
        assert_eq!(format_place("Direct"), "Direct");
        assert_eq!(format_place("Routine"), "Routine");
        assert_eq!(format_place("In direct chat"), "In direct chat");
        assert_eq!(format_place("Waiting in chat"), "Waiting in chat");
        assert_eq!(
            format_place("Finished in direct chat"),
            "Finished in direct chat"
        );
        assert_eq!(format_activity_place("Direct"), "Direct chat");
        assert_eq!(format_activity_place("In direct chat"), "In direct chat");
        assert_eq!(format_place("Direct chat"), "Direct chat");
        Ok(())
    }
}
