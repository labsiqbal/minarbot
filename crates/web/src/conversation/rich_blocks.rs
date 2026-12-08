use super::*;
use serde_json::json;

#[derive(Clone, Deserialize)]
pub(super) struct ComponentReply {
    pub(super) tree: Tree,
    pub(super) data: std::collections::HashMap<String, Value>,
    pub(super) frame: Option<Reply>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Tree {
    pub(super) children: Vec<ComponentNode>,
}

#[derive(Clone, Deserialize)]
pub(super) struct ComponentNode {
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) title: String,
    pub(super) data: String,
}

pub(super) fn component_data(kind: String, title: String, data: Value) -> AnyView {
    match kind.as_str() {
        "metric" => view! { <strong class="component-metric">{data["value"].as_str().map(str::to_owned).unwrap_or_else(|| data["value"].to_string())}</strong><p class="component-detail">{data["detail"].as_str().map(str::to_owned)}</p> }.into_any(),
        "table" => view! {
            <div class="component-table" role="region" aria-label=title.clone() tabindex="0"><table><caption>{title.clone()}</caption>
                <thead><tr>{data["columns"].as_array().into_iter().flatten().filter_map(|value| value.as_str()).map(|value| view! { <th scope="col">{value.to_owned()}</th> }).collect_view()}</tr></thead>
                <tbody>{data["rows"].as_array().into_iter().flatten().map(|row| view! { <tr>{row.as_array().into_iter().flatten().map(|value| {
                    let text = value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string());
                    view! { <td>{text}</td> }
                }).collect_view()}</tr> }).collect_view()}</tbody>
            </table></div>
        }.into_any(),
        "timeline" => view! { <ol class="component-timeline" role="list">{data.as_array().into_iter().flatten().map(|value| view! {
            <li><strong>{value["label"].as_str().map(str::to_owned)}</strong><span>{value["when"].as_str().map(str::to_owned)}</span><p class="component-detail">{value["detail"].as_str().map(str::to_owned)}</p></li>
        }).collect_view()}</ol> }.into_any(),
        "bar" | "line" | "pie" => serde_json::from_value::<Vec<Point>>(data).ok().map(|points| chart(&kind, title, points)).into_any(),
        _ => ().into_any(),
    }
}

