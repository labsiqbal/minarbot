mod change_state;

use super::*;
use crate::{api, onboarding, settings, system::kit};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use change_state::{badge_label, progress_message, resolved_outcome};
use serde_json::{json, Map};
use wasm_bindgen_futures::JsFuture;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct Handoff {
    id: String,
    kind: String,
    project: Option<String>,
    project_name: String,
    section: Option<String>,
    section_name: String,
    thread: Option<String>,
    agent: String,
    agent_name: String,
    target_turn: String,
    target_status: String,
    summary: String,
    url: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct VulpRoute {
    intent: String,
    project: String,
    project_name: String,
    section: String,
    agent: String,
    agent_name: String,
    summary: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Actions {
    changes: Vec<Change>,
    screens: Vec<String>,
    #[serde(default)]
    handoffs: Vec<Handoff>,
    #[serde(default)]
    route: Option<VulpRoute>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct ReviewedBy {
    machine: String,
    name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Change {
    id: String,
    status: String,
    change: Value,
    #[serde(default)]
    message: Option<String>,
    #[serde(default, rename = "reviewedBy")]
    reviewed_by: Option<ReviewedBy>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    status: String,
    #[serde(rename = "redirect_url")]
    redirect_url: Option<String>,
    install_request: Option<String>,
    message: Option<String>,
}

fn from() -> String {
    let location = window().location();
    format!(
        "{}{}",
        location.pathname().unwrap_or_default(),
        location.search().unwrap_or_default()
    )
}

fn screen(id: &str, origin: Option<&str>, remote_machine: Option<&str>) -> Option<AnyView> {
    let catalog: HashMap<String, Screen> =
        serde_json::from_str(include_str!("../../assets/guide-screens.json")).ok()?;
    let Screen { title, path } = catalog.get(id)?;
    let mut href = if let Some(machine) = remote_machine {
        if !matches!(
            id,
            "settings.general" | "settings.providers" | "settings.machines" | "settings.usage"
        ) {
            return None;
        }
        settings::target_url(path, &from(), machine)
    } else if path.starts_with("/settings/") {
        settings::section_url(path, &from())
    } else {
        path.clone()
    };
    if let Some(origin) = origin {
        let params = web_sys::UrlSearchParams::new().ok()?;
        params.set("pairingOrigin", origin);
        let query = params.to_string().as_string()?;
        let separator = if href.contains('?') { '&' } else { '?' };
        href.push(separator);
        href.push_str(&query);
    }
    Some(view! { <a class="k-link" href=href>"Open "{title.clone()}</a> }.into_any())
}

#[derive(Deserialize)]
struct Screen {
    title: String,
    path: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Install {
    source: String,
    #[serde(default)]
    channel: String,
    expires_at: f64,
}

async fn prepare_install(id: &str) -> Result<(Install, String), String> {
    let error = "Install command could not be created.";
    let crypto = window().crypto().map_err(|_| error)?;
    let mut bytes = [0; 32];
    crypto
        .get_random_values_with_u8_array(&mut bytes)
        .map_err(|_| error)?;
    let token = format!("bsi_{}", URL_SAFE_NO_PAD.encode(bytes));
    let digest = crypto
        .subtle()
        .digest_with_str_and_u8_array("SHA-256", token.as_bytes())
        .map_err(|_| error)?;
    let digest = JsFuture::from(digest).await.map_err(|_| error)?;
    let digest = URL_SAFE_NO_PAD.encode(js_sys::Uint8Array::new(&digest).to_vec());
    let install = api::post("/api/install/tokens", &json!({"id": id, "digest": digest})).await?;
    Ok((install, token))
}

#[derive(Deserialize)]
struct Machines {
    machines: Vec<Machine>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Machine {
    origin: String,
    status: String,
    pairing_state: String,
}

fn install_command(install: Install, token: String, target: Value) -> impl IntoView {
    let origin = target["origin"].as_str().unwrap_or_default().to_owned();
    let name = target["name"].as_str().unwrap_or_default();
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    let command = format!(
        "curl -fsSL {} | sh -s --{} --source {} --token {} --name {}{}",
        quote(&format!("{}/api/install/script", install.source)),
        if install.channel == "nightly" {
            " --channel nightly"
        } else {
            ""
        },
        quote(&install.source),
        quote(&token),
        quote(name),
        if origin.starts_with("https://") {
            format!(" --public-origin {}", quote(&origin))
        } else {
            String::new()
        },
    );
    let expired = RwSignal::new(js_sys::Date::now() >= install.expires_at);
    let online = RwSignal::new(false);
    let copied = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let origin = StoredValue::new(origin);
    let busy = RwSignal::new(false);
    let failed = RwSignal::new(false);
    let refresh = move || {
        expired.set(js_sys::Date::now() >= install.expires_at);
        if expired.get_untracked()
            || online.get_untracked()
            || busy.get_untracked()
            || document().hidden()
        {
            return;
        }
        busy.set(true);
        leptos::task::spawn_local(async move {
            let result = api::read::<Machines>("/api/machines").await;
            failed.try_set(result.is_err());
            if let Ok(result) = result {
                online.try_set(
                    origin
                        .try_with_value(|origin| {
                            result.machines.iter().any(|machine| {
                                &machine.origin == origin
                                    && machine.pairing_state == "paired"
                                    && machine.status == "online"
                            })
                        })
                        .unwrap_or(false),
                );
            }
            busy.try_set(false);
        });
    };
    refresh();
    crate::connection_ui::poll_with_backoff(
        5000,
        move || (!busy.get_untracked()).then(|| failed.get_untracked()),
        refresh,
    );
    let command = StoredValue::new(command);
    view! {
        <span role="status">{move || if online.get() { "Machine paired and online." } else if expired.get() { "Install command expired." } else { "Waiting for the machine to pair." }}</span>
        <Show when=move || !online.get() && !expired.get()>
            <label class="k-field"><span class="k-field__label">"Run on the new machine"</span>
                <textarea class="k-input k-textarea" rows="3" readonly spellcheck="false" autocomplete="off" prop:value=command.get_value()></textarea>
            </label>
            <div class="k-row-actions"><button class="k-btn k-btn--sm k-btn--secondary" type="button" on:click=move |_| {
                let text = command.get_value();
                leptos::task::spawn_local(async move {
                    if crate::clipboard::copy_text(&text).await.is_ok() {
                        copied.try_set(true); error.try_set(String::new());
                    } else {
                        error.try_set("Select the command to copy it.".into());
                    }
                });
            }>{move || if copied.get() { "Copied" } else { "Copy command" }}</button></div>
            {kit::error(error)}
        </Show>
        {screen("settings.machines", None, None)}
    }
}

fn field(key: &str, value: &Value) -> (String, String) {
    let title = match key {
        "agent" => "Agent ID".into(),
        "id" => "Routine ID".into(),
        "currentName" => "Current name".into(),
        "providerAccount" => "Provider".into(),
        "reportTo" => "Report to".into(),
        "toolBudget" => "Tool steps per task".into(),
        "backupModel" => "Fallback model".into(),
        "backupProviderInstance" => "Fallback provider".into(),
        "backupModelOptions" => "Fallback options".into(),
        "providerInstance" => "Provider".into(),
        "modelOptions" => "Model options".into(),
        "swarmEnabled" => "Subagent swarm".into(),
        "swarmProviderInstance" => "Swarm provider".into(),
        "swarmModel" => "Swarm model".into(),
        "swarmModelOptions" => "Swarm options".into(),
        "swarmMaxParallel" => "Max parallel helpers".into(),
        "confirmRuntime" => "Switch runtime".into(),
        "hostKey" => "SSH host key".into(),
        "vaultEntry" => "Vault entry".into(),
        "port" => "SSH port".into(),
        "servicePort" => "Minarbot port".into(),
        "restartRequired" => "Restart required".into(),
        "prerequisite" => "Prerequisite".into(),
        "platform" => "Platform".into(),
        "package" => "Package".into(),
        "command" => "Command".into(),
        "requiresSudo" => "Requires sudo".into(),
        "sudoPassword" => "Sudo password".into(),
        _ => key.chars().next().map_or_else(String::new, |first| {
            format!("{}{}", first.to_uppercase(), &key[first.len_utf8()..])
        }),
    };
    let value = match value {
        Value::Null => "Default".into(),
        Value::Bool(true) => "Yes".into(),
        Value::Bool(false) => "No".into(),
        Value::String(value) => match (key, value.as_str()) {
            ("runtime", "api") => "API".into(),
            ("backupModel", "") => "Clear fallback model".into(),
            (_, "") => "Default".into(),
            _ => value.clone(),
        },
        Value::Array(items) if items.iter().all(Value::is_string) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => serde_json::to_string_pretty(value).unwrap_or_default(),
    };
    (title, value)
}

fn fields(values: &Value) -> impl Iterator<Item = (&String, &Value)> {
    values.as_object().into_iter().flat_map(Map::iter)
}

fn proposal(chat: Chat, row: RwSignal<Turn>, item: Change) -> impl IntoView {
    let change = item.change;
    let key = StoredValue::new(item.id.clone());
    let path = StoredValue::new(chat.api(&format!("/api/guide/changes/{}", item.id)));
    let initial_status = StoredValue::new(item.status);
    let initial_message = StoredValue::new(item.message);
    let initial_reviewer = StoredValue::new(item.reviewed_by);
    let current_change = Memo::new(move |_| {
        row.with(|turn| {
            turn.guide
                .as_ref()
                .and_then(|guide| {
                    guide
                        .changes
                        .iter()
                        .find(|change| change.id == key.get_value())
                })
                .cloned()
        })
    });
    let current = Memo::new(move |_| {
        current_change
            .get()
            .map_or_else(|| initial_status.get_value(), |change| change.status)
    });
    let stored_message = Memo::new(move |_| {
        current_change
            .get()
            .map_or_else(|| initial_message.get_value(), |change| change.message)
    });
    let reviewed_by = Memo::new(move |_| {
        current_change
            .get()
            .map_or_else(|| initial_reviewer.get_value(), |change| change.reviewed_by)
    });
    let tool = change["tool"].as_str().unwrap_or_default();
    let title = match tool {
        "create_agent" => "Create agent",
        "update_agent" => "Update agent",
        "create_routine" => "Create routine",
        "update_routine" => "Update routine",
        "pause_routine" => "Pause routine",
        "resume_routine" => "Resume routine",
        "connect_app" => "Connect app",
        "set_connected_app_access" => "Change app access",
        "create_project" => "Create project",
        "add_project_member" => "Add project member",
        "add_project_section" => "Add project section",
        "add_guide_machine" => "Add machine",
        "install_guide_vps" => "Install on VPS",
        "configure_guide_remote_access" => "Configure remote access",
        "setup_guide_computer" => "Set up Computer",
        "install_guide_update" => "Install update",
        "repair_host_prerequisite" => "Install prerequisite",
        "propose_github_issue_report" => "File GitHub issue",
        "update_decision_settings" => "Update decision model",
        "update_background_model" => "Update background model",
        "set_provider_enabled" => "Toggle provider",
        "update_device_pairing_policy" => "Update remote sign-in pairing",
        "propose_batch_changes" => "Apply setup batch",
        _ => "Proposed change",
    };
    let fields = fields(&change["target"])
        .map(|(key, value)| {
            field(
                if key == "name" && tool != "add_guide_machine" {
                    "currentName"
                } else {
                    key
                },
                value,
            )
        })
        .chain(
            fields(&change["settings"])
                .filter(|(key, _)| *key != "vaultRevision")
                .map(|(key, value)| field(key, value)),
        )
        .collect::<Vec<_>>();
    let target = StoredValue::new(change["target"].clone());
    let package = StoredValue::new(
        change["settings"]["package"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    );
    let tool = StoredValue::new(tool.to_owned());
    let change = StoredValue::new(change);
    let refresh = use_context::<crate::shell::DirectoryRefresh>();
    let heading = NodeRef::<leptos::html::H3>::new();
    let pending_action = RwSignal::new(None::<&'static str>);
    let busy = move || pending_action.get().is_some();
    let status = RwSignal::new(None::<String>);
    let shown = move || status.get().unwrap_or_else(|| current.get());
    let is_applying = move || pending_action.get() == Some("apply") || shown() == "applying";
    let error = RwSignal::new(String::new());
    let notice = RwSignal::new(None::<String>);
    let link = RwSignal::new(None::<String>);
    let command = RwSignal::new(None::<(Install, String)>);
    Effect::new(move |_| {
        if current.get() == "applied" && status.get_untracked().is_none() {
            error.set(String::new());
            if let Some(refresh) = refresh {
                refresh.0.try_run(());
            }
        }
    });
    let review_access = remote_review::access(chat);
    let can_review = Memo::new(move |_| {
        review_access.with(|access| tool.with_value(|name| access.can_review_guide_change(name)))
    });
    let blocked_hint = Memo::new(move |_| {
        review_access.with(|access| tool.with_value(|name| access.guide_change_hint(name)))
    });
    let blocked =
        move || !can_review.get() || chat.config.with_value(|config| config.archived) || busy();
    let review = move |action: &'static str| {
        if untrack(blocked) || untrack(shown) != "pending" {
            return;
        }
        pending_action.set(Some(action));
        error.set(String::new());
        let endpoint = path.get_value();
        let body = json!({"action": action, "change": change.get_value()});
        leptos::task::spawn_local(async move {
            match api::post::<Receipt>(&endpoint, &body).await {
                Ok(receipt) => {
                    if receipt.status == "applied" {
                        if let Some(refresh) = refresh {
                            refresh.0.try_run(());
                        }
                    }
                    error.try_set(String::new());
                    status.try_set(Some(receipt.status));
                    notice.try_set(receipt.message);
                    link.try_set(receipt.redirect_url.filter(|url| {
                        web_sys::Url::new(url).is_ok_and(|url| url.protocol() == "https:")
                    }));
                    if let Some(id) = receipt.install_request {
                        match prepare_install(&id).await {
                            Ok(install) => {
                                command.try_set(Some(install));
                            }
                            Err(message) => {
                                error.try_set(message);
                            }
                        }
                    }
                    if let Some(heading) = heading.try_get_untracked().flatten() {
                        let _ = heading.focus();
                    }
                }
                Err(message) => {
                    error.try_set(message);
                }
            }
            pending_action.try_set(None);
        });
    };
    let outcome = Memo::new(move |_| {
        let state = shown();
        let local_notice = notice.get();
        let local_error = error.get();
        let stored = stored_message.get();
        resolved_outcome(
            &state,
            local_notice.as_deref(),
            &local_error,
            stored.as_deref(),
        )
    });
    let heading_id = format!("guide-change-{}", key.get_value());
    view! {
        <article class="k-card guide-change" aria-labelledby=heading_id.clone()>
            <header class="guide-change__header">
                <h3 id=heading_id.clone() tabindex="-1" node_ref=heading>{title}</h3>
                <span role="status"><span class="k-badge"
                    class:is-brand=is_applying
                    class:is-warn=move || !is_applying() && matches!(shown().as_str(), "pending" | "unknown")
                    class:is-success=move || !is_applying() && shown() == "applied"
                    class:is-error=move || !is_applying() && shown() == "failed"
                    class:is-neutral=move || !is_applying() && !matches!(shown().as_str(), "pending" | "applied" | "failed" | "unknown")>
                    {move || badge_label(&tool.get_value(), &shown(), is_applying())}
                </span></span>
            </header>
            {(!fields.is_empty()).then(|| view! { <dl class="guide-change__fields">{fields.into_iter().map(|(key, value)| view! { <div><dt>{key}</dt><dd>{value}</dd></div> }).collect_view()}</dl> })}
            <Show when=is_applying>
                <div class="guide-change__progress" role="status">
                    <span class="guide-change__pulse" aria-hidden="true"></span>
                    <span>{move || progress_message(&tool.get_value(), &package.get_value())}</span>
                </div>
            </Show>
            {move || outcome.get().1.map(|message| view! { <kit::Alert tone="error">{message}</kit::Alert> })}
            {move || outcome.get().0.map(|message| view! { <p class="guide-change__outcome" role="status">{message}</p> })}
            {move || (shown() != "pending").then(|| reviewed_by.get()).flatten().map(|by| view! {
                <p class="k-field__hint">{format!("Reviewed from {}", by.name)}</p>
            })}
            <Show when=move || shown() == "applied">
                {move || if let Some((install, token)) = command.get() {
                    install_command(install, token, target.get_value()).into_any()
                } else {
                    let access = review_access.get();
                    if access.is_local() {
                        match tool.get_value().as_str() {
                            "add_guide_machine" | "install_guide_vps" => screen("settings.machines", None, None),
                            "configure_guide_remote_access" => target.with_value(|target| screen("settings.devices", target["origin"].as_str(), None)),
                            "setup_guide_computer" => screen("settings.computer", None, None),
                            "install_guide_update" => screen("settings.updates", None, None),
                            _ => None,
                        }.into_any()
                    } else if let Some(machine_id) = access.remote_owner_id() {
                        match tool.get_value().as_str() {
                            "install_guide_vps" => screen("settings.machines", None, Some(machine_id)),
                            _ => None,
                        }.into_any()
                    } else {
                        ().into_any()
                    }
                }}
            </Show>
            {move || link.get().map(|href| {
                let link_text = if tool.get_value() == "propose_github_issue_report" {
                    "Open GitHub issue"
                } else {
                    "Finish app sign-in"
                };
                view! { <a class="k-link" href=href target="_blank" rel="noopener noreferrer">{link_text}</a> }
            })}
            <Show when=move || !can_review.get() && shown() == "pending">
                {move || blocked_hint.get().map(|hint| view! { <p class="k-field__hint">{hint}</p> })}
            </Show>
            <Show when=move || can_review.get() && shown() == "pending" && !is_applying()>
                <footer class="k-row-actions">
                    <kit::Button label=kit::text("Cancel") disabled=Signal::derive(blocked) on_click=move || review("cancel") />
                    <kit::Button label=kit::text("Apply") variant="primary" disabled=Signal::derive(blocked) on_click=move || review("apply") />
                </footer>
            </Show>
        </article>
    }
}

impl Actions {
    pub(super) fn is_empty(&self) -> bool {
        self.changes.is_empty()
            && self.screens.is_empty()
            && self.handoffs.is_empty()
            && self
                .route
                .as_ref()
                .is_none_or(|route| route.summary.is_empty())
    }
}

fn handoff_card(chat: Chat, handoff: Handoff) -> impl IntoView {
    let href = chat.page(&handoff.url);
    let can_open = !href.is_empty() && (chat.machine().is_none() || href != handoff.url);
    let kind_label = match handoff.kind.as_str() {
        "project_section" => "Project section",
        "project_thread" => "Project thread",
        _ => "Agent thread",
    };
    let status_label = match handoff.target_status.as_str() {
        "running" => "Working",
        "waiting" => "Needs you",
        "done" => "Done",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        _ => "Queued",
    };
    let warn = matches!(handoff.target_status.as_str(), "waiting" | "failed");
    let target_title = match (
        handoff.project_name.is_empty(),
        handoff.section_name.is_empty(),
        handoff.agent_name.is_empty(),
    ) {
        (false, false, false) => format!(
            "{} / #{} → {}",
            handoff.project_name, handoff.section_name, handoff.agent_name
        ),
        (false, false, true) => format!("{} / #{}", handoff.project_name, handoff.section_name),
        (false, true, false) => format!("{} · {}", handoff.project_name, handoff.agent_name),
        (_, _, false) => handoff.agent_name.clone(),
        _ => kind_label.to_owned(),
    };
    let open_label = if handoff.project.is_some() {
        "Open in Project →"
    } else {
        "Open thread →"
    };
    view! {
        <article class="k-card vulp-handoff">
            <header class="vulp-handoff__head">
                <div class="vulp-handoff__title">
                    <span class="k-badge is-neutral">{kind_label}</span>
                    <strong>{target_title}</strong>
                </div>
                <span class="k-badge" class:is-warn=warn class:is-neutral=!warn>{status_label}</span>
            </header>
            {(!handoff.summary.is_empty()).then(|| view! {
                <p class="vulp-handoff__summary">{handoff.summary}</p>
            })}
            {can_open.then(|| view! {
                <footer class="vulp-handoff__foot">
                    <a class="k-link" href=href>{open_label}</a>
                </footer>
            })}
        </article>
    }
}

pub(super) fn actions(chat: Chat, row: RwSignal<Turn>) -> impl IntoView {
    let changes = Memo::new(move |_| {
        row.with(|turn| {
            turn.guide
                .as_ref()
                .map(|guide| guide.changes.clone())
                .unwrap_or_default()
        })
    });
    let handoffs = Memo::new(move |_| {
        row.with(|turn| {
            turn.guide
                .as_ref()
                .map(|guide| guide.handoffs.clone())
                .unwrap_or_default()
        })
    });
    let route = Memo::new(move |_| {
        row.with(|turn| {
            turn.guide
                .as_ref()
                .and_then(|guide| guide.route.clone())
                .filter(|route| !route.summary.is_empty())
        })
    });
    let screens = Memo::new(move |_| {
        row.with(|turn| {
            turn.guide
                .as_ref()
                .map(|guide| guide.screens.clone())
                .unwrap_or_default()
        })
    });
    let screen_access = remote_review::access(chat);
    view! {
        {move || route.get().map(|route| view! {
            <div class="vulp-route-note" role="status">
                <span class="vulp-route-note__dot" aria-hidden="true"></span>
                <span class="vulp-route-note__tag">"Routed"</span>
                <span class="vulp-route-note__sep" aria-hidden="true">"·"</span>
                <span class="vulp-route-note__summary">{route.summary}</span>
            </div>
        })}
        <For each=move || handoffs.get() key=|handoff| handoff.id.clone()
            children=move |handoff| handoff_card(chat, handoff) />
        <For each=move || changes.get().into_iter().filter(|change| protocol::id(&change.id)) key=|change| change.id.clone()
            children=move |change| proposal(chat, row, change) />
        <div class="k-row-actions guide-screen-links" hidden=move || screens.with(Vec::is_empty)>
            {move || {
                let access = screen_access.get();
                if access.is_local() {
                    Some(screens.get().into_iter().filter_map(|id| screen(&id, None, None)).collect_view())
                } else {
                    access.remote_owner_id().map(|machine_id| {
                        screens.get().into_iter().filter_map(|id| screen(&id, None, Some(machine_id))).collect_view()
                    })
                }
            }}
        </div>
    }
}

pub(super) fn connection(
    agent: Agent,
    opened: RwSignal<bool>,
    update: impl Fn(Agent) + Copy + Send + 'static,
) -> impl IntoView {
    let agent = RwSignal::new(agent);
    let refresh = use_context::<crate::shell::DirectoryRefresh>();
    let chevron = kit::icons().down;
    let options = RwSignal::new(Vec::<onboarding::Connection>::new());
    let pending = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let saving = RwSignal::new(String::new());
    let selected = RwSignal::new(String::new());
    let load = move || {
        if pending.get_untracked() {
            return;
        }
        pending.set(true);
        error.set(String::new());
        leptos::task::spawn_local(async move {
            match onboarding::connections().await {
                Ok((items, automatic)) => {
                    let Some(current) = agent.try_get_untracked() else {
                        return;
                    };
                    let choice = items
                        .iter()
                        .find(|choice| {
                            choice.value.strip_prefix("instance:")
                                == current.provider_instance.as_deref()
                        })
                        .map(|choice| choice.value.clone())
                        .or(automatic)
                        .unwrap_or_default();
                    selected.try_set(choice);
                    options.try_set(items);
                }
                Err(_) => {
                    error.try_set("Could not load all AI connections.".into());
                }
            }
            pending.try_set(false);
        });
    };
    Effect::new(move |_| {
        if opened.get() {
            untrack(load);
        }
    });
    let save = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let Some(choice) = options.with_untracked(|options| {
            options
                .iter()
                .find(|option| option.value == selected.get_untracked())
                .cloned()
        }) else {
            return;
        };
        busy.set(true);
        saving.set(String::new());
        let current = agent.get_untracked();
        leptos::task::spawn_local(async move {
            match api::command::<Agent>(
                &format!("/api/agents/{}/edit", current.id),
                json!({
                    "revision": current.revision,
                    "providerInstance": choice.value.strip_prefix("instance:").unwrap_or(""),
                    "model": choice.model,
                }),
            )
            .await
            {
                Ok(next) => {
                    agent.try_set(next.clone());
                    opened.try_set(false);
                    update(next);
                    if let Some(refresh) = refresh {
                        refresh.0.try_run(());
                    }
                }
                Err(message) => {
                    saving.try_set(message);
                }
            }
            busy.try_set(false);
        });
    };
    view! {
        <kit::Dialog id="guide-connection" title=Signal::derive(move || format!("AI connection for {}", agent.with(|agent| agent.name.clone())))
            open=opened on_close=move || opened.set(false) locked=busy
            footer=kit::content(move || view! { <button type="submit" form="guide-connection-form" class="k-btn k-btn--md k-btn--primary"
                disabled=move || busy.get() || pending.get() || selected.with(String::is_empty)>"Use connection"</button> })>
            <form class="k-stack" id="guide-connection-form" on:submit=save>
                <Show when=move || !options.with(Vec::is_empty)>
                    <label class="k-field"><span class="k-field__label">"Run with"</span>
                        <span class="connection-select">
                            <select class="k-input k-select" disabled=busy on:change=move |event| selected.set(event_target_value(&event))>
                                {move || options.get().into_iter().map(|choice| {
                                    let value = choice.value.clone();
                                    view! { <option prop:selected=move || selected.with(|selected| selected == &value) value=choice.value>{choice.label}</option> }
                                }).collect_view()}
                            </select>
                            <span class="k-select__chev">{kit::icon(chevron.clone())}</span>
                        </span>
                    </label>
                </Show>
                <p role="status" hidden=move || !options.with(Vec::is_empty)>{move || if pending.get() { "Checking AI connections…" } else { "No AI connection available." }}</p>
                <Show when=move || !error.with(String::is_empty)><kit::Alert tone="error" actions=kit::content(move || view! {
                    <kit::Button label=kit::text("Retry") on_click=load />
                })>{error}</kit::Alert></Show>
                <Show when=move || !saving.with(String::is_empty)><kit::Alert tone="error">{saving}</kit::Alert></Show>
                <div class="k-row-actions">
                    <a class="k-btn k-btn--md k-btn--secondary" href=settings::section_url("/settings/providers", &from())>"Providers"</a>
                </div>
            </form>
        </kit::Dialog>
    }
}
