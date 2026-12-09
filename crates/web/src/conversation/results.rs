use super::*;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    File,
    Url,
    Computer,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(super) struct ResultTarget {
    pub view: Kind,
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl ResultTarget {
    pub fn file(path: String, name: String) -> Self {
        Self {
            view: Kind::File,
            path,
            name,
            agent: None,
        }
    }

    pub fn tab(&self) -> &'static str {
        match self.view {
            Kind::File => "files",
            Kind::Url => "browser",
            Kind::Computer => "computer",
        }
    }

    fn validate(mut self) -> Option<Self> {
        if self.name.encode_utf16().count() > 1024
            || self.path.encode_utf16().count() > 4096
            || self
                .path
                .bytes()
                .any(|byte| byte <= b' ' || byte == 127 || byte == b'\\')
        {
            return None;
        }
        if self.view == Kind::File {
            let parts: Vec<_> = self.path.split('/').collect();
            let attachment = matches!(
                parts.as_slice(),
                ["", "api", "agents" | "channels" | "threads", scope, "panel", "files", file]
                    if protocol::id(scope) && protocol::id(file)
            ) || matches!(
                parts.as_slice(),
                ["", "api", "machines", machine, "forward", "agents" | "channels" | "threads", scope, "panel", "files", file]
                    if protocol::id(machine) && protocol::id(scope) && protocol::id(file)
            );
            if !attachment && !valid_workspace_file_path(&self.path) {
                return None;
            }
        } else {
            let url = web_sys::Url::new(&self.path).ok()?;
            if !matches!(url.protocol().as_str(), "http:" | "https:")
                || !url.username().is_empty()
                || !url.password().is_empty()
            {
                return None;
            }
            self.path = url.href();
        }
        if self.view != Kind::Computer {
            self.agent = None;
        }
        if self.agent.as_deref().is_some_and(|id| !protocol::id(id)) {
            return None;
        }
        Some(self)
    }
}

pub(super) fn valid_workspace_file_pathname(pathname: &str) -> bool {
    let parts: Vec<_> = pathname.split('/').collect();
    matches!(
        parts.as_slice(),
        [
            "",
            "api",
            "agents" | "channels" | "threads",
            scope,
            "panel",
            "workspace",
            "file"
        ] if protocol::id(scope)
    ) || matches!(
        parts.as_slice(),
        [
            "",
            "api",
            "machines",
            machine,
            "forward",
            "agents" | "channels" | "threads",
            scope,
            "panel",
            "workspace",
            "file"
        ] if protocol::id(machine) && protocol::id(scope)
    )
}

pub(super) fn valid_workspace_file_relpath(rel: &str) -> bool {
    !rel.is_empty()
        && rel.encode_utf16().count() <= 1024
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && !rel.bytes().any(|b| b < b' ' || b == 127)
        && !rel.split('/').any(|seg| seg == "..")
}

fn valid_workspace_file_path(path: &str) -> bool {
    let Ok(url) = web_sys::Url::new_with_base(path, "https://minarbot.local") else {
        return false;
    };
    if !valid_workspace_file_pathname(&url.pathname()) {
        return false;
    }
    let params = url.search_params();
    if params.get_all("path").length() != 1 {
        return false;
    }
    let Some(rel) = params.get("path") else {
        return false;
    };
    valid_workspace_file_relpath(&rel)
}

fn parse(params: &web_sys::UrlSearchParams) -> Result<Option<ResultTarget>, ()> {
    if !params.has("result") {
        return Ok(None);
    }
    if params.get_all("result").length() != 1 {
        return Err(());
    }
    serde_json::from_str::<ResultTarget>(&params.get("result").ok_or(())?)
        .map_err(|_| ())?
        .validate()
        .map(Some)
        .ok_or(())
}

pub(super) fn current() -> Result<Option<ResultTarget>, ()> {
    let search = window().location().search().map_err(|_| ())?;
    parse(&web_sys::UrlSearchParams::new_with_str(&search).map_err(|_| ())?)
}

fn navigate(chat: Chat, target: Option<ResultTarget>) {
    let Ok(location) = window()
        .location()
        .href()
        .and_then(|href| web_sys::Url::new(&href))
    else {
        return;
    };
    let params = location.search_params();
    if let Some(target) = &target {
        let Ok(raw) = serde_json::to_string(target) else {
            return;
        };
        params.set("result", &raw);
    } else if params.has("result") {
        params.delete("result");
    } else {
        return;
    }
    if window().location().href().ok().as_deref() != Some(&location.href()) {
        crate::router::push(&format!("{}{}", location.pathname(), location.search()));
    }
    sync(chat, target);
}

