//! Browser capture belongs to the foreground page of the chosen server.
use url::Url;

pub fn trusted(current: Option<&Url>, configured: Option<&Url>, focused: bool) -> bool {
    focused
        && current
            .zip(configured)
            .is_some_and(|(current, configured)| {
                crate::connection::same_origin(current, configured)
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_requires_the_foreground_configured_server() -> crate::connection::Result<()> {
        let server = crate::connection::origin("https://server.example:4317")?;
        let page = server.join("/agents/voice")?;
        assert!(trusted(Some(&page), Some(&server), true));
        assert!(!trusted(Some(&page), Some(&server), false));
        assert!(!trusted(None, Some(&server), true));
        assert!(!trusted(Some(&page), None, true));
        for address in [
            "https://server.example:4318/",
            "http://server.example:4317/",
            "https://other.example/",
            "about:blank",
            "tauri://localhost/",
        ] {
            assert!(
                !trusted(Some(&Url::parse(address)?), Some(&server), true),
                "{address}"
            );
        }
        Ok(())
    }
}
