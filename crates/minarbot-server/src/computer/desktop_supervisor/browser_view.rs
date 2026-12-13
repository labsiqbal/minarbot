//! The owner's side of an agent's Browser panel tab: the agent's active page as
//! a JPEG frame with its address and title, and the owner's pointer and keys.

use super::{
    browser::Browser,
    cdp::{Error, Result},
};
use serde_json::{json, Value};

/// Frames past this size are dropped instead of sent to the owner.
const MAX_FRAME: usize = 4 * 1024 * 1024;

impl Browser {
    /// The tab the owner watches: the agent's active tab, or any tab before the
    /// agent picks one.
    fn shown(&self) -> Option<(String, String)> {
        self.active
            .as_ref()
            .and_then(|target| self.tabs.get_key_value(target))
            .or_else(|| self.tabs.iter().next())
            .map(|(target, tab)| (target.clone(), tab.session.clone()))
    }

    /// The active page's address and title, or `None` while it has no tab.
    pub(crate) async fn current_page(&mut self) -> Result<Option<(String, String)>> {
        let Some((target, _)) = self.shown() else {
            return Ok(None);
        };
        let info = self
            .cdp
            .call(None, "Target.getTargetInfo", json!({"targetId":target}))
            .await?;
        let text = |key: &str| {
            info["targetInfo"][key]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        Ok(Some((text("url"), text("title"))))
    }

    /// The active page as a base64 JPEG, or `None` while it has no tab.
    pub(crate) async fn frame(&mut self) -> Result<Option<String>> {
        let Some((_, session)) = self.shown() else {
            return Ok(None);
        };
        let shot = self
            .cdp
            .call(
                Some(&session),
                "Page.captureScreenshot",
                json!({"format":"jpeg","quality":60}),
            )
            .await?;
        shot["data"]
            .as_str()
            .filter(|data| data.len() <= MAX_FRAME)
            .map(|data| Some(data.to_owned()))
            .ok_or(Error::Command)
    }

    /// Sends one owner input event (`Input.*`) to the active page. The agent's
    /// element refs may no longer match the page, so it takes a new snapshot.
    pub(crate) async fn owner_input(&mut self, method: &str, params: Value) -> Result<()> {
        let Some((_, session)) = self.shown() else {
            return Ok(());
        };
        self.invalidate();
        self.cdp
            .call(Some(&session), method, params)
            .await
            .map(|_| ())
    }
}
