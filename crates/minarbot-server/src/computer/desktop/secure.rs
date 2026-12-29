//! Private values the server types into a Computer's focused field.

use super::{error, Desktop, Manager, Ordering, Result};

impl Desktop {
    /// Runs in development mode, where a private value never goes.
    pub(in crate::computer) fn develops(&self) -> bool {
        self.dev.lock().is_some()
    }
}

impl Manager {
    pub async fn secure_target(&self, agent: &str, origin: &str, target: &str) -> Result<String> {
        let d = self
            .get(agent)?
            .filter(|d| !d.develops())
            .ok_or_else(|| error(409, "Open the page and focus its field first."))?;
        let _gate = d.gate.lock().await;
        let reply = Self::request(&d, "secret-target", &[origin.into(), target.into()]).await;
        if reply.ok().as_deref() != Some(&[1]) {
            return Err(error(409, "Focus an editable field on the requested site."));
        }
        Ok(d.id.clone())
    }
    pub async fn secure_fill(
        &self,
        agent: &str,
        origin: &str,
        target: Option<(&str, &str)>,
        reference: Option<&str>,
        value: String,
    ) -> Result<bool> {
        let Some(d) = self.get(agent)?.filter(|d| !d.develops()) else {
            return Ok(false);
        };
        let _gate = d.gate.lock().await;
        if target.is_some_and(|(desktop, _)| d.id != desktop) {
            return Ok(false);
        }
        let token = target.map_or("", |(_, token)| token);
        let already_hidden = d.sensitive.swap(true, Ordering::SeqCst);
        let mut args = vec![origin.into(), token.into(), value];
        if let Some(reference) = reference {
            args.extend([
                reference.into(),
                d.browser_epoch.load(Ordering::SeqCst).to_string(),
            ]);
        }
        let reply = Self::request(&d, "secret-fill", &args).await.map_err(|_| {
            error(
                503,
                "Secure fill outcome is uncertain. Check Computer before trying again.",
            )
        })?;
        d.activity.store(crate::config::now(), Ordering::SeqCst);
        match reply.as_slice() {
            [1] => Ok(true),
            [0] => {
                d.sensitive.store(already_hidden, Ordering::SeqCst);
                Ok(false)
            }
            _ => Err(error(
                503,
                "Secure fill outcome is uncertain. Check Computer before trying again.",
            )),
        }
    }
}
