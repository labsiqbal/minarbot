//! `show_surface`: an A2UI v1.0 surface built from the basic catalog and
//! rendered natively. A surface with an agent button keeps the tool call open
//! until the user presses one, the way a form does.

use super::components::{available, deliver, settle, title_ok, without_secrets};
use super::*;
use crate::data::{closed, iso};
use std::collections::{HashMap, HashSet};

/// The only catalog Minarbot renders.
pub const CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
const MAX_BYTES: usize = 24_000;
const MAX_COMPONENTS: usize = 120;
const MAX_DEPTH: usize = 24;
const MAX_ANSWER_BYTES: usize = 16_000;

pub fn spec() -> Value {
    json!({"type":"function","function":{
        "name":"show_surface",
        "description":"Show an interactive A2UI v1.0 surface in the conversation. Send messages: a createSurface {surfaceId, components, dataModel?, sendDataModel?}, optionally followed by updateComponents and updateDataModel for the same surface; each message is {version:'1.0', <type>:{...}}. Components are a flat list of {id, component, ...props}: exactly one has id 'root', ids are letters, digits and underscores, and children are id lists or a {componentId, path} template over a data array. Bind a value with {'@path':'/a/b'} (relative inside templates) or {'@call':'formatString','args':{'value':'Hi ${/name}'}}. Components: Text{text,variant:h1|h2|h3|h4|h5|body|caption}; Image{url (https),description,fit,variant}; Icon{name}; Row and Column{children,justify,align}, whose children may set weight; List{children,direction}; Card{child}; Tabs{tabs:[{title,child}]}; Divider{axis}; Button{child,variant:default|primary|borderless,action:{event:{name,context}} or {functionCall:{'@call':'openUrl',args:{url}}}}; TextField{label,value,placeholder,variant:shortText|longText|number}; CheckBox{label,value}; ChoicePicker{label,options:[{label,value}],value (string list),variant:mutuallyExclusive|multipleSelection,displayStyle:checkbox|chips}; Slider{label,min,max,steps,value}; DateTimeInput{label,value,enableDate,enableTime}. Bind input values to paths so a button's context can read them. With an event button the tool waits for the user and returns {status:'action',action:{name,surfaceId,sourceComponentId,timestamp,context}} (plus dataModel when sendDataModel is true), or status 'dismissed' or 'expired'. Without one it returns status 'rendered'. Use a surface when choosing or filling something in is easier than typing. Never request secrets.",
        "parameters":{"type":"object","properties":{"messages":{"type":"array","minItems":1,"maxItems":12,"items":{"type":"object"}}},"required":["messages"],"additionalProperties":false}
    }})
}

/// A surface after its messages are applied.
pub(crate) struct Surface {
    id: String,
    components: Vec<Value>,
    data: Value,
    send_data: bool,
}

#[derive(Clone, Copy)]
enum Prop {
    Text,
    Number,
    Bool,
    Strings,
    Enum(&'static [&'static str]),
    Child,
    Children,
    Tabs,
    Options,
    Action,
    Url,
    Icon,
    Literal,
}

const JUSTIFY: &[&str] = &[
    "start",
    "center",
    "end",
    "spaceBetween",
    "spaceAround",
    "spaceEvenly",
    "stretch",
];
const ALIGN: &[&str] = &["start", "center", "end", "stretch"];

