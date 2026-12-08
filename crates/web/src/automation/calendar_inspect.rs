use super::*;

fn inspect_state(state: &str, run: &str) -> &'static str {
    match (state, run) {
        ("completed" | "done" | "received" | "succeeded", _) => "Completed",
        ("failed" | "error" | "uncertain", _) => "Failed",
        ("declined" | "denied" | "rejected", _) => "Declined",
        ("waiting" | "waiting_for_user" | "approval" | "paused", _) => "Waiting",
        ("cancelled" | "canceled" | "closed", _) | ("interrupted", "cancelled") => "Stopped",
        ("interrupted" | "aborted", _) => "Interrupted",
        (_, "failed") => "Failed",
        (_, "interrupted") => "Interrupted",
        (_, "cancelled") => "Stopped",
        ("running" | "in_progress" | "inProgress", _) => "Running",
        _ => "Pending",
    }
}

pub(super) fn routine_run_details(id: String) -> impl IntoView {
    let query = ui::query::<Value>(move || format!("/api/turns/{id}/inspect"));
    query.poll(1200, || true);
    view! {
        <div class="right-panel__body run-inspector">
            <ReadError query />
            {move || match query.data.get() {
                Some(run) => {
                    let native=rows(&run["harness"]);
                    let tools=rows(&run["tools"]);
                    let judgments=rows(&run["judgments"]);
                    let providers=rows(&run["providers"]);
                    let summary=judgments.is_empty() && providers.is_empty() && native.is_empty() && tools.is_empty()
                        && run["engineStderr"].is_null() && run["error"].is_null();
                    view! {
                        {run["error"].as_str().map(str::to_owned).map(|error| view! { <kit::Alert tone="error">{error}</kit::Alert> })}
                        {(!judgments.is_empty()).then(|| view! {
                            <section class="run-inspector__providers" aria-label="Goal judge"><h3>"Goal judge"</h3><ul class="run-inspector__list">
                                {judgments.iter().map(|judge| view! {
                                    <li><details><summary><ui::Icon name="chevron-right" /><span>{format!("Turn {}",number(&judge["number"]))}</span>
                                        <span class="run-inspector__state">{if enabled(&judge["met"]) {"Met"} else {"More work"}}</span>
                                    </summary><div class="run-inspector__details"><p>{text(&judge["reason"]).to_owned()}</p></div></details></li>
                                }).collect_view()}
                            </ul></section>
                        })}
                        {(!(native.is_empty() && tools.is_empty())).then(|| view! {
                            <ul class="run-inspector__list" aria-label="Steps">
                                {tools.iter().filter(|tool| !native.iter().any(|step| step["id"]==tool["id"])).chain(native).map(|step| {
                                    let label=step["title"].as_str().unwrap_or_else(||text(&step["name"])).to_owned();
                                    let state=inspect_state(if enabled(&step["failed"]) {"failed"} else {text(&step["state"])}, text(&run["status"]));
                                    let failed = state == "Failed";
                                    view! {
                                        <li><details><summary><ui::Icon name="chevron-right" /><span>{label}</span><span class="run-inspector__state" data-state=failed.then_some("Failed")>{state}</span></summary>
                                            <div class="run-inspector__details">
                                                <dl><dt>"Tool"</dt><dd>{text(&step["name"]).to_owned()}</dd>
                                                  <dt>"Started"</dt><dd>{inspect_time(&step["started"])}</dd>
                                                  <dt>"Ended"</dt><dd>{inspect_time(&step["finished"])}</dd></dl>
                                                {inspect_value("Arguments",&step["arguments"])}{inspect_value("Result",&step["result"])}
                                            </div>
                                        </details></li>
                                    }
                                }).collect_view()}
                            </ul>
                        })}
                        {(!providers.is_empty()).then(|| view! {
                            <section class="run-inspector__providers" aria-label="Provider calls"><h3>"Provider calls"</h3><ul class="run-inspector__list">
                                {providers.iter().map(|call| {
                                    let duration=call["duration_ms"].as_i64().map(|duration| if duration<1000 {format!(" · {duration} ms")}
                                        else {format!(" · {:.2} s",duration as f64 / 1000.0)}).unwrap_or_default();
                                    view! { <li><details><summary><ui::Icon name="chevron-right" /><span>{text(&call["model"]).to_owned()}</span>
                                        <span class="run-inspector__state">{format!("{}{duration}",inspect_state(text(&call["status"]), text(&run["status"])))}</span>
                                    </summary><div class="run-inspector__details"><dl>
                                        <dt>"Started"</dt><dd>{inspect_time(&call["created"])}</dd>
                                        <dt>"Ended"</dt><dd>{inspect_time(&call["finished"])}</dd>
                                        {[("input_tokens","Input tokens"),("cache_read_tokens","Cached input tokens"),("cache_write_tokens","Cache write tokens"),("output_tokens","Output tokens"),("total_tokens","Total tokens")].into_iter()
                                            .filter_map(|(key,label)| call[key].as_i64().map(|tokens| view! { <dt>{label}</dt><dd>{tokens}</dd> })).collect_view()}
                                    </dl></div></details></li> }
                                }).collect_view()}
                            </ul></section>
                        })}
                        {inspect_value("Engine stderr",&run["engineStderr"])}
                        {summary.then(|| view! { <p role="status">"No run details"</p> })}
                    }.into_any()
                }
                None if !query.error.with(String::is_empty) => ().into_any(),
                None=>kit::skeleton(3,"Loading run inspector...").into_any(),
            }}
        </div>
    }
}

fn inspect_time(value: &Value) -> String {
    let at = js_sys::Date::parse(text(value));
    if at.is_finite() {
        schedule::format(
            at as i64,
            "en-US",
            &[("dateStyle", "short"), ("timeStyle", "medium")],
        )
    } else {
        "Unavailable".into()
    }
}

fn inspect_value(label: &'static str, value: &Value) -> impl IntoView {
    value.as_str().filter(|value| !value.is_empty()).map(|value| {
        let full=value.to_owned();
        let preview=full.chars().take(640).collect::<String>().lines().take(8).collect::<Vec<_>>().join("\n");
        let expanded=RwSignal::new(false);
        let truncated=preview.len()<full.len();
        view! {
            <div class="run-inspector__value">
                <div class="run-inspector__value-head"><strong>{label}</strong>
                    {truncated.then(|| view! { <button type="button" class="link-btn link-btn--small" aria-expanded=move || expanded.get().to_string()
                        on:click=move |_| expanded.update(|value| *value = !*value)>{move || if expanded.get() {"Collapse"}else{"Expand"}}
                        <span class="sr-only">{format!(" {}",label.to_lowercase())}</span></button> })}
                </div>
                <pre><code>{move || if expanded.get() || !truncated {full.clone()}else{format!("{preview}…")}}</code></pre>
            </div>
        }
    })
}
