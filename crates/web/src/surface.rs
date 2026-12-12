//! A2UI v1.0 surfaces from the basic catalog, rendered with Minarbot's kit.
//! The server checks every surface before it is stored; this renderer still
//! skips anything it does not understand instead of failing the reply.

use leptos::prelude::*;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

mod icons;

/// What the user did: the pressed button's action and the data model.
pub type Press = Callback<Value>;

#[derive(Clone, Copy)]
struct Ctx {
    components: StoredValue<HashMap<String, Value>>,
    data: RwSignal<Value>,
    /// Whether agent buttons can be pressed now.
    live: Signal<bool>,
    press: Option<Press>,
}

/// Renders `surface` (`surfaceId`, `components`, `dataModel`,
/// `sendDataModel`). Without `press` the surface is shown read-only.
pub fn view(surface: &Value, press: Option<Press>, live: Signal<bool>) -> AnyView {
    let components: HashMap<String, Value> = surface["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c["id"].as_str()?.to_owned(), c.clone())))
        .collect();
    if components
        .values()
        .any(|c| c["component"] == "TextField" && c["variant"] == "obscured")
    {
        return view! { <p class="k-muted">"This form can’t collect private details. Ask for a private request in chat."</p> }.into_any();
    }
    if !components.contains_key("root") {
        return ().into_any();
    }
    let ctx = Ctx {
        components: StoredValue::new(components),
        data: RwSignal::new(surface["dataModel"].clone()),
        live,
        press,
    };
    let label = surface["surfaceId"]
        .as_str()
        .unwrap_or("Surface")
        .to_owned();
    view! {
        <div class="a2ui-surface" role="group" aria-label=label inert=move || press.is_some() && !live.get()>
            {node(ctx, "root".into(), String::new(), 0)}
        </div>
    }
    .into_any()
}

/// The absolute JSON pointer for `path` inside the template item `scope`.
fn absolute(path: &str, scope: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else if path.is_empty() {
        scope.to_owned()
    } else {
        format!("{scope}/{path}")
    }
}

fn get(data: &Value, pointer: &str) -> Value {
    if pointer.is_empty() || pointer == "/" {
        return data.clone();
    }
    data.pointer(pointer).cloned().unwrap_or(Value::Null)
}

fn set(data: &mut Value, pointer: &str, value: Value) {
    let mut node = data;
    for token in pointer.trim_start_matches('/').split('/') {
        let token = token.replace("~1", "/").replace("~0", "~");
        if let Value::Array(items) = node {
            match token.parse::<usize>().ok().filter(|i| *i < items.len()) {
                Some(index) => node = &mut items[index],
                None => return,
            }
            continue;
        }
        if !node.is_object() {
            *node = json!({});
        }
        let Value::Object(map) = node else { return };
        node = map.entry(token).or_insert(Value::Null);
    }
    *node = value;
}

/// A number as JSON, whole numbers as integers so they read as `5`, not `5.0`.
fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

fn display(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `${path}` interpolation for `formatString`; `\${` stays literal.
fn interpolate(template: &str, data: &Value, scope: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        if rest[..start].ends_with('\\') {
            out.push_str(&rest[..start - 1]);
            out.push_str("${");
            rest = &rest[start + 2..];
            continue;
        }
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let path = rest[start + 2..start + end].trim();
        out.push_str(&display(&get(data, &absolute(path, scope))));
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

/// A property's current value: a literal, a bound path or a formatted string.
fn resolve(value: &Value, data: &Value, scope: &str) -> Value {
    if let Some(path) = value.get("@path").and_then(Value::as_str) {
        return get(data, &absolute(path, scope));
    }
    if value.get("@call").and_then(Value::as_str) == Some("formatString") {
        let template = value["args"]["value"].as_str().unwrap_or_default();
        return Value::String(interpolate(template, data, scope));
    }
    value.clone()
}

/// The pointer a two-way input writes to, when its value is bound.
fn bound(value: &Value, scope: &str) -> Option<String> {
    value
        .get("@path")
        .and_then(Value::as_str)
        .map(|path| absolute(path, scope))
}

fn input_binding(ctx: Ctx, value: &Value, id: &str, scope: &str) -> (Value, Option<String>) {
    if let Some(pointer) = bound(value, scope) {
        return (value.clone(), Some(pointer));
    }
    if id.is_empty() {
        return (value.clone(), None);
    }
    let pointer = absolute(id, scope);
    if !value.is_null() {
        ctx.data.update_untracked(|data| {
            if get(data, &pointer).is_null() {
                set(data, &pointer, value.clone());
            }
        });
    }
    (json!({"@path": pointer}), Some(pointer))
}

impl Ctx {
    fn read(
        self,
        value: Value,
        scope: String,
    ) -> impl Fn() -> Value + Copy + Send + Sync + 'static {
        let value = StoredValue::new((value, scope));
        move || {
            value.with_value(|(value, scope)| self.data.with(|data| resolve(value, data, scope)))
        }
    }

    fn text(self, value: &Value, scope: &str) -> Signal<String> {
        let read = self.read(value.clone(), scope.to_owned());
        Signal::derive(move || display(&read()))
    }

    fn write(self, pointer: Option<String>, value: Value) {
        if let Some(pointer) = pointer {
            self.data.update(|data| set(data, &pointer, value));
        }
    }
}

fn node(ctx: Ctx, id: String, scope: String, depth: usize) -> AnyView {
    let Some(c) = ctx.components.with_value(|all| all.get(&id).cloned()) else {
        return view! { <span class="a2ui-missing" aria-hidden="true"></span> }.into_any();
    };
    if depth > 24 {
        return ().into_any();
    }
    let child = {
        let scope = scope.clone();
        move |id: &Value| {
            id.as_str()
                .map(|id| node(ctx, id.to_owned(), scope.clone(), depth + 1))
        }
    };
    let label = c.get("label").map(|label| ctx.text(label, &scope));
    let kind = c["component"].as_str().unwrap_or_default();
    let dom_id = format!("a2ui-{}-{}", id, scope.replace('/', "-"));
    match kind {
        "Text" => {
            let text = ctx.text(&c["text"], &scope);
            let variant = c["variant"].as_str().unwrap_or("body").to_owned();
            // h1 to h5 head the surface, which sits under the conversation's
            // own headings, so each is announced one level deeper.
            let level = ["h1", "h2", "h3", "h4", "h5"]
                .iter()
                .position(|heading| *heading == variant)
                .map(|index| index + 2);
            view! {
                <p class="a2ui-text" data-variant=variant role=level.map(|_| "heading")
                    attr:aria-level=level>{text}</p>
            }
            .into_any()
        }
        "Image" => {
            let url = ctx.text(&c["url"], &scope);
            let alt = c.get("description").map(|d| ctx.text(d, &scope));
            let variant = c["variant"].as_str().unwrap_or("mediumFeature").to_owned();
            let fit = c["fit"].as_str().unwrap_or("fill").to_owned();
            view! {
                <Show when=move || url.with(|url| url.starts_with("https://"))>
                    <img class="a2ui-image" data-variant=variant.clone() data-fit=fit.clone() src=url
                        alt=move || alt.map(|alt| alt.get()).unwrap_or_default() loading="lazy" referrerpolicy="no-referrer" />
                </Show>
            }
            .into_any()
        }
        "Icon" => icon(ctx, &c["name"], &scope),
        "Row" | "Column" | "List" => {
            let horizontal = kind == "Row" || c["direction"] == "horizontal";
            let justify = c["justify"].as_str().unwrap_or("start").to_owned();
            let align = c["align"].as_str().unwrap_or("stretch").to_owned();
            view! {
                <div class="a2ui-flex" class:is-row=horizontal class:is-list=kind == "List"
                    data-justify=justify data-align=align role=(kind == "List").then_some("list")>
                    {children(ctx, &c["children"], &scope, depth, kind == "List")}
                </div>
            }
            .into_any()
        }
        "Card" => view! { <div class="a2ui-card k-card">{child(&c["child"])}</div> }.into_any(),
        "Divider" => {
            let vertical = c["axis"] == "vertical";
            view! { <hr class="a2ui-divider" class:is-vertical=vertical aria-orientation=if vertical { "vertical" } else { "horizontal" } /> }
                .into_any()
        }
        "Tabs" => tabs(ctx, &c, &scope, depth, &dom_id),
        "Button" => button(ctx, &c, id, scope.clone(), child(&c["child"])),
        "TextField" => {
            let (bound_val, pointer) = input_binding(ctx, &c["value"], &id, &scope);
            let value = ctx.text(&bound_val, &scope);
            let variant = c["variant"].as_str().unwrap_or("shortText");
            let placeholder = c.get("placeholder").map(|p| ctx.text(p, &scope));
            let is_number = variant == "number";
            let input = move |event| {
                let raw = event_target_value(&event);
                let value = match raw.parse::<f64>() {
                    Ok(n) if is_number => number(n),
                    _ => json!(raw),
                };
                ctx.write(pointer.clone(), value);
            };
            let placeholder = move || placeholder.map(|p| p.get()).unwrap_or_default();
            let field = if variant == "longText" {
                view! { <textarea class="k-input a2ui-textarea" id=dom_id.clone() rows="3" maxlength="4000"
                    placeholder=placeholder prop:value=value on:input=input></textarea> }
                .into_any()
            } else {
                let kind = match variant {
                    "number" => "number",
                    _ => "text",
                };
                view! { <input class="k-input" id=dom_id.clone() type=kind maxlength="1000" step="any" autocomplete="off"
                    placeholder=placeholder prop:value=value on:input=input /> }
                .into_any()
            };
            view! {
                <div class="k-field a2ui-field">
                    <label class="k-field__label" for=dom_id>{label}</label>
                    {field}
                </div>
            }
            .into_any()
        }
        "CheckBox" => {
            let (bound_val, pointer) = input_binding(ctx, &c["value"], &id, &scope);
            let read = ctx.read(bound_val, scope.clone());
            view! {
                <label class="k-check a2ui-check">
                    <input type="checkbox" class="connection-checkbox k-check__box" prop:checked=move || read() == true
                        on:change=move |event| ctx.write(pointer.clone(), json!(event_target_checked(&event))) />
                    <span class="k-check__text"><span class="k-check__label">{label}</span></span>
                </label>
            }
            .into_any()
        }
        "ChoicePicker" => choices(ctx, &c, &id, &scope, label, &dom_id),
        "Slider" => {
            let (bound_val, pointer) = input_binding(ctx, &c["value"], &id, &scope);
            let read = ctx.read(bound_val, scope.clone());
            let min = c["min"].as_f64().unwrap_or(0.0);
            let max = c["max"].as_f64().unwrap_or(100.0);
            let step = c["steps"]
                .as_f64()
                .filter(|steps| *steps >= 1.0)
                .map_or("any".to_owned(), |steps| ((max - min) / steps).to_string());
            view! {
                <div class="k-field a2ui-field">
                    <label class="k-field__label" for=dom_id.clone()>{label}</label>
                    <div class="a2ui-slider">
                        <input type="range" id=dom_id min=min max=max step=step
                            prop:value=move || read().as_f64().unwrap_or(min).to_string()
                            on:input=move |event| {
                                if let Ok(n) = event_target_value(&event).parse::<f64>() { ctx.write(pointer.clone(), number(n)); }
                            } />
                        <output class="settings-fact">{move || display(&read())}</output>
                    </div>
                </div>
            }
            .into_any()
        }
        "DateTimeInput" => {
            let (bound_val, pointer) = input_binding(ctx, &c["value"], &id, &scope);
            let value = ctx.text(&bound_val, &scope);
            let kind = match (c["enableDate"] == true, c["enableTime"] == true) {
                (true, false) => "date",
                (false, true) => "time",
                _ => "datetime-local",
            };
            let min = c.get("min").map(|v| ctx.text(v, &scope));
            let max = c.get("max").map(|v| ctx.text(v, &scope));
            view! {
                <div class="k-field a2ui-field">
                    <label class="k-field__label" for=dom_id.clone()>{label}</label>
                    <input class="k-input" id=dom_id type=kind prop:value=value
                        min=move || min.map(|v| v.get()) max=move || max.map(|v| v.get())
                        on:input=move |event| ctx.write(pointer.clone(), json!(event_target_value(&event))) />
                </div>
            }
            .into_any()
        }
        _ => ().into_any(),
    }
}

fn children(ctx: Ctx, value: &Value, scope: &str, depth: usize, list: bool) -> AnyView {
    let item = move |id: String, scope: String| {
        let weight = ctx
            .components
            .with_value(|all| all.get(&id).and_then(|c| c["weight"].as_f64()));
        let view = node(ctx, id, scope, depth + 1);
        match (weight, list) {
            (Some(weight), _) => {
                view! { <div class="a2ui-weighted" style:flex-grow=weight.to_string()>{view}</div> }
                    .into_any()
            }
            (None, true) => view! { <div role="listitem">{view}</div> }.into_any(),
            (None, false) => view,
        }
    };
    if let Some(ids) = value.as_array() {
        return ids
            .iter()
            .filter_map(Value::as_str)
            .map(|id| item(id.to_owned(), scope.to_owned()))
            .collect_view()
            .into_any();
    }
    // A template repeats one component per item of the data array.
    let template = value["componentId"].as_str().unwrap_or_default().to_owned();
    let path = absolute(value["path"].as_str().unwrap_or_default(), scope);
    let items = {
        let path = path.clone();
        Memo::new(move |_| {
            ctx.data
                .with(|data| get(data, &path).as_array().map_or(0, Vec::len))
        })
    };
    (move || {
        (0..items.get().min(200))
            .map(|index| item(template.clone(), format!("{path}/{index}")))
            .collect_view()
    })
    .into_any()
}

fn tabs(ctx: Ctx, c: &Value, scope: &str, depth: usize, dom_id: &str) -> AnyView {
    let tabs: Vec<(Signal<String>, String)> = c["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tab| {
            Some((
                ctx.text(&tab["title"], scope),
                tab["child"].as_str()?.to_owned(),
            ))
        })
        .collect();
    let selected = RwSignal::new(0usize);
    let panels = tabs
        .iter()
        .map(|(_, child)| child.clone())
        .collect::<Vec<_>>();
    let (scope, dom_id) = (scope.to_owned(), dom_id.to_owned());
    let panel_id = format!("{dom_id}-panel");
    view! {
        <div class="a2ui-tabs">
            <div class="a2ui-tablist" role="tablist">
                {tabs.into_iter().enumerate().map(|(index, (title, _))| view! {
                    <button type="button" role="tab" class="a2ui-tab" id=format!("{dom_id}-tab-{index}")
                        aria-controls=panel_id.clone() aria-selected=move || (selected.get() == index).to_string()
                        tabindex=move || if selected.get() == index { "0" } else { "-1" }
                        on:click=move |_| selected.set(index)>{title}</button>
                }).collect_view()}
            </div>
            <div class="a2ui-tabpanel" role="tabpanel" id=panel_id.clone()
                aria-labelledby=move || format!("{dom_id}-tab-{}", selected.get())>
                {move || panels.get(selected.get()).map(|child| node(ctx, child.clone(), scope.clone(), depth + 1))}
            </div>
        </div>
    }
    .into_any()
}

fn choices(
    ctx: Ctx,
    c: &Value,
    id: &str,
    scope: &str,
    label: Option<Signal<String>>,
    dom_id: &str,
) -> AnyView {
    let (bound_val, pointer) = input_binding(ctx, &c["value"], id, scope);
    let read = ctx.read(bound_val, scope.to_owned());
    let multiple = c["variant"] == "multipleSelection";
    let chips = c["displayStyle"] == "chips";
    let chosen = move || -> Vec<String> {
        read()
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let pick = move |value: String, on: bool| {
        let mut next = if multiple { chosen() } else { Vec::new() };
        next.retain(|item| *item != value);
        if on {
            next.push(value);
        }
        ctx.write(pointer.clone(), json!(next));
    };
    let name = dom_id.to_owned();
    let options = c["options"].as_array().cloned().unwrap_or_default();
    let options = options.into_iter().filter_map(|option| {
        let value = option["value"].as_str()?.to_owned();
        let text = ctx.text(&option["label"], scope);
        let selected = {
            let value = value.clone();
            Signal::derive(move || chosen().contains(&value))
        };
        let pick = pick.clone();
        Some(if chips {
            view! {
                <button type="button" class="a2ui-chip" aria-pressed=move || selected.get().to_string()
                    on:click=move |_| pick(value.clone(), !selected.get_untracked())>
                    <svg class="a2ui-chip__check" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5"
                        stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5" /></svg>
                    {text}
                </button>
            }
            .into_any()
        } else {
            view! {
                <label class="k-check a2ui-check">
                    <input type=if multiple { "checkbox" } else { "radio" } name=name.clone() class="connection-checkbox k-check__box"
                        prop:checked=selected on:change=move |event| pick(value.clone(), event_target_checked(&event)) />
                    <span class="k-check__text"><span class="k-check__label">{text}</span></span>
                </label>
            }
            .into_any()
        })
    });
    view! {
        <fieldset class="a2ui-choices" class:is-chips=chips>
            <legend class="k-field__label">{label}</legend>
            <div class="a2ui-choice-list">{options.collect_view()}</div>
        </fieldset>
    }
    .into_any()
}

fn button(ctx: Ctx, c: &Value, id: String, scope: String, child: Option<AnyView>) -> AnyView {
    let variant = match c["variant"].as_str() {
        Some("primary") => "k-btn--brand",
        Some("borderless") => "k-btn--ghost is-borderless",
        _ => "k-btn--secondary",
    };
    let action = c["action"].clone();
    let event = action["event"].is_object();
    let press = move |_| {
        if let Some(open) = action.get("functionCall") {
            let url = ctx
                .data
                .with_untracked(|data| display(&resolve(&open["args"]["url"], data, &scope)));
            if url.starts_with("https://") {
                let _ = window().open_with_url_and_target_and_features(
                    &url,
                    "_blank",
                    "noopener,noreferrer",
                );
            }
            return;
        }
        let Some(press) = ctx.press else { return };
        let context: Map<String, Value> = action["event"]["context"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                (
                    key.clone(),
                    ctx.data.with_untracked(|data| resolve(value, data, &scope)),
                )
            })
            .collect();
        // The data model always goes along so the sent surface keeps the
        // user's values; the agent receives it only with `sendDataModel`.
        press.run(json!({"action": {"name": action["event"]["name"], "sourceComponentId": id, "context": context},
            "dataModel": ctx.data.get_untracked()}));
    };
    let disabled = move || event && (ctx.press.is_none() || !ctx.live.get());
    view! {
        <button type="button" class=format!("k-btn k-btn--md {variant} a2ui-button") disabled=disabled on:click=press>
            {child}
        </button>
    }
    .into_any()
}

fn icon(ctx: Ctx, name: &Value, scope: &str) -> AnyView {
    if let Some(path) = name.get("svgPath").and_then(Value::as_str) {
        let path = path.to_owned();
        return view! {
            <svg class="a2ui-icon" viewBox="0 0 24 24" aria-hidden="true"><path d=path fill="currentColor" /></svg>
        }
        .into_any();
    }
    let name = ctx.text(name, scope);
    view! {
        <svg class="a2ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
            stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
            inner_html=move || icons::svg(&name.get()).unwrap_or_default()></svg>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_resolve_inside_templates_and_format_strings() {
        let data = json!({"user": {"name": "Ada"}, "people": [{"name": "Lin", "age": 3}]});
        assert_eq!(get(&data, &absolute("name", "/people/0")), json!("Lin"));
        assert_eq!(
            resolve(&json!({"@path": "/user/name"}), &data, ""),
            json!("Ada")
        );
        let format =
            json!({"@call": "formatString", "args": {"value": "Hi ${/user/name}, ${age} \\${x}"}});
        assert_eq!(
            resolve(&format, &data, "/people/0"),
            json!("Hi Ada, 3 ${x}")
        );
    }

    #[test]
    fn whole_numbers_stay_integers() {
        assert_eq!(number(5.0), json!(5));
        assert_eq!(number(2.5), json!(2.5));
    }

    #[test]
    fn writes_create_missing_objects() {
        let mut data = json!({"list": [1]});
        set(&mut data, "/form/city", json!("Bandung"));
        set(&mut data, "/list/0", json!(2));
        set(&mut data, "/list/5", json!(9));
        assert_eq!(data, json!({"list": [2], "form": {"city": "Bandung"}}));
    }
}
