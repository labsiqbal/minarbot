use super::{
    triggers::{WorkflowSchedule, WorkflowWebhook},
    versions::Versions,
    *,
};

#[component]
pub(super) fn Detail(
    initial: Value,
    back: Callback<()>,
    editor: Callback<Value>,
    confirm: kit::Confirm,
    #[prop(optional)] inline: bool,
) -> impl IntoView {
    let id = StoredValue::new(text(&initial["id"]).to_owned());
    let workflow = RwSignal::new(initial);
    let machine = StoredValue::new(machine_scope::current());
    let query = fetch(move || id.with_value(|id| format!("/api/workflows/{id}")));
    let heading = NodeRef::<leptos::html::H1>::new();
    heading.on_load(|heading| {
        let _ = heading.focus();
    });
    Effect::new(move |_| {
        if let Some(value) = query.data.get() {
            workflow.set(value);
        }
    });
    let owner = workflow.with_untracked(|workflow| text(&workflow["agent"]).to_owned());
    let journal = journal(&owner);
    let locked = Signal::derive(move || journal.locked());
    let input = RwSignal::new(String::new());
    let returning = return_state();
    let restore = text(&returning["run"]);
    let run = RwSignal::new(
        if id.with_value(|id| returning["workflow"] == *id) && valid_id(restore) {
            restore.to_owned()
        } else {
            journal.pending.with_untracked(|pending| {
                pending
                    .as_ref()
                    .ok()
                    .and_then(Option::as_ref)
                    .and_then(|request| {
                        match text(&request.record["kind"]) {
                            "run" => request.body["id"].as_str(),
                            "cancel" | "approve" | "retry" => request.path.split('/').nth(3),
                            _ => None,
                        }
                        .filter(|id| valid_id(id))
                        .map(str::to_owned)
                    })
                    .unwrap_or_default()
            })
        },
    );
    let history_cursor = RwSignal::new(Vec::<i64>::new());
    let runs = fetch(move || {
        id.with_value(|id| {
            history_cursor.with_untracked(|cursors| match cursors.last() {
                Some(before) => format!("/api/workflows/{id}/runs?before={before}"),
                None => format!("/api/workflows/{id}/runs"),
            })
        })
    });
    runs.poll(1200, || true);
    let deleted = move || workflow.with(|workflow| enabled(&workflow["deleted"]));
    let revision = move || workflow.with(|workflow| number(&workflow["revision"]));
    let version = RwSignal::new(0_u64);
    let launch = Callback::new(move |value: Value| {
        if let Some(id) = value["id"].as_str().filter(|id| valid_id(id)) {
            run.set(id.to_owned());
        }
        runs.reload.run(());
    });
    let select_run = Callback::new(move |id: String| run.set(id));
    let changed = Callback::new(move |value: Value| {
        if enabled(&value["deleted"]) {
            back.run(());
        } else {
            if value["graph"].is_object() {
                workflow.set(value);
            }
            query.reload.run(());
            runs.reload.run(());
            version.update(|value| *value += 1);
        }
    });
    let replay = Callback::new(move |request: Request| {
        let done = if request.record["kind"] == "run" {
            launch
        } else {
            changed
        };
        journal.submit(request, done);
    });
    let run_action = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if locked.get_untracked() {
            return;
        }
        workflow.with_untracked(|workflow| {
            journal.submit(
                action(
                    workflow,
                    "run",
                    json!({"revision":workflow["revision"],"input":input.get_untracked()}),
                ),
                launch,
            )
        });
    };
    let delete = Callback::new(move |_| {
        workflow.with_untracked(|workflow| {
            let title = format!("Delete workflow {}?", text(&workflow["name"]));
            let request = action(workflow, "delete", json!({"revision":workflow["revision"]}));
            kit::ask(
                Some(confirm),
                title,
                "Schedules stop and the webhook URL is revoked. Saved results remain available.",
                "Delete workflow",
                true,
                move || journal.submit(request.clone(), changed),
            );
        });
    });
    let page_runs = move |older| {
        if older {
            if let Some(before) = runs.data.with_untracked(|value| {
                value
                    .as_ref()
                    .and_then(|value| rows(value).last())
                    .and_then(|row| row["seq"].as_i64())
            }) {
                history_cursor.update(|cursors| cursors.push(before));
            }
        } else {
            history_cursor.update(|cursors| {
                cursors.pop();
            });
        }
        runs.data.set(None);
        runs.reload.run(());
    };
    let step = RwSignal::new(None::<StepConversation>);
    if inline {
        provide_context(InlineStep(step));
    }
    view! {
        <div class="k-page bs-root workflow-library workflow-page" hidden=move || step.with(Option::is_some)>
            <ui::BackLink label="Workflows" click=back />
            <header class="k-page-head"><div class="k-page-head__text"><h1 node_ref=heading tabindex="-1">{move || workflow.with(|workflow| text(&workflow["name"]).to_owned())}</h1></div>
                <div class="k-page-head__actions">
                    <button type="button" class="k-icon-btn" aria-label="Reload workflow" on:click=move |_| changed.run(Value::Null)>{kit::icon(kit::icons().refresh)}</button>
                    <Show when=move || !inline && !deleted()>
                        <kit::Button label=kit::text("Edit workflow") disabled=locked on_click=move || editor.run(workflow.get_untracked()) />
                    </Show>
                </div>
            </header>
            <Recovery journal done=changed replay confirm />
            <ReadError query label="Reload workflow" />
            <Show when=deleted><kit::Alert tone="warn">"Workflow has been deleted. Saved results can still be read."</kit::Alert></Show>
            <Show when=move || !deleted()>
                <kit::Section title="Start a run" actions=kit::content(move || view! {
                    <kit::Menu name="Workflow actions".into() disabled=locked
                        items=vec![kit::MenuItem{label:"Delete workflow".into(),danger:true,action:delete}]>{kit::icon(kit::icons().more)}</kit::Menu>
                })>
                    <form class="k-fieldset" on:submit=run_action>
                        {field("Workflow input",view! { <textarea class="k-input k-textarea" maxlength="16000" readonly=locked
                            prop:value=input on:input=move |event| input.set(event_target_value(&event))></textarea> })}
                        <div class="k-inline"><button class="k-btn k-btn--md k-btn--primary" type="submit" disabled=locked>{move || format!("Run version {}",revision())}</button></div>
                    </form>
                </kit::Section>
                <WorkflowSchedule id workflow journal confirm select_run version />
                <WorkflowWebhook id workflow journal confirm select_run version />
                <Versions id workflow journal confirm changed version />
            </Show>
            <kit::Section title="Run history">
                <ReadError query=runs />
                {move || match runs.data.get() {
                    Some(value) if rows(&value).is_empty() => kit::empty("No runs on this page yet",String::new()).into_any(),
                    Some(value) => view! { <kit::Card>{rows(&value).iter().map(|row| {
                        let id=text(&row["id"]).to_owned();
                        let tone = badge_tone(text(&row["status"]));
                        let label = if row["status"] == "done" { "Done".to_owned() } else { step_label(row) };
                        let when=date_text(&row["created"]);
                        view! { <ui::Row title=when meta=kit::content(move || kit::badge(tone,label))
                            trailing=kit::content(move || view! {
                                <button type="button" class="k-btn k-btn--sm k-btn--secondary"
                                    aria-pressed={ let selected=id.clone(); move || (run.get()==selected).to_string() }
                                    on:click={ let id=id.clone(); move |_| select_run.run(id.clone()) }>"Open run"</button>
                            }) /> }
                    }).collect_view()}</kit::Card> }.into_any(),
                    None => kit::skeleton(3,"Loading run history...").into_any(),
                }}
                <div class="k-pager" hidden=move || history_cursor.with(Vec::is_empty) && runs.data.with(|data| data.as_ref().is_none_or(|data| rows(data).len()<20))>
                    <button class="k-icon-btn" type="button" aria-label="Newer runs" disabled=move || history_cursor.with(Vec::is_empty)
                        on:click=move |_| page_runs(false)>{kit::icon(kit::icons().left)}</button>
                    <button class="k-icon-btn" type="button" aria-label="Older runs" disabled=move || runs.data.with(|data| data.as_ref().is_none_or(|data| rows(data).len()<20))
                        on:click=move |_| page_runs(true)>{kit::icon(kit::icons().right)}</button>
                </div>
            </kit::Section>
            {move || { let id=run.get(); (!id.is_empty()).then(|| run_details(id,Some((workflow,journal,confirm)))) }}
        </div>
        {move || step.get().map(|current| {
            let back_label = format!("Back to run {}", current.title);
            let run_title = workflow.with_untracked(|workflow| text(&workflow["name"]).to_owned());
            let back = NodeRef::<leptos::html::Button>::new();
            back.on_load(|back| request_animation_frame(move || { let _ = back.focus(); }));
            view! {
                <div class="workflow-step-conversation">
                    <div class="k-page bs-root workflow-page">
                        <button type="button" node_ref=back class="k-btn k-btn--ghost k-btn--sm k-page-back" aria-label=back_label on:click=move |_| {
                            step.set(None);
                            request_animation_frame(move || focus_node("data-workflow-step", &current.sequence.to_string()));
                        }><ui::Icon name="arrow-left" /><span>{run_title}</span></button>
                        <PageHead title=current.title description=current.description />
                    </div>
                    <div class="workflow-step-chat">
                        {crate::app::workflow_step(machine.get_value(), current.agent, current.thread)}
                    </div>
                </div>
            }
        })}
    }
}

pub(super) fn date_text(value: &Value) -> String {
    let timestamp = value.as_i64().or_else(|| {
        let date = js_sys::Date::parse(text(value));
        date.is_finite().then_some(date as i64)
    });
    timestamp.map_or_else(|| text(value).to_owned(), |at| format(at, "en-US", &[]))
}
