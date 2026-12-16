mod browser_panel;
mod cards;
mod changes;
mod composer_files;
mod computer_popup;
mod controls;
mod details_panel;
mod files;
mod find_ranges;
mod frames;
mod guide;
mod header;
mod history;
mod inbox;
mod input;
mod leftovers;
mod live_voice;
mod message_actions;
mod minimap;
mod minimap_preview;
mod pane_width;
mod panels;
mod polling;
mod protocol;
mod pulse;
mod queue;
mod read_aloud;
mod recording;
mod remote;
mod remote_review;
mod results;
mod rich_blocks;
mod rooms;
mod routes;
mod routines;
mod screen;
mod state;
mod sync;
mod tab_stops;
mod timeline;
mod transfer;
mod turn;
mod vnc;
mod voice;
mod wheel;
mod work_log;

use std::{collections::HashMap, time::Duration};

use crate::{
    markdown::{markdown, markdown_blocks, markdown_reply, markdown_reply_with_workspace},
    memory,
};

use gloo_net::http::Request;
use leptos::{leptos_dom::helpers::set_timeout, prelude::*};
use protocol::{Command, Partial, ReplyContext, MAX_FILES, MAX_MESSAGE};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use wasm_bindgen::{closure::Closure, prelude::wasm_bindgen, JsCast};
use web_sys::{EventSource, MessageEvent, Storage};

use header::avatar;
use transfer::post_keepalive;
use turn::{activity_label, answer_actions, attachment, body};

pub(crate) use routes::workflow_step;

pub(crate) fn computer_window() -> impl IntoView {
    crate::lazy_view::load("Computer", computer_screen)
}

#[leptos::wasm_split::wasm_split(computer, wasm_split_path = leptos::wasm_split, fallible)]
fn computer_screen() -> crate::lazy_view::ChunkView {
    Ok(computer_popup::computer_window().into_any())
}
pub(crate) use routes::ProjectConversation;
pub use routes::{standalone, Agent, Thread};
pub use screen::shell;

#[derive(Clone, Copy)]
struct EmbeddedStep;

fn date_at(milliseconds: i64) -> js_sys::Date {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(milliseconds as f64))
}

fn date_format(date: &js_sys::Date, locales: &js_sys::Array, fields: &[(&str, &str)]) -> String {
    let options = js_sys::Object::new();
    for (key, value) in fields {
        let _ = js_sys::Reflect::set(&options, &(*key).into(), &(*value).into());
    }
    js_sys::Intl::DateTimeFormat::new(locales, &options)
        .format()
        .call1(&wasm_bindgen::JsValue::UNDEFINED, date)
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
}

