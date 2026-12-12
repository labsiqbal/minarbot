//! Chrome's command line for the UI smokes.

/// Headless Chrome with CDP on a pipe and nothing that reaches outside the
/// test.
pub(super) const CHROME: &[&str] = &[
    "--headless",
    "--remote-debugging-pipe",
    // Without a keyring, Chrome's first request waits ~25 s for the D-Bus
    // secret service.
    "--password-store=basic",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-gpu",
    "--disable-dev-shm-usage",
    "--disable-background-networking",
    "--disable-extensions",
    "--disable-sync",
    "--mute-audio",
    // Dictation and live conversations use a generated tone without a permission prompt.
    "--use-fake-device-for-media-stream",
    "--use-fake-ui-for-media-stream",
    "--hide-scrollbars",
];
