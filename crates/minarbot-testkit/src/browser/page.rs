//! What the tab reports over CDP: page problems, loads, requests and
//! requests paused for a test.

use serde_json::Value;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct PageState {
    pub(super) problems: Vec<String>,
    pub(super) loads: u64,
    requests: HashMap<String, String>,
    /// `Fetch.requestPaused` events not yet handed to the test.
    pub(super) paused: Vec<Value>,
}

impl PageState {
    pub(super) fn record(&mut self, event: &Value) {
        let params = &event["params"];
        let problem = match event["method"].as_str().unwrap_or_default() {
            "Page.loadEventFired" => {
                self.loads += 1;
                None
            }
            "Fetch.requestPaused" => {
                self.paused.push(params.clone());
                None
            }
            "Network.requestWillBeSent" => {
                if let (Some(id), Some(url)) = (
                    params["requestId"].as_str(),
                    params["request"]["url"].as_str(),
                ) {
                    let method = params["request"]["method"].as_str().unwrap_or("GET");
                    self.requests.insert(id.into(), format!("{method} {url}"));
                }
                None
            }
            "Network.responseReceived" => {
                let status = params["response"]["status"].as_u64().unwrap_or_default();
                (status >= 400).then(|| {
                    let request = self.request(params);
                    format!("HTTP {status}: {request}")
                })
            }
            // A cancelled request (navigation, closed stream) is not a failure.
            "Network.loadingFailed" if params["canceled"] != true => Some(format!(
                "request failed ({}): {}",
                params["errorText"].as_str().unwrap_or("error"),
                self.request(params)
            )),
            "Runtime.exceptionThrown" => Some(format!(
                "uncaught: {}",
                exception_text(&params["exceptionDetails"])
            )),
            "Runtime.consoleAPICalled"
                if matches!(params["type"].as_str(), Some("error" | "assert")) =>
            {
                let text: Vec<String> = params["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|argument| {
                        argument["value"]
                            .as_str()
                            .map(str::to_owned)
                            .or_else(|| argument["description"].as_str().map(str::to_owned))
                            .unwrap_or_else(|| argument["value"].to_string())
                    })
                    .collect();
                Some(format!("console.error: {}", text.join(" ")))
            }
            // Network entries repeat the network events above.
            "Log.entryAdded"
                if params["entry"]["level"] == "error"
                    && params["entry"]["source"] != "network" =>
            {
                Some(format!(
                    "log: {} {}",
                    params["entry"]["text"].as_str().unwrap_or_default(),
                    params["entry"]["url"].as_str().unwrap_or_default()
                ))
            }
            _ => None,
        };
        self.problems.extend(problem);
    }

    fn request(&self, params: &Value) -> String {
        params["requestId"]
            .as_str()
            .and_then(|id| self.requests.get(id))
            .cloned()
            .or_else(|| params["response"]["url"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown request".into())
    }
}

pub(super) fn exception_text(details: &Value) -> String {
    details["exception"]["description"]
        .as_str()
        .or_else(|| details["text"].as_str())
        .unwrap_or("exception")
        .to_owned()
}

/// Checks that the tab recorded no page problems and did not show the client
/// crash screen (`start.js` `fail(...)`).
pub(super) async fn check_clean(browser: &super::Browser) -> crate::Result<()> {
    let problems = browser.problems();
    if !problems.is_empty() {
        return Err(format!("page problems:\n  {}", problems.join("\n  ")).into());
    }
    if let Some(message) = browser.crash_screen().await? {
        return Err(format!("crash screen shown: {message}").into());
    }
    Ok(())
}

impl super::Browser {
    /// Returns the status text if the client's crash/failure screen is visible.
    pub async fn crash_screen(&self) -> crate::Result<Option<String>> {
        let value = self
            .evaluate(
                "(() => { \
                    const el = document.querySelector('#appearance-fallback.is-stuck:not([hidden])'); \
                    if (!el) return null; \
                    return document.getElementById('appearance-startup')?.textContent?.trim() \
                        || el.innerText.trim() || 'Minarbot stopped'; \
                })()",
            )
            .await?;
        Ok(value.as_str().map(str::to_owned))
    }
}
