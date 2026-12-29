use super::*;

fn editor_request(key: &str, value: Value) -> Result<Request, String> {
    let owner = key
        .strip_prefix("minarbot:routine-command:")
        .filter(|owner| valid_id(owner))
        .ok_or("Saved routine owner could not be read.")?;
    let body = &value["data"];
    if !body["name"].is_string() || !body["prompt"].is_string() || !body["enabled"].is_boolean() {
        return Err("Saved routine request could not be read.".into());
    }
    let path = if value["routineId"].is_null() {
        format!("/api/agents/{owner}/routines")
    } else {
        let id = text(&value["routineId"]);
        if !valid_id(id) || body["revision"].as_i64().is_none() {
            return Err("Saved routine request could not be read.".into());
        }
        format!("/api/routines/{id}/edit")
    };
    Request::restore(path, body.clone(), value)
}

#[component]
pub(super) fn RoutineEditor(
    owner: String,
    editor: Editor,
    /// The project a new routine starts in.
    within: String,
    fleet: Fleet,
    projects: ui::Query<Value>,
    confirm: kit::Confirm,
    saved: Callback<Value>,
    close: Callback<()>,
) -> impl IntoView {
    let owner = RwSignal::new(owner);
    let agents = fleet.agents();
    // The owner decides which machine keeps and runs the routine.
    let saved_on = match &editor {
        Editor::Edit(row) => machine_of(row),
        Editor::New(_) => None,
    };
    let journal = Journal::new(
        format!("minarbot:routine-command:{}", owner.get_untracked()),
        editor_request,
    );
    let (row, template) = match editor {
        Editor::New(template) => (Value::Null, template),
        Editor::Edit(row) => (row, None),
    };
    let pending = journal.pending.with_untracked(|pending| {
        pending
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map(|request| request.record.clone())
            .unwrap_or_default()
    });
    let initial = &pending["data"];
    let routine_id = pending["routineId"]
        .as_str()
        .or(row["id"].as_str())
        .map(str::to_owned);
    let is_edit = routine_id.is_some();
    let machine = Signal::derive(move || saved_on.clone().or_else(|| fleet.home(&owner.get())));
    let routine_id = StoredValue::new(routine_id);
    let revision = initial["revision"]
        .as_i64()
        .or(row["revision"].as_i64())
        .unwrap_or_default();
    let preset = template.and_then(|id| TEMPLATES.iter().find(|(key, _, _)| *key == id));
    let source = initial["webhookSource"]
        .as_str()
        .or(row["webhook_source"].as_str())
        .or(template.filter(|id| *id != "schedule"))
        .map(str::to_owned);
    let webhook_label = TEMPLATES
        .iter()
        .find(|(id, _, _)| source.as_deref() == Some(*id))
        .map_or("Webhook", |(_, name, _)| *name);
    let trigger = RwSignal::new(
        initial["trigger"]
            .as_str()
            .or(row["trigger"].as_str())
            .unwrap_or(if source.is_some() {
                "webhook"
            } else {
                "schedule"
            })
            .to_owned(),
    );
    let name = initial["name"]
        .as_str()
        .or(row["name"].as_str())
        .or_else(|| preset.map(|(_, name, _)| *name))
        .unwrap_or_default()
        .to_owned();
    let prompt = initial["prompt"]
        .as_str()
        .or(row["prompt"].as_str())
        .or_else(|| preset.map(|(_, _, prompt)| *prompt))
        .unwrap_or_default()
        .to_owned();
    let project = RwSignal::new(
        initial["project"]
            .as_str()
            .or(row["project"].as_str())
            .map_or_else(
                || {
                    if is_edit {
                        String::new()
                    } else {
                        within.clone()
                    }
                },
                str::to_owned,
            ),
    );
    let report_to = RwSignal::new(
        initial["reportTo"]
            .as_str()
            .or(row["report_to"].as_str())
            .unwrap_or(if is_edit || within.is_empty() {
                "direct"
            } else {
                "run"
            })
            .to_owned(),
    );
    let next = initial["nextAt"]
        .as_i64()
        .or(row["next_at"].as_i64())
        .unwrap_or_else(|| js_sys::Date::now() as i64 + 3_600_000);
    let interval = initial["intervalSeconds"]
        .as_i64()
        .map(|s| s * 1000)
        .or(row["interval_ms"].as_i64());
    let spec = initial
        .get("schedule")
        .or(row.get("schedule"))
        .filter(|spec| spec.is_object())
        .cloned()
        .unwrap_or_else(|| {
            if !is_edit {
                Value::Null
            } else if let Some(ms) = interval {
                json!({"kind":"legacy_interval","intervalMs":ms,"anchorAt":next})
            } else {
                json!({"kind":"instant","at":next})
            }
        });
    // A routine that follows the General zone shows "Same as General".
    let zone = initial["zone"]
        .as_str()
        .or(row["schedule_zone"]
            .as_str()
            .filter(|_| row["zone_follows"] != 1))
        .map(str::to_owned);
    let enabled = RwSignal::new(
        initial["enabled"]
            .as_bool()
            .unwrap_or_else(|| row.is_null() || super::enabled(&row["enabled"])),
    );
    let timing = RwSignal::new(None::<Value>);
    let schedule_invalid = RwSignal::new(false);
    let locked = Signal::derive(move || {
        journal.locked() || journal.error.with(|error| error.contains("changed"))
    });
    let active = Signal::derive(move || trigger.get() == "schedule");
    let source = StoredValue::new(source);
    // The schedule preview restarts on every edit, including the change a
    // time field commits when Save takes focus. A Save pressed meanwhile
    // waits for it instead of being lost, unless the preview is invalid.
    let form_ref = NodeRef::<leptos::html::Form>::new();
    let queued = RwSignal::new(false);
    Effect::new(move |_| {
        if queued.get() && schedule_invalid.get() {
            queued.set(false);
        } else if queued.get() && timing.with(Option::is_some) {
            queued.set(false);
            if let Some(form) = form_ref.get_untracked() {
                let _ = form.request_submit();
            }
        }
    });
    let submit = move |event| {
        let Some(form) = ui::form(&event) else {
            return;
        };
        if locked.get_untracked() || schedule_invalid.get_untracked() {
            queued.set(false);
            return;
        }
        let Some(timing) = timing.get_untracked() else {
            queued.set(true);
            return;
        };
        let id = routine_id.get_value();
        let trigger = trigger.get_untracked();
        let mut body = json!({"name":ui::field(&form,"name").trim(),"prompt":ui::field(&form,"prompt").trim(),
            "project":project.with_untracked(|project| valid_id(project).then(||json!(project))),"reportTo":report_to.get_untracked(),
            "enabled":enabled.get_untracked(),"trigger":trigger});
        if id.is_some() {
            body["revision"] = json!(revision);
        }
        if id.is_none() && trigger == "webhook" {
            if let Some(source) = source.get_value() {
                body["webhookSource"] = json!(source);
            }
        }
        merge(&mut body, timing);
        let path = id.as_ref().map_or_else(
            || format!("/api/agents/{}/routines", owner.get_untracked()),
            |id| format!("/api/routines/{id}/edit"),
        );
        let req = Request::new(path, body, |body| json!({"routineId":id,"data":body}));
        journal.submit(req.on(machine.get_untracked()), saved);
    };
    let available_projects = Signal::derive(move || {
        let mut list = options(&[("", "No project")]);
        if let Some(value) = projects.data.get() {
            let owner = owner.get();
            list.extend(
                rows(&value["projects"])
                    .iter()
                    .filter(|row| {
                        rows(&row["members"])
                            .iter()
                            .any(|member| member["agent"] == owner)
                    })
                    .map(|row| (text(&row["id"]).to_owned(), text(&row["name"]).to_owned())),
            );
        }
        list
    });
    let report_options = Signal::derive(move || {
        let mut list = options(&[
            ("direct", "Owner agent's direct chat"),
            ("run", "Only in the run's own conversation"),
        ]);
        if let Some(value) = projects.data.get() {
            let id = project.get();
            if let Some(project) = rows(&value["projects"]).iter().find(|row| row["id"] == id) {
                list.extend(
                    rows(&project["sections"])
                        .iter()
                        .filter(|row| !super::enabled(&row["archived"]))
                        .map(|row| {
                            (
                                text(&row["id"]).to_owned(),
                                format!("{} / # {}", text(&project["name"]), text(&row["name"])),
                            )
                        }),
                );
            }
        }
        list
    });
    let choose_owner = Callback::new(move |value: String| {
        let key = format!("minarbot:routine-command:{value}");
        let waiting =
            storage().and_then(|storage| storage.get_item(&key).map_err(|_| String::new()));
        if matches!(waiting, Ok(Some(_))) {
            let message = "This agent has a pending routine request. Resume it first.";
            journal.error.set(message.into());
            return;
        }
        journal.key.set_value(key);
        owner.set(value);
        let chosen = project.get_untracked();
        if !available_projects.with(|projects| projects.iter().any(|(id, _)| *id == chosen)) {
            project.set(String::new());
            report_to.set("direct".into());
        }
    });
    // The form can open before the agents have loaded.
    Effect::new(move |_| {
        let first = agents.with(|agents| agents.first().map(|(id, _)| id.clone()));
        if let Some(first) = first.filter(|_| owner.with(String::is_empty)) {
            choose_owner.run(first);
        }
    });
    view! {
        <kit::Dialog id="routine-editor" title=kit::text(if is_edit {"Edit routine"} else {"New routine"}) open=Signal::stored(true)
            size="lg" on_close=move || close.run(()) locked=journal.busy
            description=kit::text(if preset.is_some() { "" } else { "Each run opens a separate conversation and can share its result. Minarbot must be running for schedules." })
            footer=kit::content(move || view! {
                <span class="k-dialog__foot-start"><ui::Check label="Enabled" checked=enabled disabled=locked
                    change=Callback::new(move |checked| enabled.set(checked)) /></span>
                <kit::Button label=Signal::derive(move || if journal.error.with(|error|error.contains("changed")) {"Discard changes and reload"} else {"Cancel"})
                    disabled=journal.busy on_click=move || close.run(()) />
                <button type="submit" form="routine-editor-form" class="k-btn k-btn--primary k-btn--md"
                    class:is-busy=queued aria-busy=move || queued.get().then_some("true")
                    disabled=move || locked.get() || owner.with(String::is_empty)>"Save routine"</button>
            })>
            <form id="routine-editor-form" class="k-fieldset bs-root" node_ref=form_ref on:submit=submit>
                <Recovery journal done=saved confirm />
                <Show when=move || !is_edit && agents.with(Vec::is_empty)>{no_agents()}</Show>
                <div class="k-grid-2">
                    <kit::Field id="routine-owner" label="Owner agent"><Select name="routine-owner" value=owner.into() options=agents
                        described_by=is_edit.then_some("routine-owner-hint")
                        disabled=Signal::derive(move || locked.get() || is_edit) change=choose_owner />{is_edit.then(|| view! { <span id="routine-owner-hint" class="k-field__hint">"The owner cannot change after creation."</span> })}</kit::Field>
                    <kit::Field id="routine-name" label="Name"><input id="routine-name" class="k-input" name="name" maxlength="80" required
                        readonly=locked value=name placeholder="Morning briefing" /></kit::Field>
                </div>
                <kit::Field id="routine-instructions" label="Instructions"><textarea id="routine-instructions" name="prompt" class="k-input k-textarea"
                    maxlength="16000" required readonly=locked rows="3" placeholder="What should this routine do?">{prompt}</textarea></kit::Field>
                <kit::Field id="routine-editor-trigger" label="Trigger"><Select name="routine-editor-trigger" value=trigger.into()
                    options=Signal::stored(options(&[("schedule","Schedule"),("manual","Manual"),("webhook",webhook_label),("script","Local script")]))
                    disabled=locked change=Callback::new(move |value| trigger.set(value)) /></kit::Field>
                <Show when=move || trigger.get()=="webhook" && source.with_value(Option::is_none)>
                    <kit::Alert>"After saving, open Webhook settings to create a URL and secret."</kit::Alert>
                </Show>
                <Show when=move || trigger.get()=="script"><kit::Alert>"After saving, allow Local script access in the routine overview."</kit::Alert></Show>
                <ScheduleFields initial=spec next_at=next interval_ms=interval zone={zone.unwrap_or_default()} active locked machine output=timing invalid=schedule_invalid />
                <div class="k-grid-2">
                    <kit::Field id="routine-editor-project" label="Project"><Select name="routine-editor-project" value=project.into() described_by=Some("routine-project-hint")
                        options=available_projects disabled=locked change=Callback::new(move |value: String| {
                            report_to.set(if value.is_empty() {"direct".into()} else {"run".into()});project.set(value);
                        }) /><span id="routine-project-hint" class="k-field__hint">"Project runs use its folders and access grants."</span></kit::Field>
                    <kit::Field id="routine-report-to" label="Report to"><Select name="routine-report-to" value=report_to.into() described_by=Some("routine-report-hint")
                        options=report_options disabled=locked change=Callback::new(move |value| report_to.set(value)) />
                        <span id="routine-report-hint" class="k-field__hint">"Reports never start replies from other agents."</span></kit::Field>
                </div>
                {is_edit.then(|| view! { <p class="k-field__hint">"Disabling or changing a schedule cancels queued runs. Runs already in progress continue."</p> })}
            </form>
        </kit::Dialog>
    }
}