fn sync(chat: Chat, target: Option<ResultTarget>) {
    if let Some(ref target) = target {
        let tab = target.tab();
        if chat.tab.get_untracked() != tab {
            chat.tab.set(tab);
        }
        if !chat.details.get_untracked() {
            chat.details.set(true);
        }
        if chat.workspace.get_untracked() {
            chat.workspace.set(false);
        }
    }
    if chat.result.get_untracked() != target {
        chat.result.set(target);
    }
}

pub(super) fn open(chat: Chat, target: ResultTarget) -> bool {
    if let Some(target) = target.validate() {
        navigate(chat, Some(target));
        true
    } else {
        false
    }
}

pub(super) fn clear(chat: Chat) {
    navigate(chat, None);
}

pub(super) fn connect(chat: Chat) {
    let pop = window_event_listener(leptos::ev::popstate, move |_| {
        if let Ok(target) = current() {
            sync(chat, target);
        }
    });
    let open_swarm = window_event_listener_untyped("minarbot:open-swarm", move |_| {
        chat.select_tab("swarm");
        chat.set_details(true);
        if chat.workspace.get_untracked() {
            chat.workspace.set(false);
        }
    });
    on_cleanup(move || {
        pop.remove();
        open_swarm.remove();
    });
    let mounted = js_sys::Date::now();
    let seen = StoredValue::new(0_u64);
    Effect::new(move |_| {
        let latest = chat.turns.with(|rows| {
            rows.iter()
                .flatten()
                .filter_map(|turn| turn.panel_file.as_ref())
                .filter(|file| {
                    file.seq > seen.get_value() && js_sys::Date::parse(&file.opened_at) >= mounted
                })
                .max_by_key(|file| file.seq)
                .cloned()
        });
        if let Some(file) = latest {
            seen.set_value(file.seq);
            if file.deleted == 0 && protocol::id(&file.id) {
                open(
                    chat,
                    ResultTarget::file(
                        format!("{}/panel/files/{}", chat.base(), file.id),
                        file.name,
                    ),
                );
            }
        }
    });
}

pub(super) fn follow(chat: Chat, event: web_sys::MouseEvent) {
    if event.default_prevented()
        || event.button() != 0
        || event.meta_key()
        || event.ctrl_key()
        || event.shift_key()
        || event.alt_key()
    {
        return;
    }
    let link = event
        .target()
        .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
        .and_then(|node| node.closest("a[data-minarbot-result]").ok().flatten())
        .and_then(|link| link.dyn_into::<web_sys::HtmlAnchorElement>().ok());
    let Some(link) = link else {
        return;
    };
    // A web link's `href` is the site itself; the result route it previews
    // in is the attribute's value. Other result links are their own route.
    let route = link
        .get_attribute("data-minarbot-result")
        .filter(|route| !route.is_empty());
    let url = match route {
        Some(route) => window()
            .location()
            .href()
            .ok()
            .and_then(|base| web_sys::Url::new_with_base(&route, &base).ok()),
        None => web_sys::Url::new(&link.href()).ok(),
    };
    let Some(url) = url else {
        return;
    };
    if window().location().origin().ok().as_deref() == Some(&url.origin())
        && window().location().pathname().ok().as_deref() == Some(&url.pathname())
    {
        if let Ok(Some(target)) = parse(&url.search_params()) {
            event.prevent_default();
            let is_url = target.view == Kind::Url;
            if is_url {
                chat.tab.set("browser");
            }
            open(chat, target);
            if is_url {
                chat.url_open_seq.update(|n| *n = n.wrapping_add(1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_file_validation_allows_single_segment_and_nested_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let id = "04f21f64-ff7d-45af-9daf-df89e8644b35";
        let machine = "f1d20621-cd77-43b8-910d-461a61459709";
        assert!(valid_workspace_file_pathname(&format!(
            "/api/agents/{id}/panel/workspace/file"
        )));
        assert!(valid_workspace_file_pathname(&format!(
            "/api/threads/{id}/panel/workspace/file"
        )));
        assert!(valid_workspace_file_pathname(&format!(
            "/api/channels/{id}/panel/workspace/file"
        )));
        assert!(valid_workspace_file_pathname(&format!(
            "/api/machines/{machine}/forward/threads/{id}/panel/workspace/file"
        )));
        assert!(!valid_workspace_file_pathname(
            "/api/agents/not-a-uuid/panel/workspace/file"
        ));
        assert!(valid_workspace_file_relpath("brief.md"));
        assert!(valid_workspace_file_relpath("index.html"));
        assert!(valid_workspace_file_relpath("src/styles/app.css"));
        assert!(!valid_workspace_file_relpath(""));
        assert!(!valid_workspace_file_relpath("/etc/passwd"));
        assert!(!valid_workspace_file_relpath("../brief.md"));
        assert!(!valid_workspace_file_relpath("a/../b.md"));
        assert!(!valid_workspace_file_relpath("dir\\brief.md"));
        Ok(())
    }
}