/// A message's clock time, such as `09:41 AM`, in the viewer's time zone.
fn message_time(value: &str) -> String {
    let options = js_sys::Object::new();
    for key in ["hour", "minute"] {
        let _ = js_sys::Reflect::set(&options, &key.into(), &"2-digit".into());
    }
    js_sys::Date::new(&value.into())
        .to_locale_time_string_with_options("en-US", &options)
        .into()
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Icons {
    pub attach: String,
    pub send: String,
    pub mic: String,
    pub stop: String,
    pub chevron: String,
    pub panel: String,
    pub search: String,
    pub up: String,
    pub listen: String,
    pub restore: String,
    pub edit: String,
    pub copy: String,
    pub fork: String,
    pub inspect: String,
    pub chats: String,
    pub files: String,
    pub computer: String,
    pub members: String,
    pub filter: String,
    pub close: String,
    pub settings: String,
    pub file: String,
    pub shield: String,
    pub more: String,
    pub external: String,
    pub folder: String,
    pub next: String,
    pub alert: String,
    pub book: String,
    pub summary: String,
    pub back: String,
    pub download: String,
    pub globe: String,
    pub diff: String,
    pub branch: String,
    pub wrap: String,
}

#[derive(Clone, Debug)]
pub struct ConversationConfig {
    pub base: String,
    /// The paired machine the agent runs on; `base` already goes through it.
    pub machine: Option<String>,
    pub scope: String,
    pub installation: String,
    pub name: String,
    pub agent: Option<Agent>,
    pub thread: Option<Thread>,
    pub members: Vec<Agent>,
    pub channel: bool,
    pub archived: bool,
    pub can_send: bool,
    pub room: Option<routes::Channel>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
struct Segment {
    seq: u64,
    id: String,
    kind: String,
    text: String,
    state: Option<String>,
    #[serde(rename = "final")]
    finished: u8,
    #[serde(default)]
    started: Option<String>,
    #[serde(default, rename = "finished")]
    finished_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Activity {
    #[serde(default)]
    started_at: Option<String>,
    #[serde(default)]
    stopped_at: Option<String>,
    #[serde(default)]
    calls: Vec<ProviderCall>,
    #[serde(default)]
    fallback_model: Option<String>,
    /// Side steps the turn skipped, such as its checkpoint, and why.
    #[serde(default)]
    notices: Vec<String>,
    #[serde(default)]
    stream: Vec<Segment>,
    tools: Vec<Value>,
    harness: Vec<Value>,
    dispatch: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct ProviderCall {
    created: String,
    finished: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    phase: Option<String>,
}

impl ProviderCall {
    fn is_background(&self) -> bool {
        self.phase
            .as_deref()
            .is_some_and(|phase| phase.starts_with("memory_"))
    }
}

impl Activity {
    fn work_calls(&self) -> impl DoubleEndedIterator<Item = &ProviderCall> {
        self.calls.iter().filter(|call| !call.is_background())
    }

    fn last_work_finished(&self) -> Option<&str> {
        self.work_calls()
            .rev()
            .find_map(|call| call.finished.as_deref().filter(|s| !s.is_empty()))
            .or_else(|| self.stopped_at.as_deref().filter(|s| !s.is_empty()))
            .or_else(|| {
                self.stream.iter().rev().find_map(|seg| {
                    seg.finished_at
                        .as_deref()
                        .or(seg.started.as_deref())
                        .filter(|s| !s.is_empty())
                })
            })
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
struct FileRef {
    id: String,
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    image: bool,
    #[serde(default)]
    deleted: bool,
    thread: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct PanelFileRequest {
    seq: u64,
    id: String,
    name: String,
    #[serde(rename = "openedAt")]
    opened_at: String,
    #[serde(default)]
    deleted: u8,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Reply {
    id: String,
    title: String,
    height: Option<u32>,
}

fn null_as_empty<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
struct Turn {
    id: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    agent: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    created: String,
    seq: u64,
    text: String,
    status: String,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    paused: u8,
    agent_name: Option<String>,
    parent: Option<String>,
    reply: Option<String>,
    error: Option<String>,
    partial: Option<Partial>,
    dispatch_label: Option<String>,
    dispatch_mode: Option<String>,
    dispatch_target: Option<String>,
    recipient: Option<String>,
    #[serde(default)]
    editing: bool,
    #[serde(default)]
    files: Vec<FileRef>,
    #[serde(rename = "panelFile")]
    panel_file: Option<PanelFileRequest>,
    #[serde(rename = "generatedFiles", default)]
    generated: Vec<FileRef>,
    #[serde(default)]
    activity: Activity,
    #[serde(default)]
    approvals: Vec<Value>,
    #[serde(default, rename = "harnessApprovals")]
    harness_approvals: Vec<Value>,
    #[serde(default)]
    questions: Vec<Value>,
    #[serde(rename = "htmlReplies", default)]
    html: Vec<Reply>,
    #[serde(rename = "mcpApps", default)]
    apps: Vec<Reply>,
    #[serde(rename = "componentReplies", default)]
    components: Vec<Value>,
    #[serde(rename = "agentMessages", default)]
    exchanges: Vec<Value>,
    #[serde(default)]
    guide: Option<guide::Actions>,
    #[serde(rename = "receivedAgentReplies", default)]
    received: Vec<Value>,
    room: Option<Value>,
    #[serde(default, rename = "goalContinuation")]
    goal_continuation: bool,
    #[serde(default, rename = "reviewContinuation")]
    review_continuation: bool,
    history_page: Option<u8>,
    checkpoint: Option<Value>,
    #[serde(default)]
    events: Vec<Value>,
    #[serde(rename = "computerWait")]
    computer_wait: Option<panels::ComputerWait>,
    #[serde(rename = "messageOrigin")]
    origin: Option<Value>,
    #[serde(rename = "routineReport")]
    routine_report: Option<routines::Report>,
    waiting_for: Option<String>,
    workflow_run: Option<String>,
    routing: Option<String>,
    #[serde(default)]
    coordination: Vec<Value>,
    #[serde(default, rename = "workspaceRoot")]
    workspace_root: Option<String>,
}

impl Turn {
    fn active(&self) -> bool {
        matches!(self.status.as_str(), "running" | "queued")
    }

    /// A steer the running turn took. It shows inside the turn it joined.
    fn delivered_steer(&self) -> bool {
        self.dispatch_mode.as_deref() == Some("steer")
            && self.status == "done"
            && self.reply.is_none()
    }

    fn needs_you(&self) -> bool {
        self.active()
            && (self.computer_wait.is_some()
                || self.questions.iter().any(|q| q["answer"].is_null())
                || self
                    .approvals
                    .iter()
                    .chain(&self.harness_approvals)
                    .any(|a| a["state"] == "approval"))
    }

    fn waiting_for_answer(&self) -> bool {
        self.questions
            .iter()
            .any(|question| question["answer"].is_null())
    }

    fn live_activity(&self) -> bool {
        self.active()
            && self.paused == 0
            && !self.waiting_for_answer()
            && self.approval_subject().is_none()
            && self.waiting_for.is_none()
    }

    fn approval_subject(&self) -> Option<&'static str> {
        if self
            .approvals
            .iter()
            .any(|approval| approval["state"] == "approval")
        {
            return Some("connected app action");
        }
        self.harness_approvals
            .iter()
            .find(|approval| approval["state"] == "approval")
            .map(|approval| match approval["kind"].as_str() {
                Some("command") => "shell command",
                Some("file") => "file change",
                Some("network") => "network access request",
                Some("email") => "email draft",
                Some("form" | "secret") => "form",
                Some("surface") => "surface",
                _ => "tool request",
            })
    }

    fn streaming(&self) -> bool {
        self.status == "running"
            && self.paused == 0
            && self.partial.as_ref().is_some_and(|p| {
                !p.text.is_empty() && matches!(p.status.as_str(), "pending" | "received")
            })
    }
}

#[derive(Clone, Deserialize, PartialEq)]
struct Dispatch {
    id: String,
    agent: String,
    capabilities: Capabilities,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Capabilities {
    steer: bool,
    #[serde(default)]
    restart: bool,
}

struct ApiError {
    message: String,
    definitive: bool,
}

fn read<T: DeserializeOwned>(
    answer: Result<crate::net::Answer, crate::net::Lost>,
) -> Result<T, ApiError> {
    // A request that ended unanswered may still have reached the server.
    let answer = answer.map_err(|lost| ApiError {
        message: crate::net::message(lost).into(),
        definitive: false,
    })?;
    let status = answer.status;
    if answer.ok() {
        return serde_json::from_slice(&answer.body).map_err(|_| ApiError {
            message: "Minarbot returned an invalid response.".into(),
            definitive: false,
        });
    }
    let body = serde_json::from_slice::<Value>(&answer.body).ok();
    let message = body
        .as_ref()
        .and_then(|value| {
            value["error"]
                .as_str()
                .or_else(|| value["error"]["message"].as_str())
        })
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Request failed ({status})."));
    Err(ApiError {
        message,
        definitive: status < 500 || status == 503 && body.is_some(),
    })
}

fn unprepared() -> ApiError {
    ApiError {
        message: "Request could not be created.".into(),
        definitive: false,
    }
}

async fn get<T: DeserializeOwned>(path: &str) -> Result<T, ApiError> {
    get_with_signal(path, None).await
}

async fn get_with_signal<T: DeserializeOwned>(
    path: &str,
    signal: Option<&web_sys::AbortSignal>,
) -> Result<T, ApiError> {
    let request = Request::get(path).build().map_err(|_| unprepared())?;
    read(crate::net::send(request, crate::net::READ, signal).await)
}

async fn post<T: DeserializeOwned>(path: &str, raw: &str) -> Result<T, ApiError> {
    let request = Request::post(path)
        .header("Content-Type", "application/json")
        .body(raw)
        .map_err(|_| unprepared())?;
    read(crate::net::send(request, crate::net::WRITE, None).await)
}

/// Drafts, their attachments and the records for retrying an uncertain
/// request outlive the tab and the app, so they live in local storage, per
/// conversation. Earlier releases kept them in session storage: a value
/// still there is read until the next save moves it.
fn local() -> Option<Storage> {
    window().local_storage().ok().flatten()
}

fn session() -> Option<Storage> {
    window().session_storage().ok().flatten()
}

fn uuid() -> Option<String> {
    Some(window().crypto().ok()?.random_uuid())
}

/// Saves `value` under `key`. Fails when storage is full or turned off; the
/// caller tells the owner what was not kept.
fn save(key: &str, value: &str) -> bool {
    let saved = local().is_some_and(|store| store.set_item(key, value).is_ok());
    if saved {
        if let Some(store) = session() {
            let _ = store.remove_item(key);
        }
        leftovers::noted(key);
    }
    saved
}

fn saved(key: &str) -> Option<String> {
    local()
        .and_then(|store| store.get_item(key).ok().flatten())
        .or_else(|| session()?.get_item(key).ok().flatten())
}

fn remove(key: &str) -> bool {
    let removed = local().is_some_and(|store| store.remove_item(key).is_ok());
    if let Some(store) = session() {
        let _ = store.remove_item(key);
    }
    removed
}

#[derive(Clone)]
struct Pending {
    command: Command,
    raw: String,
}

#[derive(Clone, Copy)]
struct Chat {
    config: StoredValue<ConversationConfig>,
    draft: RwSignal<String>,
    files: RwSignal<Vec<String>>,
    context: RwSignal<Option<ReplyContext>>,
    pending: RwSignal<Option<Pending>>,
    blocked: RwSignal<bool>,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
    read_error: RwSignal<String>,
    turns: RwSignal<Option<Vec<Turn>>>,
    latest: RwSignal<Vec<Turn>>,
    /// Counts changes to the latest page, for what follows them.
    changed: RwSignal<u64>,
    optimistic: RwSignal<Vec<Turn>>,
    active: RwSignal<Vec<Dispatch>>,
    addressed: RwSignal<String>,
    focus: RwSignal<String>,
    refresh: RwSignal<u64>,
    focus_card: StoredValue<String>,
    query: RwSignal<String>,
    finding: RwSignal<bool>,
    history: RwSignal<Vec<u64>>,
    move_focus: RwSignal<bool>,
    tab: RwSignal<&'static str>,
    details: RwSignal<bool>,
    result: RwSignal<Option<results::ResultTarget>>,
    url_open_seq: RwSignal<u64>,
    panel_upload: RwSignal<bool>,
    workspace: RwSignal<bool>,
    workspace_connected: RwSignal<bool>,
    workspace_root: RwSignal<Option<String>>,
    run: RwSignal<String>,
    new_thread: RwSignal<bool>,
    guide_connection: RwSignal<bool>,
    guide_ready: RwSignal<Option<bool>>,
}

/// The poll's dispatch request in flight and its retry time and count.
#[derive(Clone, Copy)]
struct DispatchPoll {
    busy: RwSignal<bool>,
    retry: RwSignal<(f64, u32)>,
}

#[cfg(test)]
mod tests {
    use super::Turn;

    #[test]
    fn turn_deserializes_null_agent_from_deleted_sender() -> Result<(), serde_json::Error> {
        let raw =
            r#"{"id":"turn-1","seq":2,"agent":null,"text":"Hi","status":"done","created":null}"#;
        let turn: Turn = serde_json::from_str(raw)?;
        assert_eq!(turn.agent, "");
        assert_eq!(turn.created, "");
        Ok(())
    }
}
