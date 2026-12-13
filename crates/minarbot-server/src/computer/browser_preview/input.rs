//! Turns a Browser panel pointer, wheel, key or text message into one bounded
//! CDP `Input.*` command.

use super::types::ViewportSize;
use serde_json::{json, Value};

pub(crate) fn event(cmd: &Value, viewport: ViewportSize) -> Option<(&'static str, Value)> {
    let x = || {
        cmd["x"]
            .as_f64()
            .unwrap_or(0.0)
            .clamp(0.0, f64::from(viewport.width))
    };
    let y = || {
        cmd["y"]
            .as_f64()
            .unwrap_or(0.0)
            .clamp(0.0, f64::from(viewport.height))
    };
    match cmd["type"].as_str() {
        Some("mouse") => {
            let kind = cmd["kind"]
                .as_str()
                .filter(|k| matches!(*k, "mousePressed" | "mouseReleased" | "mouseMoved"))?;
            let button = match cmd["button"].as_str() {
                Some("right") => "right",
                Some("middle") => "middle",
                Some("left") => "left",
                _ => "none",
            };
            Some((
                "Input.dispatchMouseEvent",
                json!({
                    "type": kind,
                    "x": x(),
                    "y": y(),
                    "button": button,
                    "buttons": cmd["buttons"].as_i64().unwrap_or(0).clamp(0, 7),
                    "clickCount": cmd["clickCount"].as_i64().unwrap_or(1).clamp(1, 3),
                    "modifiers": cmd["modifiers"].as_i64().unwrap_or(0).clamp(0, 15)
                }),
            ))
        }
        Some("wheel") => Some((
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": x(),
                "y": y(),
                "deltaX": cmd["deltaX"].as_f64().unwrap_or(0.0).clamp(-2400.0, 2400.0),
                "deltaY": cmd["deltaY"].as_f64().unwrap_or(0.0).clamp(-2400.0, 2400.0)
            }),
        )),
        Some("key") => {
            let kind = cmd["kind"]
                .as_str()
                .filter(|k| matches!(*k, "keyDown" | "keyUp"))?;
            let key = cmd["key"].as_str().unwrap_or("");
            let code = cmd["code"].as_str().unwrap_or("");
            if key.len() > 32 || code.len() > 32 {
                return None;
            }
            let vk = cmd["vk"].as_i64().unwrap_or(0).clamp(0, 255);
            let mut params = json!({
                "type": kind,
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": cmd["modifiers"].as_i64().unwrap_or(0).clamp(0, 15)
            });
            if kind == "keyDown" {
                if let Some(text) = cmd["text"]
                    .as_str()
                    .filter(|t| !t.is_empty() && t.len() <= 16)
                {
                    params["text"] = json!(text);
                    params["unmodifiedText"] = json!(text);
                }
            }
            Some(("Input.dispatchKeyEvent", params))
        }
        Some("insertText") => cmd["text"]
            .as_str()
            .filter(|t| !t.is_empty() && t.encode_utf16().count() <= 4000)
            .map(|text| ("Input.insertText", json!({ "text": text }))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_bounded_to_the_viewport_and_known_events() -> Result<(), String> {
        let viewport = ViewportSize {
            width: 1280,
            height: 800,
        };
        let (method, params) = event(
            &json!({"type":"mouse","kind":"mousePressed","x":5000,"y":-3,"button":"left","clickCount":9}),
            viewport,
        )
        .ok_or("mouse")?;
        assert_eq!(method, "Input.dispatchMouseEvent");
        assert_eq!(
            (params["x"].clone(), params["y"].clone()),
            (json!(1280.0), json!(0.0))
        );
        assert_eq!(params["clickCount"], 3);
        for rejected in [
            json!({"type":"mouse","kind":"mouseDragged"}),
            json!({"type":"key","kind":"char","key":"a"}),
            json!({"type":"key","kind":"keyDown","key":"a".repeat(33)}),
            json!({"type":"insertText","text":""}),
            json!({"type":"navigate","url":"https://example.com"}),
        ] {
            assert!(event(&rejected, viewport).is_none(), "{rejected}");
        }
        let (_, key) = event(
            &json!({"type":"key","kind":"keyDown","key":"a","code":"KeyA","vk":65,"text":"a"}),
            viewport,
        )
        .ok_or("key")?;
        assert_eq!(key["text"], "a");
        Ok(())
    }
}
