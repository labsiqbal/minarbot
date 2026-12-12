use super::{http_url, json, Browser, Error, Page, Result, Value};

impl Browser {
    pub(super) async fn navigate(&mut self, page: &Page, url: &str) -> Result<Value> {
        let session = Some(page.session.as_str());
        self.invalidate();
        let response = self
            .cdp
            .call(session, "Page.navigate", json!({"url":url}))
            .await?;
        if response["errorText"].is_string() {
            return Ok(json!({"message":"Chrome could not load the URL."}));
        }
        // A fresh Chrome window can leave focus in the address bar. Bring the
        // chosen tab forward only on explicit navigation. Private input still
        // checks the live focus, origin and element before writing anything.
        if !page.focused {
            let _ = self.cdp.call(session, "Page.bringToFront", json!({})).await;
        }
        Ok(json!({}))
    }

    pub(super) async fn back(&mut self, page: &Page) -> Result<()> {
        let session = Some(page.session.as_str());
        let history = self
            .cdp
            .call(session, "Page.getNavigationHistory", json!({}))
            .await?;
        let entry = history["currentIndex"]
            .as_u64()
            .and_then(|index| index.checked_sub(1))
            .and_then(|index| history["entries"].get(index as usize))
            .ok_or(Error::Rejected("No previous page."))?;
        if entry["url"] != "about:blank"
            && entry["url"]
                .as_str()
                .is_none_or(|url| http_url(url).is_err())
        {
            return Err(Error::Rejected(
                "Previous page requires Computer pixel tools.",
            ));
        }
        self.invalidate();
        self.cdp
            .call(
                session,
                "Page.navigateToHistoryEntry",
                json!({"entryId":entry["id"]}),
            )
            .await?;
        Ok(())
    }
}
