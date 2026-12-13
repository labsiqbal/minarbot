//! Agents' tabs in the Browser panel. An agent with Web access opens pages that
//! need no sign-in in its own headless Chrome, which the owner watches and uses
//! in the Browser panel. Each browser has a fresh profile, never the owner's,
//! and reaches only the public web and the agent's own dev servers. Signed-in
//! work stays in Computer.

mod launch;
mod tools;
mod view;

pub(crate) use tools::{extend_specs, run, strip_unavailable};
pub(super) use view::{handle, PREFIX};

use super::{desktop_supervisor::browser::Browser, error, Result};
use crate::AppState;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicI64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::watch;

/// Agent browsers running at once. Each is a Chrome process.
const MAX_BROWSERS: usize = 4;
/// An unwatched browser stops after this long without an agent action.
const IDLE_MS: i64 = 10 * 60 * 1000;

pub(crate) struct AgentBrowser {
    engine: tokio::sync::Mutex<Browser>,
    chrome: Mutex<launch::Chrome>,
    _proxy: launch::Proxy,
    /// When the agent last used it, in Unix milliseconds.
    used: AtomicI64,
    viewers: AtomicUsize,
    /// Bumped after each agent action, so the owner sees it at once.
    changed: watch::Sender<u64>,
    /// The active page's address and title, as last seen.
    page: Mutex<(String, String)>,
}

impl AgentBrowser {
    fn running(&self) -> bool {
        self.chrome.lock().is_ok_and(|mut chrome| chrome.running())
    }

    fn idle(&self, now: i64) -> bool {
        self.viewers.load(Ordering::SeqCst) == 0
            && now - self.used.load(Ordering::SeqCst) >= IDLE_MS
    }

    fn page(&self) -> (String, String) {
        self.page
            .lock()
            .map(|page| page.clone())
            .unwrap_or_default()
    }

    /// Records the active page unless the agent is acting; its action
    /// records the page when it ends.
    async fn sync_page(&self) {
        if let Ok(mut engine) = self.engine.try_lock() {
            self.refresh_page(&mut engine).await;
        }
    }

    /// Records the active page after the agent or the owner changed it.
    async fn refresh_page(&self, engine: &mut Browser) {
        if let Ok(Some(page)) = engine.current_page().await {
            if let Ok(mut current) = self.page.lock() {
                *current = page;
            }
        }
    }
}

/// The running agent browsers, by agent ID.
#[derive(Clone, Default)]
pub struct Browsers {
    open: Arc<Mutex<HashMap<String, Arc<AgentBrowser>>>>,
    starting: Arc<tokio::sync::Mutex<()>>,
}

impl Browsers {
    fn get(&self, agent: &str) -> Option<Arc<AgentBrowser>> {
        let mut open = self.open.lock().ok()?;
        let browser = open.get(agent)?.clone();
        if browser.running() {
            Some(browser)
        } else {
            open.remove(agent);
            None
        }
    }

    fn running(&self) -> Vec<(String, Arc<AgentBrowser>)> {
        self.open
            .lock()
            .map(|open| {
                open.iter()
                    .filter(|(_, browser)| browser.running())
                    .map(|(agent, browser)| (agent.clone(), browser.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Stops idle and crashed browsers.
    pub(crate) fn reap(&self, now: i64) {
        if let Ok(mut open) = self.open.lock() {
            open.retain(|_, browser| browser.running() && !browser.idle(now));
        }
    }

    pub fn stop_all(&self) {
        let stopped = self.open.lock().map(|mut open| std::mem::take(&mut *open));
        drop(stopped);
    }

    /// The agent's browser, started on first use.
    async fn open(&self, state: &AppState, agent: &str) -> Result<Arc<AgentBrowser>> {
        let _starting = self.starting.lock().await;
        if let Some(browser) = self.get(agent) {
            return Ok(browser);
        }
        self.reap(crate::config::now());
        if self.running().len() >= MAX_BROWSERS {
            return Err(error(
                429,
                "Too many agents are using the Browser panel. Try again in a few minutes.",
            ));
        }
        let (chrome, proxy, engine) = launch::launch(state, agent).await?;
        let browser = Arc::new(AgentBrowser {
            engine: tokio::sync::Mutex::new(engine),
            chrome: Mutex::new(chrome),
            _proxy: proxy,
            used: AtomicI64::new(crate::config::now()),
            viewers: AtomicUsize::new(0),
            changed: watch::Sender::new(0),
            page: Mutex::default(),
        });
        if let Ok(mut open) = self.open.lock() {
            open.insert(agent.to_owned(), browser.clone());
        }
        Ok(browser)
    }
}