/// Each component's properties and whether they are required.
fn catalog(component: &str) -> Option<&'static [(&'static str, Prop, bool)]> {
    use Prop::*;
    Some(match component {
        "Text" => &[
            ("text", Text, true),
            (
                "variant",
                Enum(&["h1", "h2", "h3", "h4", "h5", "body", "caption"]),
                false,
            ),
        ],
        "Image" => &[
            ("url", Url, true),
            ("description", Text, false),
            (
                "fit",
                Enum(&["contain", "cover", "fill", "none", "scaleDown"]),
                false,
            ),
            (
                "variant",
                Enum(&[
                    "icon",
                    "avatar",
                    "smallFeature",
                    "mediumFeature",
                    "largeFeature",
                    "header",
                ]),
                false,
            ),
        ],
        "Icon" => &[("name", Icon, true)],
        "Row" | "Column" => &[
            ("children", Children, true),
            ("justify", Enum(JUSTIFY), false),
            ("align", Enum(ALIGN), false),
        ],
        "List" => &[
            ("children", Children, true),
            ("direction", Enum(&["vertical", "horizontal"]), false),
            ("align", Enum(ALIGN), false),
        ],
        "Card" => &[("child", Child, true)],
        "Tabs" => &[("tabs", Tabs, true)],
        "Divider" => &[("axis", Enum(&["horizontal", "vertical"]), false)],
        "Button" => &[
            ("child", Child, true),
            ("action", Action, true),
            (
                "variant",
                Enum(&["default", "primary", "borderless"]),
                false,
            ),
        ],
        "TextField" => &[
            ("label", Text, true),
            ("value", Text, true),
            ("placeholder", Text, false),
            ("variant", Enum(&["longText", "number", "shortText"]), false),
        ],
        "CheckBox" => &[("label", Text, true), ("value", Bool, true)],
        "ChoicePicker" => &[
            ("options", Options, true),
            ("value", Strings, true),
            ("label", Text, false),
            (
                "variant",
                Enum(&["multipleSelection", "mutuallyExclusive"]),
                false,
            ),
            ("displayStyle", Enum(&["checkbox", "chips"]), false),
            ("filterable", Literal, false),
        ],
        "Slider" => &[
            ("max", Literal, true),
            ("value", Number, true),
            ("min", Literal, false),
            ("steps", Literal, false),
            ("label", Text, false),
        ],
        "DateTimeInput" => &[
            ("value", Text, true),
            ("enableDate", Literal, false),
            ("enableTime", Literal, false),
            ("min", Text, false),
            ("max", Text, false),
            ("label", Text, false),
        ],
        _ => return None,
    })
}

fn invalid(message: impl Into<String>) -> Failure {
    error(400, message)
}

pub(crate) fn identifier(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= 64
        && chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn binding(value: &Value) -> bool {
    closed(value, &["@path"])
        && value["@path"]
            .as_str()
            .is_some_and(|path| path.len() <= 200 && !path.chars().any(char::is_control))
}

fn format_call(value: &Value) -> bool {
    closed(value, &["@call", "args"])
        && value["@call"] == "formatString"
        && closed(&value["args"], &["value"])
        && value["args"]["value"]
            .as_str()
            .is_some_and(|text| text.len() <= 4000)
}

fn plain(text: &str, limit: usize) -> bool {
    text.len() <= limit
        && !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
}

fn svg_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4000
        && path
            .bytes()
            .all(|c| c.is_ascii_digit() || b" ,.-+eEMmLlHhVvCcSsQqTtAaZz".contains(&c))
}

/// Component ids `value` refers to: one for a child, several for children
/// or tabs, the template's for a template.
fn check(prop: Prop, value: &Value, refs: &mut Vec<String>) -> bool {
    let id = |value: &Value, refs: &mut Vec<String>| match value.as_str() {
        Some(id) if identifier(id) => {
            refs.push(id.to_owned());
            true
        }
        _ => false,
    };
    match prop {
        Prop::Text => value
            .as_str()
            .map_or(binding(value) || format_call(value), |text| {
                plain(text, 4000)
            }),
        Prop::Number => value.is_number() || binding(value),
        Prop::Bool => value.is_boolean() || binding(value),
        Prop::Strings => {
            binding(value)
                || value.as_array().is_some_and(|items| {
                    items.len() <= 50
                        && items
                            .iter()
                            .all(|item| item.as_str().is_some_and(|s| plain(s, 200)))
                })
        }
        Prop::Enum(values) => value.as_str().is_some_and(|v| values.contains(&v)),
        Prop::Child => id(value, refs),
        Prop::Children => match value {
            Value::Array(items) => items.len() <= 60 && items.iter().all(|item| id(item, refs)),
            template => {
                closed(template, &["componentId", "path"])
                    && template["path"]
                        .as_str()
                        .is_some_and(|path| plain(path, 200))
                    && id(&template["componentId"], refs)
            }
        },
        Prop::Tabs => value.as_array().is_some_and(|tabs| {
            (1..=8).contains(&tabs.len())
                && tabs.iter().all(|tab| {
                    closed(tab, &["title", "child"])
                        && check(Prop::Text, &tab["title"], refs)
                        && id(&tab["child"], refs)
                })
        }),
        Prop::Options => value.as_array().is_some_and(|options| {
            (1..=50).contains(&options.len())
                && options.iter().all(|option| {
                    closed(option, &["label", "value"])
                        && check(Prop::Text, &option["label"], refs)
                        && option["value"].as_str().is_some_and(|v| plain(v, 200))
                })
        }),
        Prop::Action => {
            let event = &value["event"];
            let open = &value["functionCall"];
            (closed(value, &["event"])
                && closed(event, &["name", "context", "userMessage"])
                && event["name"].as_str().is_some_and(identifier)
                && (event["userMessage"].is_null()
                    || check(Prop::Text, &event["userMessage"], refs))
                && (event["context"].is_null()
                    || event["context"].as_object().is_some_and(|context| {
                        context.len() <= 30
                            && context.iter().all(|(key, value)| {
                                identifier(key)
                                    && (!value.is_object() || binding(value) || format_call(value))
                            })
                    })))
                || (closed(value, &["functionCall"])
                    && closed(open, &["@call", "args"])
                    && open["@call"] == "openUrl"
                    && closed(&open["args"], &["url"])
                    && check(Prop::Url, &open["args"]["url"], refs))
        }
        Prop::Url => value.as_str().map_or(binding(value), |url| {
            url.starts_with("https://") && plain(url, 2000)
        }),
        Prop::Icon => value.as_str().map_or(
            binding(value)
                || closed(value, &["svgPath"]) && value["svgPath"].as_str().is_some_and(svg_path),
            identifier,
        ),
        Prop::Literal => value.is_number() || value.is_boolean(),
    }
}

