use super::*;

#[component]
pub(super) fn Versions(
    id: StoredValue<String>,
    workflow: RwSignal<Value>,
    journal: Journal,
    confirm: kit::Confirm,
    changed: Callback<Value>,
    version: RwSignal<u64>,
) -> impl IntoView {
    let cursors = RwSignal::new(Vec::<i64>::new());
    let query = ui::query::<Value>(move || {
        id.with_value(
            |id| match cursors.with_untracked(|cursors| cursors.last().copied()) {
                Some(before) => format!("/api/workflows/{id}/versions?before={before}"),
                None => format!("/api/workflows/{id}/versions"),
            },
        )
    });
    Effect::watch(
        move || version.get(),
        move |_, _, _| query.reload.run(()),
        false,
    );
    let turn = move |older| {
        if older {
            if let Some(before) = query
                .data
                .with_untracked(|data| data.as_ref().and_then(|data| data["next_before"].as_i64()))
            {
                cursors.update(|cursors| cursors.push(before));
            }
        } else {
            cursors.update(|cursors| {
                cursors.pop();
            });
        }
        query.data.set(None);
        query.reload.run(());
    };
    view! {
        <kit::Section title="Saved versions">
            <p class="k-field__hint">"Restore the graph as a new revision. The workflow name and runs already started stay unchanged."</p>
            <ReadError query label="Reload versions" />
            {move || match query.data.get() {
                Some(page) => view! { <kit::Card>{rows(&page["versions"]).iter().map(|row| {
                    let revision=number(&row["revision"]);
                    let graph=serde_json::to_string_pretty(&row["graph"]).unwrap_or_default();
                    let count=rows(&row["graph"]["nodes"]).len();
                    let entry=text(&row["graph"]["entry"]).to_owned();
                    let current=move || workflow.with(|workflow| workflow["revision"]==revision);
                    let restore=Callback::new(move |_| workflow.with_untracked(|workflow| {
                        let req=action(workflow,"restore",json!({"revision":workflow["revision"],"version":revision}));
                        kit::ask(Some(confirm),format!("Restore graph version {revision} as a new revision?"),
                            "Existing runs retain their saved graph.","Restore version",false,move || journal.submit(req.clone(),changed));
                    }));
                    view! {
                        <ui::Row title=format!("Version {revision}") meta=kit::content(move || view! {
                            <span>{format!("{count} steps")}</span><span>{format!("Start: {entry}")}</span>
                            <Show when=current>{kit::badge("neutral","Current")}</Show>
                        }) trailing=kit::content(move || view! {
                            <kit::Menu name=format!("Version {revision} actions") disabled=Signal::derive(move || current() || journal.locked())
                              items=vec![kit::MenuItem{label:format!("Restore version {revision}"),danger:false,action:restore}]>{kit::icon(kit::icons().more)}</kit::Menu>
                        })>
                            <kit::Disclosure title=format!("View graph version {revision}")>
                                {kit::code(format!("Graph version {revision}"),graph)}
                            </kit::Disclosure>
                        </ui::Row>
                    }
                }).collect_view()}</kit::Card> }.into_any(),
                None if !query.error.with(String::is_empty) => ().into_any(),
                None => kit::skeleton(3,"Loading versions...").into_any(),
            }}
            <div class="k-pager" hidden=move || cursors.with(Vec::is_empty) && query.data.with(|data| data.as_ref().is_none_or(|data| data["next_before"].is_null()))>
                <button type="button" class="k-icon-btn" aria-label="Newer versions" disabled=move || cursors.with(Vec::is_empty) on:click=move |_| turn(false)>{kit::icon(kit::icons().left)}</button>
                <button type="button" class="k-icon-btn" aria-label="Older versions" disabled=move || query.data.with(|data| data.as_ref().is_none_or(|data| data["next_before"].is_null()))
                    on:click=move |_| turn(true)>{kit::icon(kit::icons().right)}</button>
            </div>
        </kit::Section>
    }
}
