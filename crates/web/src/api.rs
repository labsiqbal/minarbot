use gloo_net::http::Request;
use leptos::prelude::window;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use wasm_bindgen::JsCast;

const CONNECTION_LOST: &str = "Minarbot connection lost. Try again.";
const INVALID_RESPONSE: &str = "Minarbot returned an invalid response. Try again.";
const RESTARTING: &str = "Minarbot is restarting. Try again in a moment.";

pub async fn read<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    read_status(path).await.map_err(|(_, message)| message)
}

pub(crate) async fn read_prefetched<T: DeserializeOwned>(
    response: js_sys::Promise,
) -> Result<T, String> {
    let response = wasm_bindgen_futures::JsFuture::from(response)
        .await
        .and_then(|value| value.dyn_into::<web_sys::Response>())
        .map_err(|_| CONNECTION_LOST.to_owned())?;
    let status = response.status();
    let text = match response.text() {
        Ok(text) => wasm_bindgen_futures::JsFuture::from(text).await.ok(),
        Err(_) => None,
    };
    let body = text
        .and_then(|text| text.as_string())
        .ok_or_else(|| CONNECTION_LOST.to_owned())?;
    decode(crate::net::Answer {
        status,
        body: body.into_bytes(),
    })
}

pub async fn read_status<T: DeserializeOwned>(path: &str) -> Result<T, (u16, String)> {
    let request = Request::get(path)
        .build()
        .map_err(|_| (0, CONNECTION_LOST.to_owned()))?;
    let answer = crate::net::send(request, crate::net::READ, None)
        .await
        .map_err(|lost| (0, crate::net::message(lost).to_owned()))?;
    let status = answer.status;
    decode(answer).map_err(|message| (status, message))
}

pub async fn command<T: DeserializeOwned>(path: &str, mut body: Value) -> Result<T, String> {
    let id = window()
        .crypto()
        .map_err(|_| "Command could not be created. Reload Minarbot and try again.")?
        .random_uuid();
    body["id"] = Value::String(id);
    post(path, &body).await
}

pub async fn post<T: DeserializeOwned>(path: &str, body: &impl Serialize) -> Result<T, String> {
    post_status(path, body)
        .await
        .map_err(|(_, message)| message)
}

pub async fn post_status<T: DeserializeOwned>(
    path: &str,
    body: &impl Serialize,
) -> Result<T, (u16, String)> {
    let request = Request::post(path)
        .json(body)
        .map_err(|error| (0, error.to_string()))?;
    let answer = crate::net::send(request, crate::net::WRITE, None)
        .await
        .map_err(|lost| (0, crate::net::message(lost).to_owned()))?;
    let status = if answer.ok() { 0 } else { answer.status };
    decode(answer).map_err(|message| (status, message))
}

/// A reply the server refused, with its status and message.
#[derive(Debug, PartialEq)]
pub(crate) struct HttpError {
    pub status: u16,
    pub message: String,
}

/// Why reading a JSON reply failed. Only a reply the server refused has a
/// status; a lost connection or an unreadable success has none.
#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    Http(HttpError),
    Other(String),
}

impl Failure {
    pub(crate) fn status(&self) -> Option<u16> {
        match self {
            Self::Http(error) => Some(error.status),
            Self::Other(_) => None,
        }
    }

    pub(crate) fn message(self) -> String {
        match self {
            Self::Http(error) => error.message,
            Self::Other(message) => message,
        }
    }
}

fn refused(status: u16, message: &str) -> Failure {
    Failure::Http(HttpError {
        status,
        message: message.to_owned(),
    })
}

/// Reads a reply's body `text` as JSON. A refused reply's message is the
/// server's `error`, either a string or `{message}`, else `fallback`. A body
/// that is not JSON from a gateway (502-504) means Minarbot is restarting.
pub(crate) fn reply_json(status: u16, text: &str, fallback: &str) -> Result<Value, Failure> {
    let ok = (200..300).contains(&status);
    let Ok(body) = serde_json::from_str::<Value>(text) else {
        return Err(if matches!(status, 502..=504) {
            refused(status, RESTARTING)
        } else if ok {
            Failure::Other(INVALID_RESPONSE.to_owned())
        } else {
            refused(status, fallback)
        });
    };
    if ok {
        return Ok(body);
    }
    let error = &body["error"];
    let message = error.as_str().or_else(|| error["message"].as_str());
    Err(refused(status, message.unwrap_or(fallback)))
}