/// Upserts `value` at JSON pointer `path`; a null value deletes the key.
fn put(data: &mut Value, path: &str, value: Value) -> Result<()> {
    if path.is_empty() || path == "/" {
        *data = if value.is_null() { json!({}) } else { value };
        return Ok(());
    }
    let tokens: Vec<String> = path
        .strip_prefix('/')
        .ok_or_else(|| invalid("Data paths start with '/'."))?
        .split('/')
        .map(|token| token.replace("~1", "/").replace("~0", "~"))
        .collect();
    let (last, parents) = tokens
        .split_last()
        .ok_or_else(|| invalid("Invalid data path."))?;
    let mut node = data;
    for token in parents {
        if !node.is_object() && !node.is_array() {
            *node = json!({});
        }
        node = match node {
            Value::Array(items) => token
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get_mut(index))
                .ok_or_else(|| invalid("Invalid data path."))?,
            object => object
                .as_object_mut()
                .ok_or_else(Failure::storage)?
                .entry(token.clone())
                .or_insert_with(|| json!({})),
        };
    }
    match node {
        Value::Array(items) => {
            let index: usize = last.parse().map_err(|_| invalid("Invalid data path."))?;
            match (index.cmp(&items.len()), value.is_null()) {
                (std::cmp::Ordering::Less, true) => {
                    items.remove(index);
                }
                (std::cmp::Ordering::Less, false) => items[index] = value,
                (std::cmp::Ordering::Equal, false) => items.push(value),
                _ => return Err(invalid("Invalid data path.")),
            }
        }
        Value::Object(map) => {
            if value.is_null() {
                map.remove(last);
            } else {
                map.insert(last.clone(), value);
            }
        }
        other => {
            *other = json!({});
            return put(other, &format!("/{last}"), value);
        }
    }
    Ok(())
}

/// Applies the call's messages to one surface and checks every component.
pub(crate) fn surface(args: &Value) -> Result<Surface> {
    if args.to_string().len() > MAX_BYTES {
        return Err(error(413, "Surface messages exceed 24,000 bytes."));
    }
    let messages = args["messages"]
        .as_array()
        .filter(|messages| closed(args, &["messages"]) && (1..=12).contains(&messages.len()))
        .ok_or_else(|| invalid("Send messages: a createSurface, then optional updates."))?;
    let mut surface: Option<Surface> = None;
    for message in messages {
        let kind = message
            .as_object()
            .filter(|object| object.len() == 2 && message["version"] == "1.0")
            .and_then(|object| object.keys().find(|key| *key != "version"))
            .map(String::as_str)
            .unwrap_or_default();
        let body = &message[kind];
        match (kind, surface.as_mut()) {
            ("createSurface", None) => {
                if !closed(
                    body,
                    &[
                        "surfaceId",
                        "catalogId",
                        "sendDataModel",
                        "components",
                        "dataModel",
                    ],
                ) || !(body["catalogId"].is_null() || body["catalogId"] == CATALOG)
                    || !(body["sendDataModel"].is_null() || body["sendDataModel"].is_boolean())
                    || !(body["dataModel"].is_null() || body["dataModel"].is_object())
                {
                    return Err(invalid("createSurface takes surfaceId, components, dataModel and sendDataModel, with the basic catalog."));
                }
                let mut created = Surface {
                    id: text(body, "surfaceId").to_owned(),
                    components: Vec::new(),
                    data: if body["dataModel"].is_null() {
                        json!({})
                    } else {
                        body["dataModel"].clone()
                    },
                    send_data: body["sendDataModel"] == true,
                };
                if !identifier(&created.id.replace('-', "_")) {
                    return Err(invalid(
                        "Use a surfaceId of letters, digits, hyphens and underscores.",
                    ));
                }
                if !body["components"].is_null() {
                    upsert(&mut created, &body["components"])?;
                }
                surface = Some(created);
            }
            ("updateComponents", Some(current))
                if closed(body, &["surfaceId", "components"])
                    && body["surfaceId"] == current.id.as_str() =>
            {
                upsert(current, &body["components"])?;
            }
            ("updateDataModel", Some(current))
                if closed(body, &["surfaceId", "path", "value"])
                    && body["surfaceId"] == current.id.as_str()
                    && body.get("value").is_some() =>
            {
                put(
                    &mut current.data,
                    body["path"].as_str().unwrap_or("/"),
                    body["value"].clone(),
                )?;
            }
            _ => {
                return Err(invalid("Start with createSurface, then send updateComponents or updateDataModel for the same surface. Each message is {version:'1.0', <type>:{...}}."));
            }
        }
    }
    let surface = surface.ok_or_else(Failure::storage)?;
    if !surface.data.is_object() {
        return Err(invalid("The data model is an object."));
    }
    verify(&surface)?;
    Ok(surface)
}

