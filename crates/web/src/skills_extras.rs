//! Starter skills 1-click installer, read-only inherited CLI skills/MCP cards,
//! and unified Global / This project / Both capability scope controls (#146).

use crate::{api, connection_ui::*};
use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone, Deserialize, PartialEq)]
struct StarterSkill {
    slug: String,
    name: String,
    description: String,
    content: String,
}

#[derive(Clone, Deserialize, PartialEq)]
struct StarterCatalog {
    #[serde(default)]
    starters: Vec<StarterSkill>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct InheritedSkill {
    name: String,
    source: String,
    #[serde(default)]
    description: String,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct InheritedSkills {
    #[serde(default)]
    mode_note: String,
    #[serde(default)]
    skills: Vec<InheritedSkill>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct InheritedMcpServer {
    name: String,
    source: String,
    transport: String,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct InheritedMcp {
    #[serde(default)]
    mode_note: String,
    #[serde(default)]
    servers: Vec<InheritedMcpServer>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct CapabilityScopes {
    #[serde(default = "default_mcp_scope")]
    mcp_scope: String,
    #[serde(default = "default_skills_scope")]
    skills_scope: String,
    #[serde(default)]
    revision: i64,
}

fn default_mcp_scope() -> String {
    "project".into()
}
fn default_skills_scope() -> String {
    "global".into()
}

pub(crate) fn settings_extras(reload_skills: UiAction) -> impl IntoView {
    let starters_ep = crate::settings::endpoint("/api/skills/starters");
    let inherited_ep = crate::settings::endpoint("/api/skills/inherited");
    let skills_ep = crate::settings::endpoint("/api/skills");
    let starters = query::<StarterCatalog>(move || starters_ep.get_value());
    let inherited = query::<InheritedSkills>(move || inherited_ep.get_value());
    let installing = RwSignal::new(String::new());
    let installed = RwSignal::new(Vec::<String>::new());
    let notice = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());

    view! {
        <Section title="Starter skills">
            <p class="k-field__hint">"Ready-to-use skills you can add to your versioned library in one click and assign to any agent."</p>
            <ErrorNotice error=error.into() />
            <Show when=move || !notice.with(String::is_empty)>
                <p class="k-field__hint" role="status">{notice}</p>
            </Show>
            <Show when=move || starters.data.with(|d| d.as_ref().is_some_and(|c| !c.starters.is_empty()))>
                <div class="k-card">
                    <For
                        each=move || starters.data.with(|d| d.as_ref().map(|c| c.starters.clone()).unwrap_or_default())
                        key=|s| s.slug.clone()
                        children=move |starter| {
                            let slug = starter.slug.clone();
                            let slug_busy = slug.clone();
                            let slug_done = slug.clone();
                            let s_clone = starter.clone();
                            let add = UiAction::new(move |()| {
                                if !installing.get_untracked().is_empty() {
                                    return;
                                }
                                installing.set(s_clone.slug.clone());
                                error.set(String::new());
                                notice.set(String::new());
                                let item = s_clone.clone();
                                spawn_local(async move {
                                    let body = json!({
                                        "revision": 0,
                                        "name": item.name,
                                        "description": item.description,
                                        "content": item.content,
                                    });
                                    match api::command::<Value>(&skills_ep.get_value(), body).await {
                                        Ok(_) => {
                                            installed.update(|list| {
                                                if !list.contains(&item.slug) {
                                                    list.push(item.slug.clone());
                                                }
                                            });
                                            notice.set(format!("Added '{}' to your Skills library.", item.name));
                                            reload_skills.try_run(());
                                        }
                                        Err(msg) => error.set(msg),
                                    }
                                    installing.set(String::new());
                                });
                            });
                            view! {
                                <Row
                                    title=starter.name.clone()
                                    meta=Box::new({
                                        let desc = starter.description.clone();
                                        move || desc.clone().into_any()
                                    })
                                    trailing=Box::new(move || {
                                        let busy_sig = Signal::derive({
                                            let s = slug_busy.clone();
                                            move || installing.with(|cur| cur == &s)
                                        });
                                        let done_sig = Signal::derive({
                                            let s = slug_done.clone();
                                            move || installed.with(|list| list.contains(&s))
                                        });
                                        view! {
                                            <Show when=move || done_sig.get()
                                                fallback=move || view! {
                                                    <Button label="Add starter" size="sm" busy=busy_sig
                                                        disabled=Signal::derive(move || !installing.with(String::is_empty))
                                                        click=add />
                                                }>
                                                <Badge success=true>"Added"</Badge>
                                            </Show>
                                        }.into_any()
                                    })
                                />
                            }
                        }
                    />
                </div>
            </Show>
        </Section>
        <Section title="Inherited from local CLIs (Personal mode · read-only)">
            {move || inherited.data.with(|d| match d {
                None => view! { <p class="k-field__hint">"Scanning local CLI skill folders…"</p> }.into_any(),
                Some(data) => view! {
                    <p class="k-field__hint">{data.mode_note.clone()}</p>
                    {if data.skills.is_empty() {
                        view! { <p class="k-field__hint">"No local CLI skills found in ~/.claude/skills, ~/.agents/skills, or ~/.codex/skills."</p> }.into_any()
                    } else {
                        view! {
                            <div class="k-card">
                                {data.skills.iter().map(|sk| {
                                    let meta = if sk.description.is_empty() {
                                        sk.source.clone()
                                    } else {
                                        format!("{} · {}", sk.source, sk.description)
                                    };
                                    view! {
                                        <Row title=sk.name.clone()
                                            meta=Box::new(move || meta.clone().into_any())
                                            trailing=Box::new(|| view! { <Badge>"Read-only"</Badge> }.into_any()) />
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }}
                }.into_any(),
            })}
        </Section>
    }
}

pub(crate) fn inherited_mcp_card() -> impl IntoView {
    let ep = crate::settings::endpoint("/api/mcp/inherited");
    let inherited = query::<InheritedMcp>(move || ep.get_value());
    view! {
        <Section title="Inherited from local CLIs (Personal mode · read-only)">
            {move || inherited.data.with(|d| match d {
                None => view! { <p class="k-field__hint">"Scanning local CLI MCP configs…"</p> }.into_any(),
                Some(data) => view! {
                    <p class="k-field__hint">{data.mode_note.clone()}</p>
                    {if data.servers.is_empty() {
                        view! { <p class="k-field__hint">"No local CLI MCP servers found in ~/.claude.json, ~/.claude/settings.json, or ~/.codex/config.toml."</p> }.into_any()
                    } else {
                        view! {
                            <div class="k-card">
                                {data.servers.iter().map(|srv| {
                                    let src = srv.source.clone();
                                    let tr = srv.transport.clone();
                                    view! {
                                        <Row title=srv.name.clone()
                                            meta=Box::new(move || src.clone().into_any())
                                            trailing=Box::new(move || view! { <Badge>{tr.clone()}</Badge> }.into_any()) />
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }}
                }.into_any(),
            })}
        </Section>
    }
}

pub(crate) fn project_scope_card(
    project_id: String,
    capability: &'static str,
    settings_href: &'static str,
    settings_label: &'static str,
) -> impl IntoView {
    let machine = StoredValue::new(crate::machine_scope::active());
    let path = StoredValue::new(machine.with_value(|m| {
        crate::machine_scope::api_on(
            m.as_deref(),
            &format!("/api/projects/{}/capability-scopes", encode(&project_id)),
        )
    }));
    let settings_url = StoredValue::new(machine.with_value(|m| {
        crate::settings::target_url(
            settings_href,
            &crate::router::current(),
            m.as_deref().unwrap_or(""),
        )
    }));
    let scopes = query::<CapabilityScopes>(move || path.get_value());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());

    let current = Signal::derive(move || {
        scopes.data.with(|d| {
            d.as_ref().map_or_else(
                || {
                    if capability == "mcp" {
                        "project"
                    } else {
                        "global"
                    }
                    .to_owned()
                },
                |s| {
                    if capability == "mcp" {
                        s.mcp_scope.clone()
                    } else {
                        s.skills_scope.clone()
                    }
                },
            )
        })
    });

    let save_scope = Callback::new(move |next_val: String| {
        if busy.get_untracked() {
            return;
        }
        let Some(cur) = scopes.data.get_untracked() else {
            return;
        };
        let (mcp_scope, skills_scope) = if capability == "mcp" {
            (next_val, cur.skills_scope)
        } else {
            (cur.mcp_scope, next_val)
        };
        busy.set(true);
        error.set(String::new());
        notice.set(String::new());
        let endpoint = path.get_value();
        spawn_local(async move {
            let body = json!({
                "revision": cur.revision,
                "mcpScope": mcp_scope,
                "skillsScope": skills_scope,
            });
            match api::command::<CapabilityScopes>(&endpoint, body).await {
                Ok(saved) => {
                    scopes.data.try_set(Some(saved));
                    notice.try_set("Scope updated.".into());
                }
                Err(msg) => {
                    error.try_set(msg);
                }
            }
            busy.try_set(false);
        });
    });

    let title = if capability == "mcp" {
        "MCP scope for this project"
    } else {
        "Skills scope for this project"
    };
    let desc = if capability == "mcp" {
        "Choose whether agents in this project can use Global MCP connections from Settings, only This project's MCP connections, or Both."
    } else {
        "Choose whether agents in this project use Global library skills, project-focused skills, or Both."
    };

    let field_name = if capability == "mcp" {
        "project-mcp-scope"
    } else {
        "project-skills-scope"
    };
    view! {
        <div class="k-card">
            <Row
                title=title
                meta=Box::new(move || desc.into_any())
                trailing=Box::new(move || view! {
                    <div class="k-inline">
                        <Select name=field_name label=title
                            value=current disabled=Signal::derive(move || busy.get() || scopes.busy.get())
                            options=Signal::stored(vec![
                                ("project".into(), "This project".into()),
                                ("global".into(), "Global".into()),
                                ("both".into(), "Both (Global + Project)".into()),
                            ])
                            change=save_scope />
                        <a class="k-btn k-btn--sm k-btn--secondary" href=settings_url.get_value()>{settings_label}</a>
                    </div>
                }.into_any())
            />
            <Show when=move || !notice.with(String::is_empty)>
                <p class="k-field__hint" role="status">{notice}</p>
            </Show>
            <ErrorNotice error=error.into() />
        </div>
    }
}

pub(crate) fn project_skills_panel(project_id: String) -> impl IntoView {
    let settings_url = StoredValue::new(crate::settings::target_url(
        "/settings/skills",
        &crate::router::current(),
        crate::machine_scope::active().as_deref().unwrap_or(""),
    ));
    view! {
        <div class="k-page bs-root k-stack">
            <Header title="Project skills" actions=Box::new(move || view! {
                <a class="k-btn k-btn--sm k-btn--secondary" href=settings_url.get_value()>"Open Settings → Skills"</a>
            }.into_any()) />
            {project_scope_card(project_id, "skills", "/settings/skills", "Manage global skills")}
            <p class="k-field__hint">"Skills are versioned in Settings → Skills and bound per member agent. Use the scope selector above to control how global and project skills apply here."</p>
            {inherited_cli_skills_note()}
        </div>
    }
}

fn inherited_cli_skills_note() -> impl IntoView {
    let ep = StoredValue::new(crate::machine_scope::api_on(
        crate::machine_scope::active().as_deref(),
        "/api/skills/inherited",
    ));
    let inherited = query::<InheritedSkills>(move || ep.get_value());
    view! {
        <Show when=move || inherited.data.with(|d| d.as_ref().is_some_and(|s| !s.skills.is_empty()))>
            <p class="k-field__hint">
                {move || inherited.data.with(|d| {
                    let count = d.as_ref().map_or(0, |s| s.skills.len());
                    format!("{count} local CLI skill(s) also available read-only to Personal-mode members.")
                })}
            </p>
        </Show>
    }
}

pub(crate) fn build_stdio_url(command: &str, args_text: &str) -> String {
    let prog = command.trim();
    if prog.is_empty() {
        return String::new();
    }
    let mut url = format!("stdio://{}", encode(prog));
    let mut first = true;
    for line in args_text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        url.push(if first { '?' } else { '&' });
        first = false;
        url.push_str("arg=");
        url.push_str(&encode(line));
    }
    url
}