#[derive(Clone, Deserialize)]
struct FormField {
    name: String,
    label: String,
    #[serde(rename = "type")]
    kind: FieldKind,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    options: Vec<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum FieldKind {
    Text,
    Number,
    Boolean,
    Select,
}

pub fn form_reply(
    chat: Chat,
    value: Value,
    path: String,
    revision: u64,
    open: bool,
    state: String,
    (busy, error): (RwSignal<bool>, RwSignal<String>),
) -> impl IntoView {
    let label = value["actions"][0]["label"]
        .as_str()
        .unwrap_or("Submit")
        .to_owned();
    let Some(reply) = serde_json::from_value::<ComponentReply>(value).ok() else {
        return ().into_any();
    };
    let Some(node) = reply.tree.children.iter().find(|node| node.kind == "form") else {
        return ().into_any();
    };
    let Ok(fields) = serde_json::from_value::<Vec<FormField>>(
        reply.data.get(&node.data).cloned().unwrap_or_default(),
    ) else {
        return ().into_any();
    };
    let skip = path.clone();
    let submit_fields = fields.clone();
    let form = NodeRef::<leptos::html::Form>::new();
    view! {
        <h3 class="k-section__title">{node.title.clone()}</h3>
        <p class="component-detail" role="status" hidden=open>{state}</p>
        <form class="component-form k-stack" node_ref=form aria-label=node.title.clone() autocomplete="off" hidden=!open
            on:submit=move |event| {
                event.prevent_default();
                let Some(data) = form.get_untracked().and_then(|form| web_sys::FormData::new_with_form(&form).ok()) else { return };
                let values: serde_json::Map<String, Value> = submit_fields.iter().filter_map(|field| {
                    let raw = data.get(&field.name).as_string().unwrap_or_default();
                    let value = match field.kind {
                        FieldKind::Boolean => json!(data.has(&field.name)),
                        FieldKind::Number => json!(raw.parse::<f64>().ok().filter(|value| value.is_finite())?),
                        FieldKind::Select if raw.is_empty() => return None,
                        FieldKind::Select => json!(raw),
                        FieldKind::Text if raw.trim().is_empty() => return None,
                        FieldKind::Text => json!(raw.trim()),
                    };
                    Some((field.name.clone(), value))
                }).collect();
                controls::mutate(path.clone(), json!({"decision": "allow", "revision": revision, "values": values}), busy, error);
            }>
            <fieldset class="k-stack component-fields" disabled=move || busy.get() || chat.config.with_value(|c| c.archived)>
                <legend class="component-sr-only">{node.title.clone()}</legend>
                {fields.into_iter().map(|field| match field.kind {
                    FieldKind::Select => view! { <label class="k-field"><span class="k-field__label">{field.label}{(!field.required).then(|| view! { <span class="k-field__optional">"Optional"</span> })}</span>
                        <select class="k-input" name=field.name required=field.required>
                            <option value="">"Select…"</option>
                            {field.options.into_iter().map(|option| {
                                let value = option.clone();
                                view! { <option value=value>{option}</option> }
                            }).collect_view()}
                        </select></label> }.into_any(),
                    FieldKind::Boolean => view! { <label class="k-check component-checkbox"><input type="checkbox" name=field.name required=field.required />{field.label}{field.required.then(|| view! { <span class="component-detail" aria-hidden="true">"Required"</span> })}</label> }.into_any(),
                    kind => view! { <label class="k-field"><span class="k-field__label">{field.label}{(!field.required).then(|| view! { <span class="k-field__optional">"Optional"</span> })}</span>
                        <input type=if matches!(kind, FieldKind::Number) { "number" } else { "text" } class="k-input" name=field.name
                            required=field.required maxlength="1000" step="any" min="-1000000000000000" max="1000000000000000" />
                    </label> }.into_any(),
                }).collect_view()}
            </fieldset>
            <p class="message-error" role="alert" hidden=move || error.with(String::is_empty)>{error}</p>
            <div class="k-row-actions">
                <button type="button" class="k-btn k-btn--sm k-btn--secondary" disabled=move || busy.get() || chat.config.with_value(|c| c.archived)
                    on:click=move |_| controls::mutate(skip.clone(), json!({"decision": "deny", "revision": revision}), busy, error)>"Skip form"</button>
                <button type="submit" class="k-btn k-btn--sm k-btn--primary" disabled=move || busy.get() || chat.config.with_value(|c| c.archived)>{label}</button>
            </div>
        </form>
    }.into_any()
}

#[derive(Deserialize)]
struct Point {
    label: String,
    value: f64,
}

fn chart(kind: &str, title: String, points: Vec<Point>) -> impl IntoView {
    let low = points.iter().map(|p| p.value).fold(0., f64::min);
    let high = points.iter().map(|p| p.value).fold(0., f64::max);
    let high = if low == high { 1. } else { high };
    let range = high - low;
    let mut ticks = [low, (low + high) / 2., high, 0.].to_vec();
    ticks.sort_by(f64::total_cmp);
    ticks.dedup();
    let step = 364. / points.len().max(1) as f64;
    let x = |index| 54. + (index as f64 + 0.5) * step;
    let y = |value| 126. - (value - low) / range * 116.;
    let plot = if kind == "pie" {
        let total: f64 = points.iter().map(|p| p.value).sum();
        let mut offset = 0.;
        view! { <div class="component-pie" aria-hidden="true">
            <svg viewBox="0 0 100 100">{points.iter().enumerate().filter(|(_, point)| total > 0. && point.value > 0.).map(|(i, point)| {
                let length = point.value / total * 100.;
                let start = offset;
                offset += length;
                view! { <circle class=format!("component-palette-{}", i % 6) cx="50" cy="50" r="34" pathLength="100"
                    stroke-dasharray=format!("{length} {}", 100. - length) stroke-dashoffset=(-start).to_string() transform="rotate(-90 50 50)"></circle> }
            }).collect_view()}</svg>
            <ul>{points.iter().enumerate().map(|(i, point)| view! { <li><span class=format!("component-palette-{}", i % 6)></span>{point.label.clone()}</li> }).collect_view()}</ul>
        </div> }.into_any()
    } else {
        let width = (step * 0.58).min(34.);
        view! { <div class="component-cartesian" aria-hidden="true"><svg viewBox="0 0 426 152">
            {ticks.iter().map(|tick| view! {
                <line class=if *tick == 0. { "component-baseline" } else { "component-gridline" } x1="54" x2="418" y1=y(*tick).to_string() y2=y(*tick).to_string()></line>
            }).collect_view()}
            {if kind == "bar" {
                points.iter().enumerate().map(|(i, point)| view! {
                    <rect class="component-plot-fill" x=(x(i) - width / 2.).to_string() y=y(point.value).min(y(0.)).to_string()
                        width=width.to_string() height=(y(point.value) - y(0.)).abs().to_string() rx="2"></rect>
                }).collect_view().into_any()
            } else {
                let line = points.iter().enumerate().map(|(i, point)| format!("{},{}", x(i), y(point.value))).collect::<Vec<_>>().join(" ");
                view! { <polyline class="component-plot-line" points=line></polyline>
                    {points.iter().enumerate().map(|(i, point)| view! {
                        <circle class="component-plot-fill" cx=x(i).to_string() cy=y(point.value).to_string() r="3"></circle>
                    }).collect_view()}
                }.into_any()
            }}
        </svg>
            {ticks.into_iter().filter(|tick| *tick == 0. || (y(*tick) - y(0.)).abs() > 13.).map(|value| view! {
                <span class="component-axis-value" style:top=format!("{}%", y(value) / 152. * 100.)>{value.to_string()}</span>
            }).collect_view()}
            {(0..points.len().min(5)).map(|tick| {
                let index = (tick as f64 * (points.len() - 1) as f64 / (points.len().min(5) - 1).max(1) as f64).round() as usize;
                let point = &points[index];
                view! {
                <span class="component-axis-label" style:left=format!("{}%", x(index) / 426. * 100.)>{point.label.clone()}</span>
                }
            }).collect_view()}
        </div> }.into_any()
    };
    view! { {plot}
        <details class="component-chart-data">
            <summary>"View data"<span class="sr-only">{format!(" for {title}")}</span></summary>
            <div class="component-table" role="region" aria-label="Chart data" tabindex="0">
                <table><caption>{format!("{title} data")}</caption><thead><tr><th scope="col">"Label"</th><th scope="col">"Value"</th></tr></thead>
                    <tbody>{points.into_iter().map(|p| view! { <tr><th scope="row">{p.label}</th><td>{p.value.to_string()}</td></tr> }).collect_view()}</tbody>
                </table>
            </div>
        </details>
    }
}
