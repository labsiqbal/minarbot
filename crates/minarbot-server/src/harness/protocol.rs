use super::*;

pub fn elicitation(params: &Value) -> Value {
    if params["serverName"] != "minarbot" || params["mode"] != "form" {
        return json!({"action":"decline"});
    }
    let once_pattern = regex::Regex::new(
        r"(?i)^(?:once|accept|approve|allow)(?:[_\s-]*(?:once(?:[_\s-]*only)?|this[_\s-]*time))?$",
    );
    let persistent = regex::Regex::new("(?i)persist|always|remember");
    let schema = &params["requestedSchema"];
    let mut content = serde_json::Map::new();
    if let Some(properties) = schema["properties"].as_object() {
        for (key, field) in properties {
            let options: Vec<&str> = if let Some(values) = field["enum"].as_array() {
                values.iter().filter_map(Value::as_str).collect()
            } else {
                field["oneOf"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v["const"].as_str())
                    .collect()
            };
            let once = options
                .into_iter()
                .find(|s| once_pattern.as_ref().is_ok_and(|r| r.is_match(s.trim())));
            if let Some(value) = once {
                content.insert(key.clone(), json!(value));
            } else if field["type"] == "boolean"
                && persistent.as_ref().is_ok_and(|r| r.is_match(key))
            {
                content.insert(key.clone(), json!(false));
            } else if let Some(value) = field.get("default").filter(|v| !v.is_null()) {
                content.insert(key.clone(), value.clone());
            }
        }
    }
    if schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|key| key.as_str().is_none_or(|key| !content.contains_key(key)))
    {
        return json!({"action":"decline"});
    }
    json!({"action":"accept","content":content})
}

pub(crate) fn models(value: &Value) -> Value {
    let mut result: Vec<Value> = Vec::new();
    let state = value
        .get("models")
        .filter(|v| !v.is_null())
        .unwrap_or(&value["_meta"]["modelState"]);
    let current_model_id = state["currentModelId"].as_str();
    for model in state["availableModels"].as_array().into_iter().flatten() {
        let id = string(model, "modelId");
        let label = if string(model, "name").is_empty() {
            id
        } else {
            string(model, "name")
        };
        let mut entry = json!({"id": id, "label": label});
        if !id.is_empty() && current_model_id == Some(id) {
            entry["default"] = json!(true);
        }
        result.push(entry);
    }
    for option in value["configOptions"].as_array().into_iter().flatten() {
        if string(option, "category") != "model" && string(option, "id") != "model" {
            continue;
        }
        let current_value = option["currentValue"].as_str();
        for item in option["options"].as_array().into_iter().flatten() {
            let options = item["options"].as_array();
            for model in options
                .into_iter()
                .flatten()
                .chain(std::iter::once(item).filter(|_| options.is_none()))
            {
                let id = string(model, "value");
                let label = if string(model, "name").is_empty() {
                    id
                } else {
                    string(model, "name")
                };
                let mut entry = json!({"id": id, "label": label});
                if !id.is_empty() && current_value == Some(id) {
                    entry["default"] = json!(true);
                }
                result.push(entry);
            }
        }
    }
    let mut deduped: Vec<Value> = Vec::new();
    let mut index_by_id = std::collections::HashMap::<String, usize>::new();
    for entry in result {
        let id = string(&entry, "id");
        if id.is_empty() || id.encode_utf16().count() > 256 {
            continue;
        }
        if let Some(&idx) = index_by_id.get(id) {
            if entry["default"] == true {
                deduped[idx]["default"] = json!(true);
            }
            continue;
        }
        if deduped.len() >= 256 {
            break;
        }
        index_by_id.insert(id.to_owned(), deduped.len());
        deduped.push(entry);
    }
    Value::Array(deduped)
}

