use crate::conversation::*;

pub(super) fn panel(chat: Chat) -> impl IntoView {
    let data = RwSignal::new(None::<Result<Value, String>>);
    let refresh = RwSignal::new(0_u32);
    let status = Memo::new(move |_| {
        chat.run.with(|id| {
            chat.latest.with(|turns| {
                turns
                    .iter()
                    .find(|turn| &turn.id == id)
                    .map(|turn| turn.status.clone())
            })
        })
    });
    files::watch(
        move || {
            status.track();
            let id = chat.run.get();
            if protocol::id(&id) {
                chat.api(&format!("/api/turns/{id}/inspect"))
            } else {
                String::new()
            }
        },
        refresh,
        data,
    );
    view! { <section class="run-inspector" aria-label="Run inspector">
        {move || match data.get() {
            None => files::loading("Loading run...").into_any(),
            Some(Err(error)) => files::retry(error, refresh).into_any(),
            Some(Ok(run)) => inspection(run).into_any(),
        }}
    </section> }
}

fn inspect_value(label: &'static str, text: String) -> impl IntoView {
    let snippet = text
        .chars()
        .take(640)
        .collect::<String>()
        .lines()
        .take(8)
        .collect::<Vec<_>>()
        .join("\n");
    let short = snippet.len() < text.len();
    let preview = if short {
        format!("{snippet}…")
    } else {
        text.clone()
    };
    let expanded = RwSignal::new(false);
    let id = uuid().unwrap_or_default();
    let controls = id.clone();
    view! { <div class="run-inspector__value">
        <div class="run-inspector__value-head"><strong>{label}</strong>
            {short.then(|| view! { <button type="button" class="link-btn link-btn--small" aria-expanded=move || expanded.get().to_string()
                aria-controls=controls on:click=move |_| expanded.update(|value| *value = !*value)>
                {move || if expanded.get() { "Collapse" } else { "Expand" }}<span class="sr-only">{format!(" {}", label.to_ascii_lowercase())}</span>
            </button> })}
        </div>
        <pre id=id><code>{move || if expanded.get() { text.clone() } else { preview.clone() }}</code></pre>
    </div> }
}

fn step_state(state: Option<&str>, run: &str) -> &'static str {
    match state.unwrap_or_default() {
        "completed" | "done" | "received" | "succeeded" => "Completed",
        "failed" | "error" | "uncertain" => "Failed",
        "declined" | "denied" | "rejected" => "Declined",
        "blocked" | "blocked_by_rule" => "Blocked by rule",
        "waiting" | "waiting_for_user" | "approval" | "paused" => "Waiting",
        "interrupted" | "aborted" => "Interrupted",
        "cancelled" | "canceled" | "closed" => "Stopped",
        _ => match run {
            "failed" => "Failed",
            "interrupted" => "Interrupted",
            "cancelled" => "Stopped",
            _ if matches!(state, Some("running" | "in_progress" | "inProgress")) => "Running",
            _ => "Pending",
        },
    }
}

fn duration(ms: f64) -> String {
    if ms < 1_000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", ms / 1_000.0)
    }
}