fn upsert(surface: &mut Surface, components: &Value) -> Result<()> {
    for component in components
        .as_array()
        .ok_or_else(|| invalid("components is a list."))?
    {
        let id = text(component, "id");
        if !identifier(id) {
            return Err(invalid(format!(
                "Component id '{id}' must be letters, digits and underscores."
            )));
        }
        match surface.components.iter_mut().find(|c| c["id"] == id) {
            Some(existing) => *existing = component.clone(),
            None => surface.components.push(component.clone()),
        }
    }
    if surface.components.len() > MAX_COMPONENTS {
        return Err(invalid("A surface holds up to 120 components."));
    }
    Ok(())
}

fn verify(surface: &Surface) -> Result<()> {
    let mut children: HashMap<&str, Vec<String>> = HashMap::new();
    for component in &surface.components {
        let id = text(component, "id");
        let kind = text(component, "component");
        if kind == "TextField" && component["variant"] == "obscured" {
            return Err(invalid(
                "Never collect private details in a surface. Use request_secret in a direct chat when available.",
            ));
        }
        let props = catalog(kind).ok_or_else(|| {
            invalid(format!(
                "{id}: '{kind}' is not in the basic catalog subset."
            ))
        })?;
        let object = component
            .as_object()
            .ok_or_else(|| invalid("A component is an object."))?;
        let mut refs = Vec::new();
        for (key, value) in object {
            let known = match key.as_str() {
                "id" | "component" => true,
                "weight" => value
                    .as_f64()
                    .is_some_and(|weight| weight > 0.0 && weight <= 100.0),
                "@accessibility" => {
                    closed(value, &["label", "description"])
                        && ["label", "description"].iter().all(|k| {
                            value[*k].is_null() || check(Prop::Text, &value[*k], &mut refs)
                        })
                }
                key => props
                    .iter()
                    .find(|(name, ..)| *name == key)
                    .is_some_and(|(_, prop, _)| check(*prop, value, &mut refs)),
            };
            if !known {
                return Err(invalid(format!("{id}: check '{key}' on {kind}.")));
            }
        }
        if let Some((name, ..)) = props
            .iter()
            .find(|(name, _, required)| *required && object.get(*name).is_none())
        {
            return Err(invalid(format!("{id}: {kind} needs '{name}'.")));
        }
        if kind == "Text"
            && component["text"]
                .as_str()
                .is_some_and(|text| text.trim().is_empty())
        {
            return Err(invalid(format!("{id}: Text needs visible text.")));
        }
        children.insert(id, refs);
    }
    if !children.contains_key("root") {
        return Err(invalid("One component needs the id 'root'."));
    }
    if let Some(missing) = children
        .values()
        .flatten()
        .find(|id| !children.contains_key(id.as_str()))
    {
        return Err(invalid(format!("No component has the id '{missing}'.")));
    }
    // Every path from the root is finite and shallow enough to render.
    fn walk(id: &str, children: &HashMap<&str, Vec<String>>, path: &mut Vec<String>) -> bool {
        if path.len() > MAX_DEPTH || path.iter().any(|seen| seen == id) {
            return false;
        }
        path.push(id.to_owned());
        let ok = children[id].iter().all(|child| walk(child, children, path));
        path.pop();
        ok
    }
    if !walk("root", &children, &mut Vec::new()) {
        return Err(invalid(
            "Components may not contain themselves, and nest at most 24 deep.",
        ));
    }
    Ok(())
}

