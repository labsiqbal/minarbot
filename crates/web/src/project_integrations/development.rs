//! Owner controls for the project sandbox and GitHub repository.
use crate::connection_ui::*;
use leptos::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    revision: u64,
    repo: String,
    base: String,
    github: bool,
    token_ready: bool,
    sandbox: bool,
    prefixes: String,
    members: Vec<Member>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Member {
    agent: String,
    name: String,
    write: u8,
    git: String,
}

#[derive(Clone, Copy)]
struct Editor {
    api: StoredValue<String>,
    data: Query<Settings>,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
    notice: RwSignal<&'static str>,
}

impl Editor {
    fn submit(self, body: Value, message: &'static str) {
        if self.busy.get_untracked() {
            return;
        }
        self.data.invalidate();
        self.busy.set(true);
        self.notice.set("");
        self.error.set(String::new());
        let path = self.api.get_value();
        leptos::task::spawn_local(async move {
            match crate::api::post::<Settings>(&path, &body).await {
                Ok(settings) => {
                    self.data.data.try_set(Some(settings));
                    self.notice.try_set(message);
                }
                Err(reason) => {
                    self.error.try_set(reason);
                }
            }
            self.busy.try_set(false);
        });
    }
}

fn member_row(member: Member, github: RwSignal<bool>) -> impl IntoView {
    let read_only = member.write != 1;
    let role = if read_only { "Read only" } else { "Can edit" };
    let repo_label = format!("GitHub access for {}", member.name);
    let limit = member.git;
    // A limit on a member that only reads allows what its role does.
    let role_value = if read_only && limit == "read" {
        "read"
    } else {
        "role"
    };
    view! {
        <div class="development-member">
            <span class="k-row__text">
                <span class="k-row__title">{member.name}</span>
                <span class="k-row__meta">{role}</span>
            </span>
            <label class="k-field">
                <span class="k-field__label">"GitHub"</span>
                <select class="k-input" name=format!("git-{}",member.agent) aria-label=repo_label
                    disabled=move || !github.get()>
                    <option value=role_value selected=limit==role_value>
                        {if read_only {"Read"} else {"Push and open drafts"}}
                    </option>
                    {(!read_only).then(||view!{
                        <option value="read" selected=limit=="read">"Read"</option>
                    })}
                    <option value="off" selected=limit=="off">"Off"</option>
                </select>
            </label>
        </div>
    }
}

fn editor(settings: Settings, ui: Editor) -> impl IntoView {
    let enabled = RwSignal::new(settings.github);
    let sandbox = RwSignal::new(settings.sandbox);
    let limits: Vec<_> = settings
        .members
        .iter()
        .map(|m| (m.agent.clone(), m.git.clone()))
        .collect();
    let submit = move |event: web_sys::SubmitEvent| {
        let Some(data) = form(&event) else { return };
        let members: Vec<_> = limits
            .iter()
            .map(|(id, saved)| {
                // With GitHub off the choices cannot change, so they stay.
                let git = field(&data, &format!("git-{id}"));
                json!({"agent":id,"git":if git.is_empty() {saved}else{&git}})
            })
            .collect();
        ui.submit(
            json!({
                "id":uuid(),"revision":settings.revision,"repo":field(&data,"repo"),
                "base":field(&data,"base"), "github":enabled.get_untracked(),
                "sandbox":sandbox.get_untracked(), "members":members,
                "prefixes":field(&data,"prefixes")
            }),
            "Development settings saved.",
        );
    };
    let github_hint = if settings.token_ready {
        "Confirm the token covers only this repository. Turning on GitHub also turns on the project sandbox."
    } else {
        "Add a fine-grained GITHUB_TOKEN for one repository in Environment to enable access. The token stays on the server."
    };
    view! {
        <form class="k-stack" on:submit=submit on:input=move |_|ui.notice.set("")>
            <fieldset class="k-fieldset" disabled=ui.busy>
                <div class="k-card">
                    <Row title="Project sandbox" meta=Box::new(move ||
                        "Run project tasks in a private home with access to the project folder and installed tools. The host shell stays off.".into_any())
                        trailing=Box::new(move ||view!{
                            <Switch label="Project sandbox" checked=sandbox disabled=enabled
                                change=Callback::new(move |on| {sandbox.set(on);ui.notice.set("");})/>
                        }.into_any())/>
                    <Row title="GitHub access" meta=Box::new(move ||github_hint.into_any())
                        trailing=Box::new(move ||view!{
                            <Switch label="GitHub access" checked=enabled disabled=!settings.token_ready
                                change=Callback::new(move |on| {if on { sandbox.set(true); } enabled.set(on);ui.notice.set("");})/>
                        }.into_any())/>
                </div>
                <div class="development-fields">
                    <Field label="GitHub repository" name="repo"
                        hint="Members work on it in their Computer.">
                        <input id="repo" name="repo" class="k-input" value=settings.repo
                            placeholder="owner/repository" autocapitalize="off" autocomplete="off" spellcheck="false"
                            required=enabled />
                    </Field>
                    <Field label="Base branch" name="base">
                        <input id="base" name="base" class="k-input" value=settings.base required
                            autocapitalize="off" spellcheck="false" />
                    </Field>
                </div>
                <Field label="Allowed branch prefixes" name="prefixes"
                    hint="Members with push access can only push to these branches. Separate prefixes with commas, for example feature/, fix/.">
                    <input id="prefixes" name="prefixes" class="k-input" value=settings.prefixes
                        required autocapitalize="off" autocomplete="off" spellcheck="false" />
                </Field>
                <Section title="Member access">
                    <div class="k-card">
                        {settings.members.into_iter().map(|m|member_row(m,enabled)).collect_view()}
                    </div>
                </Section>
                <div class="k-row-actions">
                    <button type="submit" class="k-btn k-btn--md k-btn--primary" disabled=ui.busy>
                        {move || if ui.busy.get() {"Saving…"} else {"Save changes"}}
                    </button>
                    <span class="k-field__hint" role="status">{ui.notice}</span>
                </div>
            </fieldset>
        </form>
    }
}

pub fn panel(project: String) -> impl IntoView {
    let api = StoredValue::new(crate::machine_scope::api(&format!(
        "/api/projects/{project}/development"
    )));
    let data = query::<Settings>(move || api.get_value());
    let ui = Editor {
        api,
        data,
        busy: RwSignal::new(false),
        error: RwSignal::new(String::new()),
        notice: RwSignal::new(""),
    };
    view! {
        <div class="k-stack bs-root project-development">
            <ErrorNotice error=data.error.into() retry=data.reload label="Reload development settings" />
            <Show when=move || !ui.error.with(String::is_empty)><Alert>{ui.error}</Alert></Show>
            {move ||data.data.get().map(|settings|editor(settings,ui))}
        </div>
    }
}