async fn pi_rpc_reply(process: &mut process::Process, id: i64, command: &str) -> Option<Value> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = process.next().await.ok()?;
            if msg["id"] == id || (msg["type"] == "response" && msg["command"] == command) {
                return Some(msg);
            }
        }
    })
    .await
    .ok()
    .flatten()
}

pub async fn probe(
    path: &std::path::Path,
    runtime: &str,
    hydrated_path: &str,
) -> Option<(bool, Value)> {
    let home = process::ProbeHome::new().ok()?;
    if runtime == "pi" {
        let args = [
            "--mode",
            "rpc",
            "--offline",
            "--no-extensions",
            "--no-session",
        ]
        .map(str::to_owned);
        let mut process = home.launch(path, &args, hydrated_path)?;
        process
            .send(json!({"id":1,"type":"get_state"}))
            .await
            .ok()?;
        let state = pi_rpc_reply(&mut process, 1, "get_state").await?;
        if state["success"] != true {
            return None;
        }
        let default_id = {
            let p = string(&state["data"]["model"], "provider");
            let m = string(&state["data"]["model"], "id");
            (!p.is_empty() && !m.is_empty()).then(|| format!("{p}/{m}"))
        };
        process
            .send(json!({"id":2,"type":"get_available_models"}))
            .await
            .ok()?;
        let models_reply = pi_rpc_reply(&mut process, 2, "get_available_models").await?;
        let models_array: Vec<Value> = models_reply["data"]["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let provider = string(m, "provider");
                let id = string(m, "id");
                if id.is_empty() {
                    return None;
                }
                let full_id = if provider.is_empty() {
                    id.to_owned()
                } else {
                    format!("{provider}/{id}")
                };
                let name = string(m, "name");
                let label = if name.is_empty() {
                    full_id.clone()
                } else {
                    name.to_owned()
                };
                let mut entry = json!({"id": full_id, "label": label});
                if default_id.as_deref() == Some(full_id.as_str()) {
                    entry["default"] = json!(true);
                }
                Some(entry)
            })
            .take(256)
            .collect();
        return Some((true, Value::Array(models_array)));
    }

    let args = super::resolve_acp_args(runtime, path, hydrated_path).await;
    let mut process = home.launch(path, &args, hydrated_path)?;
    let mut seq = 0;
    let reply = store::rpc_response(
        &mut process,
        &mut seq,
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientInfo": {"name": "minarbot", "version": crate::updates::version()},
            "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false}
        }),
    )
    .await
    .ok()?;
    if reply.get("error").is_some() || reply["result"]["protocolVersion"] != 1 {
        return None;
    }
    Some((true, models(&reply["result"])))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn elicitations_only_accept_minarbot_once() {
        let form = json!({"serverName":"minarbot","mode":"form","requestedSchema":{"properties":{"decision":{"enum":["acceptAlways","accept","decline"]},"remember":{"type":"boolean"}},"required":["decision"]}});
        assert_eq!(
            elicitation(&form),
            json!({"action":"accept","content":{"decision":"accept","remember":false}})
        );
        let mut unknown = form.clone();
        unknown["serverName"] = json!("foreign");
        assert_eq!(elicitation(&unknown), json!({"action":"decline"}));
        unknown = form.clone();
        unknown["requestedSchema"]["required"] = json!(["missing"]);
        assert_eq!(elicitation(&unknown), json!({"action":"decline"}));
        let mut empty = form.clone();
        empty["requestedSchema"] = json!({"type":"object","properties":{}});
        assert_eq!(elicitation(&empty), json!({"action":"accept","content":{}}));
        let mut boolean = empty.clone();
        boolean["requestedSchema"]["properties"]["persist"] = json!({"type":"boolean"});
        assert_eq!(
            elicitation(&boolean),
            json!({"action":"accept","content":{"persist":false}})
        );
        empty["mode"] = json!("url");
        empty["url"] = json!("https://example.com");
        assert_eq!(elicitation(&empty), json!({"action":"decline"}));
    }
}