fn inspection(run: Value) -> impl IntoView {
    let status = run["status"].as_str().unwrap_or_default();
    let chevron = use_context::<Icons>().unwrap_or_default().next;
    let rows = |key: &str| run[key].as_array().into_iter().flatten();
    let judgments = rows("judgments").map(|judge| {
        let title = format!("Turn {}", judge["number"]);
        let met = judge["met"] == true || judge["met"] == 1;
        let reason = judge["reason"].as_str().unwrap_or_default().to_owned();
        view! { <li><details><summary><span class="appearance-icon" inner_html=chevron.clone()></span>
            <span>{title}</span><span class="run-inspector__state" data-state=met.then_some("Done")>{if met { "Met" } else { "More work" }}</span>
        </summary><div class="run-inspector__details"><p>{reason}</p></div></details></li> }
    }).collect::<Vec<_>>();
    let providers = rows("providers").map(|call| {
        let model = call["model"].as_str().unwrap_or_default().to_owned();
        let state = call["status"].as_str();
        let state = step_state(if status == "cancelled" && state == Some("interrupted") { Some("cancelled") } else { state }, status);
        let label = call["duration_ms"].as_f64().map_or_else(|| state.to_owned(), |ms| format!("{state} · {}", duration(ms)));
        let times = inspect_times(call["created"].as_str(), call["finished"].as_str());
        let tokens = [("input_tokens", "Input tokens"), ("cache_read_tokens", "Cached input tokens"), ("cache_write_tokens", "Cache write tokens"), ("output_tokens", "Output tokens"), ("total_tokens", "Total tokens")]
            .into_iter().filter_map(|(field, label)| call[field].as_u64().map(|value| view! { <dt>{label}</dt><dd>{value.to_string()}</dd> })).collect_view();
        view! { <li><details><summary><span class="appearance-icon" inner_html=chevron.clone()></span>
            <span>{model}</span><span class="run-inspector__state">{label}</span>
        </summary><div class="run-inspector__details"><dl>{times}{tokens}</dl></div></details></li> }
    }).collect::<Vec<_>>();
    let show_tool = |step: &&Value| {
        let name = step["name"].as_str().unwrap_or_default();
        let name = name.to_ascii_lowercase().replace(['_', '-', ' '], "");
        !matches!(
            name.as_str(),
            "" | "usermessage"
                | "agentmessage"
                | "assistantmessage"
                | "reasoning"
                | "plan"
                | "contextcompaction"
                | "verificationreminder"
        ) && step["id"] != "verification-reminder"
    };
    let mut tools = rows("tools").filter(show_tool).collect::<Vec<_>>();
    let mut matched = std::collections::HashSet::new();
    let mut steps = Vec::new();
    for step in rows("harness").filter(show_tool) {
        if !matched.insert(step["id"].as_str().unwrap_or_default()) {
            continue;
        }
        let index = tools
            .iter()
            .position(|tool| tool["id"] == step["id"])
            .or_else(|| {
                tools.iter().position(|tool| {
                    tool["name"]
                        .as_str()
                        .map(|name| name.trim_start_matches("mcp__minarbot__"))
                        == step["name"]
                            .as_str()
                            .map(|name| name.trim_start_matches("mcp__minarbot__"))
                })
            });
        steps.push((Some(step), index.map(|index| tools.remove(index))));
    }
    steps.extend(tools.into_iter().map(|tool| (None, Some(tool))));
    let last_failed = steps
        .iter()
        .rposition(|(native, tool)| inspection_step_state(*native, *tool, status) == "Failed");
    let steps = steps.into_iter().enumerate().map(|(index, (native, tool))| {
        let data = native.or(tool).unwrap_or(&Value::Null);
        let state = inspection_step_state(native, tool, status);
        let name = data["name"].as_str().unwrap_or_default();
        let title = data["title"].as_str().map(str::to_owned).unwrap_or_else(|| turn::step_title(name));
        let field = |key: &str| native.and_then(|value| value[key].as_str()).or_else(|| tool.and_then(|value| value[key].as_str()));
        let started = field("started");
        let ended = field("finished");
        let elapsed = started.zip(ended).map(|(start, end)| js_sys::Date::parse(end) - js_sys::Date::parse(start))
            .filter(|ms| ms.is_finite()).map_or_else(|| "Unavailable".into(), |ms| duration(ms.max(0.0)));
        let times = inspect_times(started, ended);
        let native = native.and_then(|value| value["state"].as_str()).map(str::to_owned);
        let name = name.to_owned();
        let arguments = field("arguments").map(|value| inspect_value("Arguments", value.to_owned()));
        let result = field("result").map(|value| inspect_value(if state == "Failed" { "Error" } else { "Result" }, value.to_owned()));
        view! { <li><details open=last_failed == Some(index)><summary><span class="appearance-icon" inner_html=chevron.clone()></span><span>{title}</span>
            <span class="run-inspector__state" data-state=state>{state}</span></summary><div class="run-inspector__details">
                <dl><dt>"Tool"</dt><dd><code>{name}</code></dd>
                {native.map(|state| view! { <dt>"Native state"</dt><dd><code>{state}</code></dd> })}
                {times}<dt>"Duration"</dt><dd>{elapsed}</dd></dl>
                {arguments}{result}
            </div></details></li> }
    }).collect::<Vec<_>>();
    let error = run["error"]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(|value| {
            inspect_value(
                if status == "cancelled" {
                    "Run stopped"
                } else {
                    "Run error"
                },
                value.to_owned(),
            )
        });
    let stderr = run["engineStderr"]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(|value| inspect_value("Engine stderr", value.to_owned()));
    let empty = error.is_none()
        && stderr.is_none()
        && steps.is_empty()
        && providers.is_empty()
        && judgments.is_empty();
    view! {
        {error}
        {(!judgments.is_empty()).then(|| view! { <section class="run-inspector__providers" aria-label="Goal judge">
            <h3>"Goal judge"</h3><ul class="run-inspector__list">{judgments}</ul></section> })}
        {(!steps.is_empty()).then(|| view! { <ul class="run-inspector__list" aria-label="Steps">{steps}</ul> })}
        {(!providers.is_empty()).then(|| view! { <section class="run-inspector__providers" aria-label="Provider calls">
            <h3>"Provider calls"</h3><ul class="run-inspector__list">{providers}</ul></section> })}
        {stderr}
        {empty.then(|| view! { <p role="status">"No run details"</p> })}
    }
}

fn inspection_step_state(
    native: Option<&Value>,
    tool: Option<&Value>,
    status: &str,
) -> &'static str {
    let failed = native.is_some_and(|step| step["failed"] == 1 || step["failed"] == true)
        || tool.is_some_and(|step| step["state"] == "failed");
    step_state(
        if failed {
            Some("failed")
        } else {
            native.or(tool).and_then(|step| step["state"].as_str())
        },
        status,
    )
}

fn inspect_times(started: Option<&str>, ended: Option<&str>) -> impl IntoView {
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"dateStyle".into(), &"short".into());
    let _ = js_sys::Reflect::set(&options, &"timeStyle".into(), &"medium".into());
    let time = |value: Option<&str>| {
        let Some(value) = value.filter(|value| js_sys::Date::parse(value).is_finite()) else {
            return "Unavailable".into_any();
        };
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(value));
        let text = String::from(date.to_locale_string("default", options.as_ref()));
        view! { <time datetime=value.to_owned()>{text}</time> }.into_any()
    };
    view! { <dt>"Started"</dt><dd>{time(started)}</dd><dt>"Ended"</dt><dd>{time(ended)}</dd> }
}
