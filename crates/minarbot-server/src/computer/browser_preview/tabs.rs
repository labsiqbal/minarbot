use super::{
    super::actions::http_url,
    types::{
        Out, PendingAttach, PendingCreate, TabEntry, Track, ViewportSize, MAX_TABS_PER_SESSION,
    },
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub(super) struct SessionState {
    pub(super) tabs: Vec<TabEntry>,
    pub(super) active_target: String,
    pub(super) screencast_target: Option<String>,
    pub(super) browser_context_id: Option<String>,
    pub(super) viewport: ViewportSize,
    pub(super) pending_creates: HashMap<u64, PendingCreate>,
    pub(super) pending_attaches: HashMap<u64, PendingAttach>,
    pub(super) pending_history: Option<(u64, String, i64)>,
    pub(super) pending_screenshots: HashMap<u64, String>,
    pub(super) redirect_popups: HashSet<String>,
    pub(super) queued_create: Option<PendingCreate>,
    pub(super) queued_attach: Option<PendingAttach>,
    pub(super) queued_history: Option<(String, i64)>,
    pub(super) queued_screenshot: Option<String>,
}

impl SessionState {
    pub(super) fn new(
        target_id: String,
        session_id: String,
        browser_context_id: Option<String>,
    ) -> Self {
        Self {
            tabs: vec![TabEntry {
                target_id: target_id.clone(),
                session_id,
                client_key: None,
                url: String::new(),
                title: String::new(),
            }],
            active_target: target_id.clone(),
            screencast_target: Some(target_id),
            browser_context_id,
            viewport: ViewportSize::default(),
            pending_creates: HashMap::new(),
            pending_attaches: HashMap::new(),
            pending_history: None,
            pending_screenshots: HashMap::new(),
            redirect_popups: HashSet::new(),
            queued_create: None,
            queued_attach: None,
            queued_history: None,
            queued_screenshot: None,
        }
    }

    pub(super) fn tabs_snapshot(&self) -> Value {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|tab| {
                json!({
                    "id": tab.target_id,
                    "clientKey": tab.client_key,
                    "url": tab.url,
                    "title": tab.title,
                })
            })
            .collect();
        json!({
            "type": "tabs",
            "tabs": tabs,
            "activeTabId": self.active_target,
        })
    }

    pub(super) fn active_session(&self) -> Option<&str> {
        self.tabs
            .iter()
            .find(|t| t.target_id == self.active_target)
            .map(|t| t.session_id.as_str())
    }

    fn total_tabs(&self) -> usize {
        self.tabs.len() + self.pending_creates.len() + self.pending_attaches.len()
    }

    fn create_target_params(&self, use_context: bool) -> Value {
        match (&self.browser_context_id, use_context) {
            (Some(ctx), true) => json!({ "url": "about:blank", "browserContextId": ctx }),
            _ => json!({ "url": "about:blank" }),
        }
    }

    fn queue_create(&mut self, out: &mut Vec<Out>, pending: PendingCreate) {
        let params = self.create_target_params(pending.used_context);
        self.queued_create = Some(pending);
        out.push(Out::Cdp {
            session: None,
            method: "Target.createTarget",
            params,
            track: Track::Create,
        });
    }

    fn activate_tab(&mut self, out: &mut Vec<Out>, next_target: &str) {
        let Some(next_session) = self
            .tabs
            .iter()
            .find(|t| t.target_id == next_target)
            .map(|t| t.session_id.clone())
        else {
            return;
        };
        let prev_session = self
            .screencast_target
            .as_deref()
            .filter(|prev| *prev != next_target)
            .and_then(|prev| {
                self.tabs
                    .iter()
                    .find(|t| t.target_id == prev)
                    .map(|t| t.session_id.clone())
            });
        self.active_target = next_target.to_owned();
        self.screencast_target = Some(next_target.to_owned());
        self.queued_screenshot = Some(next_target.to_owned());
        out.push(Out::SwitchActive {
            prev_session,
            next_session,
            next_target: next_target.to_owned(),
        });
    }

    fn clear_pending_active(&mut self) {
        for create in self.pending_creates.values_mut() {
            create.make_active = false;
        }
        for attach in self.pending_attaches.values_mut() {
            attach.make_active = false;
        }
    }

    fn navigate_active(&mut self, out: &mut Vec<Out>, url: String) {
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|t| t.target_id == self.active_target)
        {
            tab.url = url.clone();
            let session = tab.session_id.clone();
            out.push(Out::Cdp {
                session: Some(session),
                method: "Page.navigate",
                params: json!({ "url": url }),
                track: Track::None,
            });
            out.push(Out::Ws(self.tabs_snapshot()));
        }
    }

    fn update_session_url(&mut self, out: &mut Vec<Out>, msg_session: &str, raw_url: &str) {
        if raw_url == "about:blank" || http_url(raw_url).is_err() {
            return;
        }
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.session_id == msg_session) {
            let changed = tab.url != raw_url;
            tab.url = raw_url.to_owned();
            if tab.target_id == self.active_target {
                out.push(Out::Ws(json!({ "type": "url", "url": raw_url })));
            }
            if changed {
                out.push(Out::Ws(self.tabs_snapshot()));
            }
        }
    }

    fn find_tab_idx(&self, tab_id: Option<&str>, client_key: Option<u64>) -> Option<usize> {
        if let Some(id) = tab_id {
            if let Some(idx) = self.tabs.iter().position(|t| t.target_id == id) {
                return Some(idx);
            }
        }
        if let Some(key) = client_key {
            return self.tabs.iter().position(|t| t.client_key == Some(key));
        }
        None
    }

    pub(super) fn record_sent(&mut self, track: Track, cdp_id: u64) {
        match track {
            Track::None => {}
            Track::Create => {
                if let Some(pending) = self.queued_create.take() {
                    self.pending_creates.insert(cdp_id, pending);
                }
            }
            Track::Attach => {
                if let Some(pending) = self.queued_attach.take() {
                    self.pending_attaches.insert(cdp_id, pending);
                }
            }
            Track::History => {
                if let Some((session_id, delta)) = self.queued_history.take() {
                    self.pending_history = Some((cdp_id, session_id, delta));
                }
            }
            Track::Screenshot => {
                if let Some(target_id) = self.queued_screenshot.take() {
                    self.pending_screenshots.insert(cdp_id, target_id);
                }
            }
        }
    }

    fn apply_viewport_cmd(&mut self, out: &mut Vec<Out>, cmd: &Value) {
        if let Some(next) = ViewportSize::from_cmd(cmd) {
            if next != self.viewport {
                self.viewport = next;
                out.push(Out::ApplyViewport(next));
                out.push(Out::Ws(json!({
                    "type": "viewport",
                    "width": next.width,
                    "height": next.height,
                })));
            }
        }
    }

    pub(super) fn handle_client_cmd(&mut self, cmd: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        match cmd["type"].as_str() {
            Some("init") => {
                self.apply_viewport_cmd(&mut out, cmd);
                let Some(specs) = cmd["tabs"].as_array() else {
                    return out;
                };
                if specs.is_empty() {
                    return out;
                }
                let active_key = cmd["activeClientKey"].as_u64();
                let mut active_set = false;
                for (idx, spec) in specs.iter().take(MAX_TABS_PER_SESSION).enumerate() {
                    let client_key = spec["clientKey"].as_u64();
                    let initial_url = spec["url"].as_str().and_then(|raw| http_url(raw).ok());
                    let make_active = active_key.is_some() && active_key == client_key;
                    if make_active {
                        active_set = true;
                    }
                    if idx == 0 {
                        if let Some(first) = self.tabs.first_mut() {
                            first.client_key = client_key;
                            if let Some(valid) = &initial_url {
                                first.url = valid.clone();
                                let session = first.session_id.clone();
                                out.push(Out::Cdp {
                                    session: Some(session),
                                    method: "Page.navigate",
                                    params: json!({ "url": valid }),
                                    track: Track::None,
                                });
                            }
                        }
                    } else {
                        let used_context = self.browser_context_id.is_some();
                        self.queue_create(
                            &mut out,
                            PendingCreate {
                                client_key,
                                initial_url,
                                make_active,
                                used_context,
                            },
                        );
                    }
                }
                if !active_set {
                    if let Some(first_id) = self.tabs.first().map(|t| t.target_id.clone()) {
                        self.active_target = first_id;
                    }
                } else if let Some(key) = active_key {
                    if let Some(id) = self
                        .tabs
                        .iter()
                        .find(|t| t.client_key == Some(key))
                        .map(|t| t.target_id.clone())
                    {
                        if id != self.active_target {
                            self.activate_tab(&mut out, &id);
                        }
                    }
                }
                out.push(Out::Ws(self.tabs_snapshot()));
            }
            Some("newTab") => {
                let client_key = cmd["clientKey"].as_u64();
                let initial_url = cmd["url"].as_str().and_then(|raw| http_url(raw).ok());
                if self.total_tabs() >= MAX_TABS_PER_SESSION {
                    if let Some(valid) = initial_url {
                        self.navigate_active(&mut out, valid);
                    }
                    return out;
                }
                self.clear_pending_active();
                let used_context = self.browser_context_id.is_some();
                self.queue_create(
                    &mut out,
                    PendingCreate {
                        client_key,
                        initial_url,
                        make_active: true,
                        used_context,
                    },
                );
            }
            Some("selectTab") => {
                let tab_id = cmd["tabId"].as_str();
                let client_key = cmd["clientKey"].as_u64();
                if let Some(idx) = self.find_tab_idx(tab_id, client_key) {
                    let next_id = self.tabs[idx].target_id.clone();
                    self.clear_pending_active();
                    if next_id != self.active_target {
                        self.activate_tab(&mut out, &next_id);
                    }
                    out.push(Out::Ws(self.tabs_snapshot()));
                } else if let Some(key) = client_key {
                    self.clear_pending_active();
                    for create in self.pending_creates.values_mut() {
                        if create.client_key == Some(key) {
                            create.make_active = true;
                        }
                    }
                    for attach in self.pending_attaches.values_mut() {
                        if attach.client_key == Some(key) {
                            attach.make_active = true;
                        }
                    }
                }
            }
            Some("closeTab") => {
                let tab_id = cmd["tabId"].as_str();
                let client_key = cmd["clientKey"].as_u64();
                let Some(idx) = self.find_tab_idx(tab_id, client_key) else {
                    return out;
                };
                if self.tabs.len() <= 1
                    && self.pending_creates.is_empty()
                    && self.pending_attaches.is_empty()
                {
                    let tab = &mut self.tabs[0];
                    if let Some(new_key) = cmd["newClientKey"].as_u64() {
                        tab.client_key = Some(new_key);
                    }
                    tab.url.clear();
                    tab.title.clear();
                    let session = tab.session_id.clone();
                    out.push(Out::Cdp {
                        session: Some(session),
                        method: "Page.navigate",
                        params: json!({ "url": "about:blank" }),
                        track: Track::None,
                    });
                    out.push(Out::Ws(self.tabs_snapshot()));
                    return out;
                }
                let removed = self.tabs.remove(idx);
                if self.screencast_target.as_deref() == Some(removed.target_id.as_str()) {
                    self.screencast_target = None;
                }
                out.push(Out::Cdp {
                    session: None,
                    method: "Target.closeTarget",
                    params: json!({ "targetId": removed.target_id }),
                    track: Track::None,
                });
                if self.active_target == removed.target_id && !self.tabs.is_empty() {
                    let next_idx = idx.min(self.tabs.len() - 1);
                    let next_id = self.tabs[next_idx].target_id.clone();
                    self.activate_tab(&mut out, &next_id);
                }
                out.push(Out::Ws(self.tabs_snapshot()));
            }
            Some("navigate") => {
                let Some(raw) = cmd["url"].as_str() else {
                    return out;
                };
                let Ok(valid) = http_url(raw) else {
                    return out;
                };
                let tab_id = cmd["tabId"].as_str();
                let client_key = cmd["clientKey"].as_u64();
                if let Some(idx) = if tab_id.is_some() || client_key.is_some() {
                    self.find_tab_idx(tab_id, client_key)
                } else {
                    self.tabs
                        .iter()
                        .position(|t| t.target_id == self.active_target)
                } {
                    self.tabs[idx].url = valid.clone();
                    let session = self.tabs[idx].session_id.clone();
                    out.push(Out::Cdp {
                        session: Some(session),
                        method: "Page.navigate",
                        params: json!({ "url": valid }),
                        track: Track::None,
                    });
                    out.push(Out::Ws(self.tabs_snapshot()));
                } else if let Some(key) = client_key {
                    for create in self.pending_creates.values_mut() {
                        if create.client_key == Some(key) {
                            create.initial_url = Some(valid.clone());
                        }
                    }
                    for attach in self.pending_attaches.values_mut() {
                        if attach.client_key == Some(key) {
                            attach.initial_url = Some(valid.clone());
                        }
                    }
                }
            }
            Some("resize") => {
                self.apply_viewport_cmd(&mut out, cmd);
            }
            Some("reload") => {
                if let Some(session) = self.active_session().map(str::to_owned) {
                    out.push(Out::Cdp {
                        session: Some(session),
                        method: "Page.reload",
                        params: json!({}),
                        track: Track::None,
                    });
                }
            }
            Some("history") => {
                if let Some(delta) = cmd["delta"].as_i64().filter(|d| matches!(*d, -1 | 1)) {
                    if let Some(session) = self.active_session().map(str::to_owned) {
                        self.queued_history = Some((session.clone(), delta));
                        out.push(Out::Cdp {
                            session: Some(session),
                            method: "Page.getNavigationHistory",
                            params: json!({}),
                            track: Track::History,
                        });
                    }
                }
            }
            _ => {}
        }
        out
    }

    pub(super) fn handle_cdp_msg(&mut self, msg: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        if let Some(id) = msg["id"].as_u64() {
            if let Some(create) = self.pending_creates.remove(&id) {
                if msg.get("error").is_some() {
                    if create.used_context {
                        self.queue_create(
                            &mut out,
                            PendingCreate {
                                used_context: false,
                                ..create
                            },
                        );
                    }
                    return out;
                }
                if let Some(target_id) = msg["result"]["targetId"].as_str() {
                    let target_id = target_id.to_owned();
                    self.queued_attach = Some(PendingAttach {
                        target_id: target_id.clone(),
                        client_key: create.client_key,
                        initial_url: create.initial_url,
                        make_active: create.make_active,
                    });
                    out.push(Out::Cdp {
                        session: None,
                        method: "Target.attachToTarget",
                        params: json!({ "targetId": target_id, "flatten": true }),
                        track: Track::Attach,
                    });
                }
                return out;
            }
            if let Some(attach) = self.pending_attaches.remove(&id) {
                if msg.get("error").is_some() {
                    return out;
                }
                if let Some(session_id) = msg["result"]["sessionId"].as_str() {
                    let session_id = session_id.to_owned();
                    let target_id = attach.target_id.clone();
                    let url = attach.initial_url.clone().unwrap_or_default();
                    if !self.tabs.iter().any(|t| t.target_id == target_id) {
                        self.tabs.push(TabEntry {
                            target_id: target_id.clone(),
                            session_id: session_id.clone(),
                            client_key: attach.client_key,
                            url,
                            title: String::new(),
                        });
                    }
                    out.push(Out::ConfigureAndStart {
                        session_id,
                        target_id: target_id.clone(),
                        navigate: attach.initial_url,
                        make_active: attach.make_active,
                    });
                    if attach.make_active {
                        self.activate_tab(&mut out, &target_id);
                    }
                    out.push(Out::Ws(self.tabs_snapshot()));
                }
                return out;
            }
            if let Some(target_id) = self.pending_screenshots.remove(&id) {
                if target_id == self.active_target {
                    if let Some(data) = msg["result"]["data"].as_str() {
                        out.push(Out::Ws(json!({
                            "type": "frame",
                            "tabId": target_id,
                            "data": data,
                        })));
                    }
                }
                return out;
            }
            if self
                .pending_history
                .as_ref()
                .is_some_and(|(req_id, _, _)| *req_id == id)
            {
                if let Some((_, session_id, delta)) = self.pending_history.take() {
                    if let (Some(curr), Some(entries)) = (
                        msg["result"]["currentIndex"].as_i64(),
                        msg["result"]["entries"].as_array(),
                    ) {
                        let next_idx = curr + delta;
                        if next_idx >= 0 {
                            if let Some(entry_id) = entries
                                .get(next_idx as usize)
                                .and_then(|e| e["id"].as_i64())
                            {
                                out.push(Out::Cdp {
                                    session: Some(session_id),
                                    method: "Page.navigateToHistoryEntry",
                                    params: json!({ "entryId": entry_id }),
                                    track: Track::None,
                                });
                            }
                        }
                    }
                }
                return out;
            }
            return out;
        }

        let p = &msg["params"];
        match msg["method"].as_str() {
            Some("Page.screencastFrame") => {
                let msg_session = msg["sessionId"].as_str().unwrap_or("");
                if let Some(ack) = p["sessionId"].as_i64() {
                    if !msg_session.is_empty() {
                        out.push(Out::Cdp {
                            session: Some(msg_session.to_owned()),
                            method: "Page.screencastFrameAck",
                            params: json!({ "sessionId": ack }),
                            track: Track::None,
                        });
                    }
                }
                let is_active = self
                    .tabs
                    .iter()
                    .any(|t| t.session_id == msg_session && t.target_id == self.active_target);
                if is_active {
                    if let Some(data) = p["data"].as_str() {
                        out.push(Out::Ws(json!({
                            "type": "frame",
                            "tabId": self.active_target,
                            "data": data,
                        })));
                    }
                }
            }
            Some("Page.frameNavigated") if p["frame"].get("parentId").is_none() => {
                self.update_session_url(
                    &mut out,
                    msg["sessionId"].as_str().unwrap_or(""),
                    p["frame"]["url"].as_str().unwrap_or(""),
                );
            }
            Some("Page.navigatedWithinDocument") => {
                self.update_session_url(
                    &mut out,
                    msg["sessionId"].as_str().unwrap_or(""),
                    p["url"].as_str().unwrap_or(""),
                );
            }
            Some("Target.targetCreated") => {
                let info = &p["targetInfo"];
                if info["type"].as_str() != Some("page") || info.get("openerId").is_none() {
                    return out;
                }
                let Some(tid) = info["targetId"].as_str() else {
                    return out;
                };
                if self.tabs.iter().any(|t| t.target_id == tid)
                    || self.pending_attaches.values().any(|a| a.target_id == tid)
                {
                    return out;
                }
                let raw_url = info["url"].as_str().unwrap_or("");
                if !raw_url.is_empty() && raw_url != "about:blank" && http_url(raw_url).is_err() {
                    out.push(Out::Cdp {
                        session: None,
                        method: "Target.closeTarget",
                        params: json!({ "targetId": tid }),
                        track: Track::None,
                    });
                    return out;
                }
                if self.total_tabs() < MAX_TABS_PER_SESSION {
                    self.clear_pending_active();
                    self.queued_attach = Some(PendingAttach {
                        target_id: tid.to_owned(),
                        client_key: None,
                        initial_url: http_url(raw_url).ok(),
                        make_active: true,
                    });
                    out.push(Out::Cdp {
                        session: None,
                        method: "Target.attachToTarget",
                        params: json!({ "targetId": tid, "flatten": true }),
                        track: Track::Attach,
                    });
                } else if let Ok(valid) = http_url(raw_url) {
                    self.navigate_active(&mut out, valid);
                    out.push(Out::Cdp {
                        session: None,
                        method: "Target.closeTarget",
                        params: json!({ "targetId": tid }),
                        track: Track::None,
                    });
                } else {
                    self.redirect_popups.insert(tid.to_owned());
                }
            }
            Some("Target.targetInfoChanged") => {
                let info = &p["targetInfo"];
                let Some(tid) = info["targetId"].as_str() else {
                    return out;
                };
                let raw_url = info["url"].as_str().unwrap_or("");
                let raw_title = info["title"].as_str().unwrap_or("");
                if self.redirect_popups.contains(tid) {
                    if !raw_url.is_empty() && raw_url != "about:blank" {
                        self.redirect_popups.remove(tid);
                        if let Ok(valid) = http_url(raw_url) {
                            self.navigate_active(&mut out, valid);
                        }
                        out.push(Out::Cdp {
                            session: None,
                            method: "Target.closeTarget",
                            params: json!({ "targetId": tid }),
                            track: Track::None,
                        });
                    }
                    return out;
                }
                if let Some(attach) = self
                    .pending_attaches
                    .values_mut()
                    .find(|a| a.target_id == tid)
                {
                    if let Ok(valid) = http_url(raw_url) {
                        attach.initial_url = Some(valid);
                    }
                    return out;
                }
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.target_id == tid) {
                    if !raw_url.is_empty() && raw_url != "about:blank" && http_url(raw_url).is_err()
                    {
                        let session = tab.session_id.clone();
                        tab.url.clear();
                        tab.title.clear();
                        out.push(Out::Cdp {
                            session: Some(session),
                            method: "Page.navigate",
                            params: json!({ "url": "about:blank" }),
                            track: Track::None,
                        });
                        out.push(Out::Ws(self.tabs_snapshot()));
                        return out;
                    }
                    let next_url = if raw_url == "about:blank" {
                        String::new()
                    } else {
                        raw_url.to_owned()
                    };
                    let next_title = if raw_url == "about:blank" || next_url.is_empty() {
                        String::new()
                    } else {
                        raw_title.to_owned()
                    };
                    let changed = tab.url != next_url || tab.title != next_title;
                    if !next_url.is_empty() || raw_url == "about:blank" {
                        tab.url = next_url;
                        tab.title = next_title;
                    }
                    if tid == self.active_target && !tab.url.is_empty() {
                        out.push(Out::Ws(json!({
                            "type": "meta",
                            "url": tab.url,
                            "title": tab.title,
                        })));
                    }
                    if changed {
                        out.push(Out::Ws(self.tabs_snapshot()));
                    }
                }
            }
            Some("Target.targetDestroyed") => {
                let Some(tid) = p["targetId"].as_str() else {
                    return out;
                };
                self.redirect_popups.remove(tid);
                let Some(idx) = self.tabs.iter().position(|t| t.target_id == tid) else {
                    return out;
                };
                self.tabs.remove(idx);
                if self.screencast_target.as_deref() == Some(tid) {
                    self.screencast_target = None;
                }
                if self.tabs.is_empty()
                    && self.pending_creates.is_empty()
                    && self.pending_attaches.is_empty()
                {
                    let used_context = self.browser_context_id.is_some();
                    self.queue_create(
                        &mut out,
                        PendingCreate {
                            client_key: None,
                            initial_url: None,
                            make_active: true,
                            used_context,
                        },
                    );
                } else if self.active_target == tid && !self.tabs.is_empty() {
                    let next_idx = idx.min(self.tabs.len() - 1);
                    let next_id = self.tabs[next_idx].target_id.clone();
                    self.activate_tab(&mut out, &next_id);
                }
                out.push(Out::Ws(self.tabs_snapshot()));
            }
            _ => {}
        }
        out
    }
}
