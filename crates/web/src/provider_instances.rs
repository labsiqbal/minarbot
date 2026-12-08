mod openai_ui;
use crate::provider_icons::ProviderMark;
use crate::provider_sign_in::{SignIn, Target};
use crate::{api, connection_ui::*};
use leptos::{prelude::*, task::spawn_local};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const PATH: &str = "/api/provider-instances";

#[derive(Clone, Deserialize, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
struct ModelOption {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    values: Vec<String>,
}

#[derive(Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
struct Model {
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    options: Vec<ModelOption>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
struct Environment {
    #[serde(skip)]
    row_id: u64,
    #[serde(skip)]
    is_redacted_on_server: bool,
    name: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    secret: bool,
    #[serde(default)]
    value_redacted: bool,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Auth {
    status: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

impl Default for Auth {
    fn default() -> Self {
        Self {
            status: "unknown".into(),
            method: None,
            reason: None,
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
struct Instance {
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    installed: bool,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    status: String,
    #[serde(default)]
    auth: Auth,
    #[serde(default)]
    models: Vec<Model>,
    #[serde(default)]
    binary_path: String,
    #[serde(default)]
    home_path: String,
    #[serde(default)]
    shadow_home_path: String,
    #[serde(default)]
    launch_args: Vec<String>,
    #[serde(default)]
    environment: Vec<Environment>,
    #[serde(default)]
    revision: u64,
}

#[derive(Clone, Deserialize, PartialEq, Default)]
struct Envelope {
    providers: Vec<Instance>,
}

#[derive(Clone, Deserialize, Default, PartialEq)]
struct MachineEnvironment {
    #[serde(default)]
    name: String,
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "codex" => "Codex",
        "claude" => "Claude",
        "antigravity" => "Antigravity",
        "openai-compatible" => "OpenAI-Compatible",
        _ => "Provider",
    }
}

fn sign_in_label(kind: &str) -> &'static str {
    match kind {
        "codex" => "Continue with ChatGPT",
        "claude" => "Sign in with Claude",
        "openai-compatible" => "Save provider",
        _ => "Sign in with Google",
    }
}

fn ready(provider: &Instance) -> bool {
    provider.enabled && provider.installed && provider.auth.status == "authenticated"
}

fn status_line(provider: &Instance) -> String {
    if !provider.enabled {
        return "Disabled".into();
    }
    if !provider.installed {
        return "Not installed".into();
    }
    if provider.auth.status == "authenticated" {
        return format!(
            "Authenticated · {}",
            provider
                .auth
                .method
                .clone()
                .unwrap_or_else(|| kind_label(&provider.kind).into())
        );
    }
    if provider.kind == "antigravity" {
        return if provider.auth.status == "unauthenticated" {
            "Installed · Not signed in".into()
        } else {
            "Installed · Sign-in status unknown".into()
        };
    }
    format!(
        "Not authenticated · {}",
        provider
            .auth
            .reason
            .clone()
            .unwrap_or_else(|| "Sign in required".into())
    )
}

fn slug(value: &str) -> String {
    let mut result = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            result.push(ch.to_ascii_lowercase());
        } else if !result.ends_with('-') {
            result.push('-');
        }
    }
    let result = result.trim_matches('-');
    if result.is_empty() {
        "provider-instance".into()
    } else {
        result.chars().take(64).collect()
    }
}

pub fn panel() -> impl IntoView {
    setup_panel(None)
}

pub(crate) fn setup_panel(next: Option<Callback<String>>) -> impl IntoView {
    let providers = query::<Envelope>(|| PATH.into());
    // Agent CLIs installed here that have no instance yet.
    let detected = query::<Envelope>(|| format!("{PATH}/detected"));
    let reload = UiAction::new(move |()| {
        providers.reload.run(());
        detected.reload.run(());
    });
    let selected = RwSignal::new(None::<String>);
    let adding = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let checked = RwSignal::new("Checked just now".to_owned());
    // Lives with the panel: a reload after Save rebuilds the detail view.
    let saved = RwSignal::new(String::new());

    Effect::new(move |_| {
        if let Some(id) = providers.data.with(|data| {
            data.as_ref()
                .filter(|data| {
                    !data.providers.iter().any(|provider| {
                        selected.with_untracked(|id| id.as_deref() == Some(&provider.id))
                    })
                })
                .and_then(|data| {
                    data.providers
                        .iter()
                        .find(|provider| ready(provider))
                        .or_else(|| data.providers.first())
                        .map(|provider| provider.id.clone())
                })
        }) {
            selected.set(Some(id));
        }
    });
    let checking = RwSignal::new(false);
    Effect::new(move |_| {
        if checking.get() && !providers.busy.get() && !detected.busy.get() {
            checking.set(false);
            checked.set("Checked just now".into());
        }
    });
    let refresh = UiAction::new(move |()| {
        checked.set("Checking now…".into());
        reload.run(());
        checking.set(true);
    });
    let current = move || {
        providers.data.with(|data| {
            data.as_ref().and_then(|data| {
                selected
                    .get()
                    .as_deref()
                    .and_then(|id| data.providers.iter().find(|provider| provider.id == id))
                    .cloned()
                    .or_else(|| data.providers.first().cloned())
            })
        })
    };
    let close_add = UiAction::new(move |()| adding.set(false));
    let adding_detected = RwSignal::new(String::new());
    let add_detected = move |provider: Instance| {
        if !adding_detected.get_untracked().is_empty() {
            return;
        }
        adding_detected.set(provider.id.clone());
        error.set(String::new());
        let body = json!({"instanceId":provider.id,"kind":provider.kind,"displayName":provider.display_name,"enabled":true});
        spawn_local(async move {
            match api::command::<Instance>(PATH, body).await {
                Ok(created) => {
                    saved.set(String::new());
                    selected.set(Some(created.id));
                }
                Err(message) => error.set(message),
            }
            adding_detected.set(String::new());
            reload.run(());
        });
    };
    let signing = RwSignal::new(None::<Target>);
    let sign_in = Callback::new(move |target: Target| {
        adding.set(false);
        selected.set(Some(target.id.clone()));
        signing.set(Some(target));
    });
    let is_settings_page = next.is_none();
    view! {
        <div class="k-page bs-root provider-instances-page">
            <Header title="Providers" actions=Box::new(move || view! {
                <span class="provider-check-status" role="status"><Icon name="refresh" />{checked}</span>
                <Button label="Add provider" variant="primary" icon="plus" click=UiAction::new(move |()| adding.set(true)) />
                <Button label="Refresh providers" aria="Refresh providers" icon="refresh" click=refresh busy=providers.busy />
            }.into_any()) />
            <ErrorNotice error=error.into() />
            <ErrorNotice error=providers.error.into() retry=providers.reload />
            <Show when=move || providers.data.with(Option::is_none) && providers.error.with(String::is_empty)>
                <Loading label="Loading providers…" />
            </Show>
            <Show when=move || providers.data.with(Option::is_some)>
                <div class="provider-instances-layout">
                    <nav class="k-card provider-instances-list" aria-label="Providers">
                        <For each=move || providers.data.with(|data| data.clone().unwrap_or_default().providers)
                            key=|provider| (provider.id.clone(), provider.revision, status_line(provider))
                            children=move |provider| {
                                let id = provider.id.clone();
                                let active_id = id.clone();
                                let active = move || selected.with(|value| value.as_deref() == Some(active_id.as_str()));
                                let active_for_button = active.clone();
                                let toggle_id = id.clone();
                                let toggle_provider = provider.clone();
                                view! {
                                    <div class="provider-instance-row" class:is-active=active>
                                        <button type="button" class="provider-instance-row__select" aria-label=format!("Select {}", provider.display_name) aria-current=move || active_for_button().then_some("true")
                                            on:click=move |_| { saved.set(String::new()); selected.set(Some(id.clone())); }>
                                            <span class="provider-instance-row__icon"><ProviderMark kind=provider.kind.clone() /></span>
                                            <span class="provider-instance-row__main">
                                                <strong>{provider.display_name.clone()}</strong>
                                                <small>{provider.version.clone().unwrap_or_else(|| kind_label(&provider.kind).into())}</small>
                                                <small>{status_line(&provider)}</small>
                                            </span>
                                        </button>
                                        <Switch label=format!("Enable {}", provider.display_name) checked=Signal::stored(provider.enabled)
                                            disabled=providers.busy change=Callback::new(move |enabled| {
                                                let body = json!({"instanceId":toggle_id,"revision":toggle_provider.revision,"enabled":enabled});
                                                let reload = providers.reload;
                                                let error = error;
                                                let id = toggle_provider.id.clone();
                                                spawn_local(async move { if let Err(message) = api::command::<Value>(&format!("{PATH}/{id}/update"), body).await { error.set(message); } reload.run(()); });
                                            }) />
                                    </div>
                                }
                            } />
                        <Show when=move || detected.data.with(|data| data.as_ref().is_some_and(|data| !data.providers.is_empty()))>
                            <div class="provider-instances-group" role="group" aria-label="On this machine">
                                <h3>"On this machine"</h3>
                                <For each=move || detected.data.with(|data| data.clone().unwrap_or_default().providers)
                                    key=|provider| (provider.id.clone(), status_line(provider))
                                    children=move |provider| {
                                        let id = provider.id.clone();
                                        let row = provider.clone();
                                        view! {
                                            <div class="provider-instance-row is-detected">
                                                <span class="provider-instance-row__select">
                                                    <span class="provider-instance-row__icon"><ProviderMark kind=provider.kind.clone() /></span>
                                                    <span class="provider-instance-row__main">
                                                        <strong>{provider.display_name.clone()}</strong>
                                                        <small>{if matches!(provider.kind.as_str(), "codex" | "claude" | "antigravity") && provider.auth.status != "authenticated" { "Installed · Not signed in" } else { "Installed" }}</small>
                                                    </span>
                                                </span>
                                                <Button label="Add" aria=format!("Add {}", provider.display_name) size="sm"
                                                    busy=Signal::derive(move || adding_detected.with(|value| value == &id))
                                                    disabled=Signal::derive(move || !adding_detected.with(String::is_empty))
                                                    click=UiAction::new(move |()| add_detected(row.clone())) />
                                            </div>
                                        }
                                    } />
                            </div>
                        </Show>
                    </nav>
                    <Show when=move || current().is_some() fallback=|| view! { <Empty title="Choose a provider" icon="server" /> }>
                        {move || current().map(|provider| detail(provider, reload, error, saved, sign_in))}
                    </Show>
                </div>
                <Show when=move || is_settings_page>
                    <openai_ui::BackgroundModelCard providers=Signal::derive(move || providers.data.with(|d| d.clone().unwrap_or_default().providers)) />
                </Show>
            </Show>
            <Show when=move || adding.get()>
                <AddProvider close=close_add reload=reload saved=move |id| { selected.set(Some(id)); reload.run(()); adding.set(false); } sign_in=sign_in />
            </Show>
            {move || signing.get().map(|target| view! {
                <SignIn target close=UiAction::new(move |()| { signing.set(None); reload.run(()); })
                    signed_in=UiAction::new(move |()| { signing.set(None); saved.set("Signed in".into()); reload.run(()); }) />
            })}
            {next.map(|next| view! {
                <footer class="first-run__actions">
                    <Button label="Continue" variant="primary" disabled=move || providers.busy.get() || !current().is_some_and(|provider| ready(&provider))
                        click=UiAction::new(move |()| {
                            if let Some(provider) = current().filter(ready) { next.run(provider.id); }
                        }) />
                </footer>
            })}
        </div>
    }
}

fn detail(
    provider: Instance,
    reload: UiAction,
    error: RwSignal<String>,
    saved: RwSignal<String>,
    open_sign_in: Callback<Target>,
) -> AnyView {
    let name = RwSignal::new(provider.display_name.clone());
    let binary = RwSignal::new(provider.binary_path.clone());
    let home = RwSignal::new(provider.home_path.clone());
    let shadow = RwSignal::new(provider.shadow_home_path.clone());
    let args = RwSignal::new(provider.launch_args.join("\n"));
    let initial_env = provider
        .environment
        .iter()
        .enumerate()
        .map(|(i, row)| Environment {
            row_id: i as u64 + 1,
            is_redacted_on_server: row.value_redacted,
            ..row.clone()
        })
        .collect::<Vec<_>>();
    let next_env_id = RwSignal::new(initial_env.len() as u64 + 1);
    let environment = RwSignal::new(initial_env);
    let busy = RwSignal::new(false);
    let confirm_open = RwSignal::new(false);
    let save_id = provider.id.clone();
    let provider_id = provider.id.clone();
    let provider_kind = provider.kind.clone();
    let provider_kind_view = provider.kind.clone();
    let provider_revision = provider.revision;
    let provider_enabled = provider.enabled;
    let display_name = provider.display_name.clone();
    let version = provider.version.clone();
    let shadow_path = provider.shadow_home_path.clone();
    let is_ready = ready(&provider);
    let save = UiAction::new(move |()| {
        if busy.get_untracked() {
            return;
        }
        if provider_kind == openai_ui::KIND {
            let base = environment.with_untracked(|rows| {
                rows.iter()
                    .find(|row| row.name == openai_ui::ENV_BASE_URL)
                    .map(|row| row.value.clone())
                    .unwrap_or_default()
            });
            if let Err(message) = openai_ui::validate_base_url(&base) {
                error.set(message.into());
                return;
            }
        }
        error.set(String::new());
        busy.set(true);
        let body = json!({
            "instanceId": save_id.clone(),
            "revision": provider_revision,
            "kind": provider_kind.clone(),
            "displayName": name.get_untracked().trim(),
            "enabled": provider_enabled,
            "binaryPath": binary.get_untracked().trim(),
            "homePath": home.get_untracked().trim(),
            "shadowHomePath": shadow.get_untracked().trim(),
            "launchArgs": args.get_untracked().lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>(),
            "environment": environment.get_untracked(),
        });
        let reload = reload;
        let error = error;
        let request_id = save_id.clone();
        spawn_local(async move {
            match api::command::<Instance>(&format!("{PATH}/{request_id}/update"), body).await {
                Ok(_) => {
                    saved.set("Saved".into());
                    reload.run(());
                }
                Err(message) => error.set(message),
            }
            busy.set(false);
        });
    });
    let sign_in_target = Target {
        id: provider_id.clone(),
        kind: provider.kind.clone(),
        name: provider.display_name.clone(),
    };
    let sign_in = UiAction::new(move |()| open_sign_in.run(sign_in_target.clone()));
    let refresh_id = provider_id.clone();
    let refresh = UiAction::new(move |()| {
        busy.set(true);
        let id = refresh_id.clone();
        let reload = reload;
        let error = error;
        spawn_local(async move {
            let result =
                api::command::<Value>(&format!("{PATH}/{id}/refresh"), json!({"instanceId":id}))
                    .await;
            if let Err(message) = result {
                error.set(message);
            } else {
                saved.set("Checked just now".into());
                reload.run(());
            }
            busy.set(false);
        });
    });
    let delete_id = provider_id.clone();
    let delete_request = UiAction::new(move |()| {
        let id = delete_id.clone();
        let reload = reload;
        let error = error;
        confirm_open.set(false);
        spawn_local(async move {
            let request_id = id;
            match api::command::<Value>(
                &format!("{PATH}/{request_id}/delete"),
                json!({"instanceId":request_id,"revision":provider_revision}),
            )
            .await
            {
                Ok(_) => reload.run(()),
                Err(message) => error.set(message),
            }
        });
    });
    let delete = UiAction::new(move |()| confirm_open.set(true));
    let auth_reason = provider.auth.reason.clone().unwrap_or_default();
    let status = if !auth_reason.is_empty()
        && provider.enabled
        && provider.installed
        && provider.auth.status != "authenticated"
        && provider.kind != "antigravity"
    {
        "Not authenticated".into()
    } else {
        status_line(&provider)
    };
    let show_reason = !auth_reason.is_empty() && !status.contains(&auth_reason);
    let is_openai = provider.kind == openai_ui::KIND;
    let test_conn = openai_ui::test_action(provider_id.clone(), busy, error, saved);
    let can_sign_in = !is_openai
        && (provider.kind != "antigravity"
            || !provider
                .environment
                .iter()
                .any(|entry| entry.name == "GEMINI_API_KEY"));
    let sign_in_label = if provider.kind == "antigravity" {
        "Sign in with Google"
    } else {
        "Sign in"
    };
    view! {
        <section class="k-card provider-instance-detail" aria-label="Provider details">
            <div class="provider-instance-detail__head">
                <div class="provider-instance-title"><span class="provider-instance-detail__icon"><ProviderMark kind=provider_kind_view.clone() /></span><div><h2>{display_name.clone()}</h2><p>{kind_label(&provider_kind_view)}{version.clone().map(|version| format!(" · v{version}"))}</p></div></div>
                <Badge success=provider_enabled>{if provider_enabled { "Enabled" } else { "Disabled" }}</Badge>
            </div>
            <Section title="Status" actions=Box::new(move || view! { <div class="provider-detail-actions"><Button label="Re-check" icon="refresh" busy=busy click=refresh />{is_openai.then(|| view! { <Button label="Test connection" icon="server" busy=busy click=test_conn /> })}{can_sign_in.then(|| view! { <Button label=sign_in_label icon="key" busy=busy click=sign_in /> })}</div> }.into_any())>
                <div class="provider-status-card"><span class="provider-status-dot" class:is-ready=is_ready></span><div><strong>{status}</strong>{show_reason.then(|| view! { <p>{auth_reason.clone()}</p> })}</div></div>
            </Section>
            <form class="provider-detail-form" on:submit=move |event| { event.prevent_default(); save.run(()); }>
                <Section title="Configuration">
                    <label class="provider-field"><span>Display name</span><input class="k-input" name="displayName" prop:value=name on:input=move |event| name.set(event_target_value(&event)) /></label>
                </Section>
                {if is_openai {
                    view! { <openai_ui::EndpointSection environment=environment next_env_id=next_env_id /> }.into_any()
                } else {
                    view! {
                        <Section title="Runtime">
                            <label class="provider-field"><span>Binary path</span><input class="k-input" name="binaryPath" prop:value=binary on:input=move |event| binary.set(event_target_value(&event)) /></label>
                            <label class="provider-field"><span>{if provider_kind_view == "codex" { "CODEX_HOME path" } else { "Config directory" }}</span><input class="k-input" name="homePath" prop:value=home on:input=move |event| home.set(event_target_value(&event)) /></label>
                            {(!shadow_path.is_empty() || provider_kind_view == "codex").then(|| view! { <label class="provider-field"><span>Shadow home path</span><input class="k-input" name="shadowHomePath" prop:value=shadow on:input=move |event| shadow.set(event_target_value(&event)) /></label> })}
                            <label class="provider-field"><span>Launch arguments</span><textarea class="k-input k-textarea provider-args" name="launchArgs" prop:value=args on:input=move |event| args.set(event_target_value(&event)) placeholder="One argument per line"></textarea></label>
                        </Section>
                    }.into_any()
                }}
                <Section title="Environment" actions=Box::new(move || view! { <Button label="Add variable" icon="plus" click=UiAction::new(move |()| { let id = next_env_id.get_untracked(); next_env_id.set(id + 1); environment.update(|rows| rows.push(Environment { row_id: id, name: format!("VARIABLE_{}", rows.len() + 1), ..Environment::default() })); }) /> }.into_any())>
                    <div class="provider-environment-list">
                        <For each=move || environment.get() key=|row| row.row_id children=move |initial| {
                            let id = initial.row_id;
                            let is_secret = move || environment.with(|rows| rows.iter().find(|r| r.row_id == id).is_some_and(|r| r.secret || r.value_redacted));
                            let is_redacted = move || environment.with(|rows| rows.iter().find(|r| r.row_id == id).is_some_and(|r| r.value.is_empty() && r.value_redacted));
                            let name_val = move || environment.with(|rows| rows.iter().find(|r| r.row_id == id).map(|r| r.name.clone()).unwrap_or_default());
                            let value_val = move || environment.with(|rows| rows.iter().find(|r| r.row_id == id).map(|r| if r.value_redacted { String::new() } else { r.value.clone() }).unwrap_or_default());
                            view! { <div class="provider-env-row">
                                <input class="k-input provider-env-name" aria-label="Variable name" prop:value=name_val on:input=move |event| environment.update(|rows| if let Some(item) = rows.iter_mut().find(|r| r.row_id == id) { item.name = event_target_value(&event); }) />
                                <input class="k-input provider-env-value" aria-label=move || format!("Value for {}", name_val()) type=move || if is_secret() { "password" } else { "text" } prop:value=value_val placeholder=move || is_redacted().then_some("Secret value saved") on:input=move |event| environment.update(|rows| if let Some(item) = rows.iter_mut().find(|r| r.row_id == id) { item.value = event_target_value(&event); item.value_redacted = item.secret && item.is_redacted_on_server && item.value.is_empty(); }) />
                                <label class="provider-env-secret"><input type="checkbox" prop:checked=is_secret on:change=move |event| environment.update(|rows| if let Some(item) = rows.iter_mut().find(|r| r.row_id == id) { item.secret = event_target_checked(&event); item.value_redacted = item.secret && item.is_redacted_on_server && item.value.is_empty(); }) />"Secret"</label>
                                <Button label="Remove" aria="Remove variable" icon="trash" click=UiAction::new(move |()| environment.update(|rows| rows.retain(|r| r.row_id != id))) />
                            </div> }
                        } />
                    </div>
                    <Show when=move || environment.with(|rows| rows.is_empty())><p class="k-field__hint">No environment variables configured.</p></Show>
                </Section>
                <div class="provider-detail-footer"><span role="status">{saved}</span><Button label="Save changes" variant="primary" submit=true busy=busy /><Button label="Delete instance" variant="danger" click=delete disabled=busy /></div>
            </form>
            <Show when=move || confirm_open.get()>
                <Modal title="Delete provider instance?".to_owned() description="Agents using this instance will need another provider before they can run.".to_owned() confirm=true close=UiAction::new(move |()| confirm_open.set(false))
                    footer=Box::new(move || view! { <Button label="Cancel" click=UiAction::new(move |()| confirm_open.set(false)) /><Button label="Delete instance" variant="danger" click=delete_request /> }.into_any()) />
            </Show>
        </section>
    }.into_any()
}

/// The Add provider wizard, shared by Settings > Providers and setup.
/// `reload` runs once the instance exists, `saved` after a manual setup and
/// `sign_in` with the new instance to sign in.
#[component]
pub(crate) fn AddProvider(
    close: UiAction,
    reload: UiAction,
    saved: impl Fn(String) + Copy + Send + 'static,
    sign_in: Callback<Target>,
) -> impl IntoView {
    let existing = query::<Envelope>(|| PATH.into());
    // Shown inside the modal: the page behind it sits under the backdrop.
    let error = RwSignal::new(String::new());
    let machine = query::<MachineEnvironment>(|| "/api/environment".into());
    let step = RwSignal::new(0u8);
    let kind = RwSignal::new("codex".to_owned());
    let name = RwSignal::new(String::new());
    let instance_id = RwSignal::new(String::new());
    let binary = RwSignal::new(String::new());
    let home = RwSignal::new(String::new());
    let shadow = RwSignal::new(String::new());
    let args = RwSignal::new(String::new());
    let base_url = RwSignal::new(String::new());
    let api_key = RwSignal::new(String::new());
    let default_model = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let submit = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let display = name.get_untracked().trim().to_owned();
        let requested_id = instance_id.get_untracked();
        let id = if requested_id.trim().is_empty() {
            // A generated ID never collides with an existing instance.
            let base = slug(&display);
            let taken = existing.data.with_untracked(|data| {
                data.as_ref()
                    .map(|data| {
                        data.providers
                            .iter()
                            .map(|provider| provider.id.clone())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            });
            (1..)
                .map(|n| {
                    if n == 1 {
                        base.clone()
                    } else {
                        format!("{base}-{n}")
                    }
                })
                .find(|id| !taken.contains(id))
                .unwrap_or(base)
        } else {
            slug(requested_id.trim())
        };
        if display.is_empty() {
            error.set("Display name is required.".into());
            return;
        }
        let kind_value = kind.get_untracked();
        if kind_value == openai_ui::KIND {
            if let Err(message) = openai_ui::validate_base_url(&base_url.get_untracked()) {
                error.set(message.into());
                return;
            }
        }
        let signing_in = kind_value != openai_ui::KIND
            && event
                .submitter()
                .and_then(|button| button.get_attribute("value"))
                == Some("signin".into());
        let (init_env, bin, home_val, shadow_val, launch_args) = if kind_value == openai_ui::KIND {
            (
                openai_ui::build_initial_environment(
                    &base_url.get_untracked(),
                    &api_key.get_untracked(),
                    &default_model.get_untracked(),
                ),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
        } else {
            (
                Vec::new(),
                binary.get_untracked().trim().to_owned(),
                home.get_untracked().trim().to_owned(),
                shadow.get_untracked().trim().to_owned(),
                args.get_untracked()
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect(),
            )
        };
        let body = json!({"instanceId":id,"kind":kind_value,"displayName":display,"binaryPath":bin,"homePath":home_val,"shadowHomePath":shadow_val,"launchArgs":launch_args,"environment":init_env});
        busy.set(true);
        error.set(String::new());
        spawn_local(async move {
            let result = api::command::<Instance>(PATH, body).await;
            let _ = busy.try_set(false);
            match result {
                Ok(_) if signing_in => {
                    reload.run(());
                    sign_in.run(Target {
                        id,
                        kind: kind_value,
                        name: display,
                    });
                }
                Ok(created) => saved(created.id),
                Err(message) => error.set(message),
            }
        });
    };
    let kinds = [
        ("codex", "Codex"),
        ("claude", "Claude"),
        ("antigravity", "Antigravity"),
        ("openai-compatible", "OpenAI-Compatible"),
    ];
    let advance_to_config = UiAction::new(move |()| {
        if name.with(|name| name.trim().is_empty()) {
            error.set("Display name is required.".into());
            return;
        }
        if kind.get_untracked() == openai_ui::KIND {
            if let Err(message) = openai_ui::validate_base_url(&base_url.get_untracked()) {
                error.set(message.into());
                return;
            }
        }
        error.set(String::new());
        step.set(2);
    });
    view! {
        <Modal title="Add provider".to_owned() size="lg" busy=busy close=close
            footer=Box::new(move || view! {
                <Button label="Cancel" disabled=busy click=close />
                <Show when=move || { step.get() > 0 }><Button label="Back" disabled=busy click=UiAction::new(move |()| { error.set(String::new()); step.update(|value| *value = value.saturating_sub(1)); }) /></Show>
                <Show when=move || step.get() == 0><Button label="Continue" variant="primary" click=UiAction::new(move |()| step.update(|value| *value = (*value + 1).min(2))) /></Show>
                <Show when=move || step.get() == 1 || step.get() == 2>
                    <Show when=move || kind.get() != openai_ui::KIND>
                        <Show when=move || step.get() == 1 && kind.get() != "antigravity">
                            <Button label="Paths & args" click=advance_to_config />
                        </Show>
                        <Show when=move || kind.get() == "antigravity" && step.get() == 1
                            fallback=move || view! { <Button label="Configure manually" submit=true form="provider-wizard-form" value="manual" busy=busy /> }>
                            <Button label="Configure manually" click=advance_to_config />
                        </Show>
                    </Show>
                    <button type="submit" class="k-btn k-btn--md k-btn--primary" form="provider-wizard-form" value="signin" disabled=move || busy.get()>{move || sign_in_label(&kind.get())}</button>
                </Show>
            }.into_any())>
            <form id="provider-wizard-form" class="k-stack provider-wizard" on:submit=submit>
                <p class="provider-wizard-subtitle">{move || format!("Add an account or configure a provider on {}", machine.data.with(|data| data.as_ref().map(|data| data.name.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| "this machine".into())))}</p>
                <ol class="provider-wizard-stepper" aria-label="Provider setup steps">
                    <li class:active=move || step.get() == 0><span>1</span>Provider</li><li class:active=move || step.get() == 1><span>2</span>{move || if kind.get() == openai_ui::KIND { "Endpoint" } else { "Identity" }}</li><Show when=move || kind.get() != openai_ui::KIND><li class:active=move || step.get() == 2><span>3</span>Config</li></Show>
                </ol>
                <Show when=move || step.get() == 0>
                    <fieldset class="provider-kind-grid"><legend>Provider</legend>{kinds.into_iter().map(|(id, label)| view! {
                        <button type="button" class="provider-kind-tile" class:is-active=move || kind.get() == id on:click=move |_| { error.set(String::new()); kind.set(id.into()); }><ProviderMark kind=id.to_owned() /><span>{label}</span><Show when=move || kind.get() == id><Icon name="check" /></Show></button>
                    }).collect_view()}</fieldset>
                </Show>
                <Show when=move || step.get() == 1>
                    <label class="k-field"><span class="k-field__label">Display name</span><input class="k-input" name="displayName" required placeholder=move || format!("My {}", kind_label(&kind.get())) prop:value=name on:input=move |event| { error.set(String::new()); name.set(event_target_value(&event)); } /></label>
                    <label class="k-field"><span class="k-field__label">Instance ID <span class="k-field__optional">Optional</span></span><input class="k-input" name="instanceId" placeholder="Generated from display name" prop:value=instance_id on:input=move |event| instance_id.set(event_target_value(&event)) /></label>
                    <Show when=move || kind.get() == openai_ui::KIND>
                        <label class="k-field"><span class="k-field__label">Base URL</span><input class="k-input" type="url" name="baseUrl" required placeholder="http://127.0.0.1:8000/v1 or https://openrouter.ai/api/v1" prop:value=base_url on:input=move |event| { error.set(String::new()); base_url.set(event_target_value(&event)); } /></label>
                        <label class="k-field"><span class="k-field__label">API key <span class="k-field__optional">Optional</span></span><input class="k-input" type="password" name="apiKey" autocomplete="off" placeholder="Encrypted in Vault / provider key store" prop:value=api_key on:input=move |event| api_key.set(event_target_value(&event)) /></label>
                        <label class="k-field"><span class="k-field__label">Default model ID <span class="k-field__optional">Optional</span></span><input class="k-input" name="defaultModel" placeholder="e.g. Qwen/Qwen3-32B" prop:value=default_model on:input=move |event| default_model.set(event_target_value(&event)) /></label>
                    </Show>
                </Show>
                <Show when=move || step.get() == 2 && kind.get() != openai_ui::KIND>
                    <div class="k-grid-2"><label class="k-field"><span class="k-field__label">Binary path</span><input class="k-input" name="binaryPath" prop:value=binary on:input=move |event| binary.set(event_target_value(&event)) /></label><label class="k-field"><span class="k-field__label">{if kind.get() == "codex" { "CODEX_HOME path" } else { "Config directory" }}</span><input class="k-input" name="homePath" prop:value=home on:input=move |event| home.set(event_target_value(&event)) /></label></div>
                    <label class="k-field"><span class="k-field__label">Shadow home path <span class="k-field__optional">Optional</span></span><input class="k-input" name="shadowHomePath" prop:value=shadow on:input=move |event| shadow.set(event_target_value(&event)) /></label>
                    <label class="k-field"><span class="k-field__label">Launch arguments <span class="k-field__optional">Optional</span></span><textarea class="k-input k-textarea provider-args" name="launchArgs" prop:value=args on:input=move |event| args.set(event_target_value(&event)) placeholder="One argument per line"></textarea></label>
                </Show>
                <ErrorNotice error=error.into() />
            </form>
        </Modal>
    }
}