/// Reads an answer's body as JSON; see [`reply_json`]. A request that ended
/// unanswered fails with what happened to it.
pub(crate) fn answer_json(
    answer: Result<crate::net::Answer, crate::net::Lost>,
    fallback: &str,
) -> Result<Value, Failure> {
    let answer = answer.map_err(|lost| Failure::Other(crate::net::message(lost).to_owned()))?;
    reply_json(answer.status, &answer.text(), fallback)
}

fn decode<T: DeserializeOwned>(answer: crate::net::Answer) -> Result<T, String> {
    if !answer.ok() {
        let fallback = format!("HTTP {}", answer.status);
        return Err(reply_json(answer.status, &answer.text(), &fallback)
            .map_or_else(Failure::message, |_| fallback));
    }
    serde_json::from_slice(&answer.body).map_err(|_| INVALID_RESPONSE.into())
}

pub fn command_id(value: &str) -> bool {
    crate::workspace_route::valid_id(value)
        && value.as_bytes()[14] == b'4'
        && matches!(
            value.as_bytes()[19].to_ascii_lowercase(),
            b'8' | b'9' | b'a' | b'b'
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn refusal(status: u16, message: &str) -> Result<Value, Failure> {
        Err(refused(status, message))
    }

    /// Each case is what the script adapter's `readJson` returned or threw
    /// for the same status and body.
    #[test]
    fn reply_json_maps_bodies_like_the_script_adapter() -> Result<(), String> {
        let cases = [
            (200, r#"{"id":"a"}"#, Ok(json!({"id": "a"}))),
            (201, "null", Ok(Value::Null)),
            (200, "", Err(Failure::Other(INVALID_RESPONSE.into()))),
            (200, "<html>", Err(Failure::Other(INVALID_RESPONSE.into()))),
            (
                400,
                r#"{"error":"Invalid file ID."}"#,
                refusal(400, "Invalid file ID."),
            ),
            (
                409,
                r#"{"error":{"message":"Taken.","code":"used"}}"#,
                refusal(409, "Taken."),
            ),
            (
                403,
                r#"{"error":{"code":"denied"}}"#,
                refusal(403, "Upload failed."),
            ),
            (422, r#"{"error":7}"#, refusal(422, "Upload failed.")),
            (
                404,
                r#"{"message":"elsewhere"}"#,
                refusal(404, "Upload failed."),
            ),
            (500, "[]", refusal(500, "Upload failed.")),
            (500, "null", refusal(500, "Upload failed.")),
            (500, "Internal error", refusal(500, "Upload failed.")),
            (413, "", refusal(413, "Upload failed.")),
            (502, "Bad gateway", refusal(502, RESTARTING)),
            (503, "", refusal(503, RESTARTING)),
            (504, "<html>", refusal(504, RESTARTING)),
            (503, r#"{"error":"Busy."}"#, refusal(503, "Busy.")),
        ];
        for (status, text, expected) in cases {
            let actual = reply_json(status, text, "Upload failed.");
            if actual != expected {
                return Err(format!("{status} {text}: {actual:?}"));
            }
        }
        Ok(())
    }

    #[test]
    fn failures_keep_the_status_only_for_refused_replies() -> Result<(), String> {
        let refused = reply_json(409, r#"{"error":"Taken."}"#, "Failed.")
            .err()
            .ok_or("accepted")?;
        let invalid = reply_json(200, "x", "Failed.").err().ok_or("accepted")?;
        if refused.status() != Some(409) || invalid.status().is_some() {
            return Err(format!("{refused:?} {invalid:?}"));
        }
        if refused.message() != "Taken." || invalid.message() != INVALID_RESPONSE {
            return Err("messages".into());
        }
        Ok(())
    }
}