impl Surface {
    /// The agent buttons a user can press, by component id.
    fn events(&self) -> HashMap<&str, &Value> {
        self.components
            .iter()
            .filter(|c| c["component"] == "Button" && c["action"]["event"].is_object())
            .map(|c| (text(c, "id"), &c["action"]["event"]))
            .collect()
    }

    /// A short title for the waiting card: the first plain text shown.
    fn title(&self) -> String {
        let title = self
            .components
            .iter()
            .filter(|c| c["component"] == "Text")
            .find_map(|c| c["text"].as_str().filter(|text| title_ok(text)))
            .unwrap_or("Surface");
        title.chars().take(120).collect()
    }

    fn payload(&self, id: &str) -> Value {
        json!({"id": id, "surface": {"surfaceId": self.id, "components": self.components,
            "dataModel": self.data, "sendDataModel": self.send_data}})
    }
}

pub async fn run(state: &AppState, turn: &Value, call: &Value, args: &Value) -> Result<Value> {
    available(state, turn)?;
    let surface = surface(args)?;
    let title = surface.title();
    let waits = !surface.events().is_empty();
    deliver(
        state,
        turn,
        call,
        args,
        waits.then_some(("surface", title.as_str())),
        |_, id| Ok(surface.payload(id)),
    )
    .await
}

/// The user's answer to an open surface: a pressed agent button, or dismissal.
pub fn decide(
    state: &AppState,
    db: &Connection,
    turn: &Value,
    approval: &Value,
    v: &Value,
) -> Result<Value> {
    let decision = text(v, "decision");
    let action = &v["action"];
    if !closed(v, &["id", "revision", "decision", "action", "dataModel"])
        || v.to_string().len() > MAX_ANSWER_BYTES
        || !match decision {
            "allow" => {
                closed(action, &["name", "sourceComponentId", "context"])
                    && action["context"].is_object()
                    && (v["dataModel"].is_null() || v["dataModel"].is_object())
            }
            "deny" => action.is_null() && v["dataModel"].is_null(),
            _ => false,
        }
    {
        return Err(invalid("Invalid surface action."));
    }
    let now = iso(db, state.config.now())?;
    settle(db, turn, approval, v, "show_surface", |payload| {
        let id = text(approval, "id");
        let shown = &payload["surface"];
        if decision == "deny" {
            return Ok(json!({"status": "dismissed", "id": id}));
        }
        let components: Vec<Value> = shown["components"].as_array().cloned().unwrap_or_default();
        if components
            .iter()
            .any(|c| c["component"] == "TextField" && c["variant"] == "obscured")
        {
            return Err(invalid(
                "Dismiss this form and ask for a private request in chat.",
            ));
        }
        let source = text(action, "sourceComponentId");
        let event = components
            .iter()
            .find(|c| c["id"] == source && c["component"] == "Button")
            .map(|c| &c["action"]["event"])
            .filter(|event| event["name"] == action["name"])
            .ok_or_else(|| error(409, "That button is not on this surface."))?;
        let declared: HashSet<&str> = event["context"]
            .as_object()
            .map(|context| context.keys().map(String::as_str).collect())
            .unwrap_or_default();
        if action["context"]
            .as_object()
            .is_some_and(|context| context.keys().any(|key| !declared.contains(key.as_str())))
        {
            return Err(invalid("The action context does not match the button."));
        }
        without_secrets(state, db, &v.to_string())?;
        let mut result = json!({"status": "action", "id": id, "action": {
            "name": action["name"], "surfaceId": shown["surfaceId"], "sourceComponentId": source,
            "timestamp": now, "context": action["context"]}});
        // The surface keeps showing what the user sent; the agent gets the
        // whole data model only when the surface asked for it.
        if v["dataModel"].is_object() {
            db.execute(
                "UPDATE component_replies SET payload=json_set(payload,'$.surface.dataModel',json(?)) WHERE id=?",
                [v["dataModel"].to_string().as_str(), id],
            )?;
            let has_inputs = components.iter().any(|c| {
                matches!(
                    c["component"].as_str(),
                    Some("TextField" | "CheckBox" | "ChoicePicker" | "Slider" | "DateTimeInput")
                )
            });
            let empty_context = action["context"]
                .as_object()
                .is_none_or(serde_json::Map::is_empty);
            let has_data = v["dataModel"].as_object().is_some_and(|m| !m.is_empty());
            if shown["sendDataModel"] == true || (has_inputs && empty_context && has_data) {
                result["dataModel"] = v["dataModel"].clone();
            }
        }
        Ok(result)
    })
}

#[cfg(test)]
mod tests;
