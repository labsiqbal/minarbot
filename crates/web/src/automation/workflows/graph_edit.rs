use super::*;

pub(super) fn edit_graph(history: RwSignal<History>, change: impl FnOnce(&mut Value)) {
    history.update(|history| {
        let previous = history.graph.clone();
        change(&mut history.graph);
        if history.graph != previous {
            if history.past.len() == 100 {
                history.past.remove(0);
            }
            history.past.push(previous);
            history.future.clear();
        }
    });
}

pub(super) fn set_node(history: RwSignal<History>, node: &str, change: impl FnOnce(&mut Value)) {
    edit_graph(history, |graph| {
        if let Some(value) = graph["nodes"]
            .as_array_mut()
            .and_then(|nodes| nodes.iter_mut().find(|value| id(value) == node))
        {
            change(value);
        }
    });
}

pub(super) fn default_graph(owner: &str) -> Value {
    json!({"entry":"work","maxSteps":20,"nodes":[
        {"id":"work","kind":"agent","agent":owner,"prompt":"","next":"review"},
        {"id":"review","kind":"approval","prompt":"Approve the result to complete the workflow?","yes":"output"},
        {"id":"output","kind":"output"},
    ]})
}

fn valid_step_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn graph_shape(graph: &Value) -> bool {
    let nodes = rows(&graph["nodes"]);
    if !graph.is_object() || nodes.is_empty() || nodes.len() > 64 {
        return false;
    }
    let ids = nodes
        .iter()
        .map(id)
        .collect::<std::collections::BTreeSet<_>>();
    ids.len() == nodes.len()
        && ids.iter().all(|id| valid_step_id(id))
        && graph.get("positions").is_none_or(|value| {
            value.as_object().is_some_and(|positions| {
                positions.iter().all(|(id, point)| {
                    ids.contains(id.as_str())
                        && ["x", "y"].into_iter().all(|axis| {
                            point[axis]
                                .as_f64()
                                .is_some_and(|at| (64.0..=20000.0).contains(&at))
                        })
                })
            })
        })
}

pub(super) fn complete_graph(graph: &Value) -> bool {
    let nodes = rows(&graph["nodes"]);
    let known = |id| nodes.iter().any(|node| graph::id(node) == id);
    graph_shape(graph)
        && known(text(&graph["entry"]))
        && (1..=1000).contains(&number(&graph["maxSteps"]))
        && nodes.iter().all(|node| {
            let kind = text(&node["kind"]);
            KINDS.iter().any(|(value, _)| *value == kind)
                && edges(node)
                    .iter()
                    .all(|(key, _, _)| known(text(&node[*key])))
                && match kind {
                    "agent" => {
                        valid_id(text(&node["agent"])) && !text(&node["prompt"]).trim().is_empty()
                    }
                    "model" => {
                        !text(&node["model"]).trim().is_empty()
                            && !text(&node["prompt"]).trim().is_empty()
                    }
                    "approval" => !text(&node["prompt"]).trim().is_empty(),
                    "wait" => {
                        !text(&node["event"]).trim().is_empty()
                            && (1..=604800).contains(&number(&node["timeoutSeconds"]))
                    }
                    "parallel" => {
                        (2..=8).contains(&rows(&node["branches"]).len())
                            && rows(&node["branches"]).iter().all(|branch| {
                                !text(&branch["prompt"]).trim().is_empty()
                                    && match text(&branch["kind"]) {
                                        "agent" => valid_id(text(&branch["agent"])),
                                        "model" => !text(&branch["model"]).trim().is_empty(),
                                        _ => false,
                                    }
                            })
                    }
                    "condition" => match text(&node["operator"]) {
                        "model" => {
                            !text(&node["model"]).trim().is_empty()
                                && !text(&node["value"]).trim().is_empty()
                        }
                        "equals" | "contains" => true,
                        _ => false,
                    },
                    "output" => {
                        node.get("channel")
                            .is_none_or(|value| valid_id(text(value)))
                            && node.get("discordChannel").is_none_or(|value| {
                                text(value).parse::<u64>().is_ok_and(|id| id > 0)
                            })
                    }
                    _ => true,
                }
        })
        && graph.get("trigger").is_none_or(|trigger| {
            text(&trigger["channel"])
                .parse::<u64>()
                .is_ok_and(|id| id > 0)
        })
}

pub(super) fn focus_node(attribute: &str, id: &str) {
    if !valid_step_id(id) {
        return;
    }
    if let Ok(Some(node)) = document().query_selector(&format!("[{attribute}='{id}']")) {
        if let Ok(node) = node.dyn_into::<web_sys::HtmlElement>() {
            let _ = node.focus();
            let options = web_sys::ScrollIntoViewOptions::new();
            options.set_block(web_sys::ScrollLogicalPosition::Nearest);
            options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
            node.scroll_into_view_with_scroll_into_view_options(&options);
        }
    }
}
