use super::*;
use axum::http::header;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(prefix: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn bundles_stylesheets_css_urls_deferred_scripts_and_rejects_traversal() -> Result<()> {
    let root = TempDir::new("minarbot-ws-preview").map_err(|_| Failure::storage())?;
    let outside_css = root.0.join("outside.css");
    std::fs::write(
        &outside_css,
        "body { background: red; /* OUTSIDE_SECRET */ }",
    )
    .map_err(|_| Failure::storage())?;

    let ws = root.0.join("workspace");
    std::fs::create_dir_all(ws.join("assets")).map_err(|_| Failure::storage())?;
    std::fs::write(
        ws.join("tokens.css"),
        ":root { --accent: #7c5cff; --logo: url('./assets/wave.svg?v=1'); }",
    )
    .map_err(|_| Failure::storage())?;
    std::fs::write(
        ws.join("layout.css"),
        ".synth-grid { display: grid; gap: 16px; }",
    )
    .map_err(|_| Failure::storage())?;
    std::fs::write(
        ws.join("assets/wave.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"></svg>",
    )
    .map_err(|_| Failure::storage())?;
    let synth_js = b"window.NebulaSynth = { ready: true };";
    std::fs::write(ws.join("synth.js"), synth_js).map_err(|_| Failure::storage())?;
    let app_mjs = b"console.log('nebula module');";
    std::fs::write(ws.join("app.mjs"), app_mjs).map_err(|_| Failure::storage())?;

    let index_html = br#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <link rel="stylesheet" href="./tokens.css">
  <link href="./layout.css?cache=1#main" rel="StyleSheet" />
  <link rel="stylesheet" href="../outside.css">
  <link rel="stylesheet" href="https://evil.example/remote.css">
  <style>.hero { background-image: url("./assets/wave.svg"); }</style>
  <script defer src="./synth.js"></script>
  <script type="module" src="./app.mjs"></script>
  <script src="../outside.js"></script>
</head>
<body>
  <main id="app" class="synth-grid">
    <button type="button" id="play">Play</button>
    <img class="wave" src="./assets/wave.svg" alt="Waveform">
  </main>
</body>
</html>"#;

    let bundled = bundle(&ws, "index.html", "index.html", index_html)?;

    // Local stylesheets are inlined as <style> blocks preserving rules & custom properties.
    assert!(bundled.contains("--accent: #7c5cff;"));
    assert!(bundled.contains(".synth-grid { display: grid; gap: 16px; }"));

    // CSS url(...) inside both inlined stylesheet and inline <style> are data-URI encoded.
    let expected_svg_b64 =
        STANDARD.encode(b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"></svg>");
    let expected_svg_uri = format!("data:image/svg+xml;base64,{expected_svg_b64}");
    assert!(bundled.contains(&format!("url(\"{expected_svg_uri}\")")));
    assert!(bundled.contains(&format!("src=\"{expected_svg_uri}\"")));

    // Deferred and module scripts keep attributes intact and rewrite src to base64 data URLs.
    let expected_synth_src = format!("data:text/javascript;base64,{}", STANDARD.encode(synth_js));
    assert!(bundled.contains(&format!(
        "<script defer src=\"{expected_synth_src}\"></script>"
    )));
    let expected_app_src = format!("data:text/javascript;base64,{}", STANDARD.encode(app_mjs));
    assert!(bundled.contains(&format!(
        "<script type=\"module\" src=\"{expected_app_src}\"></script>"
    )));

    // Interactive markup (<button>, id, class) is preserved untouched.
    assert!(bundled.contains("<button type=\"button\" id=\"play\">Play</button>"));

    // Parent traversal `../outside.css` is strictly rejected and never read from disk.
    assert!(!bundled.contains("OUTSIDE_SECRET"));
    assert_eq!(resolve_workspace_path("", "../outside.css"), None);
    assert_eq!(resolve_workspace_path("sub", "../outside.css"), None);
    assert_eq!(resolve_workspace_path("", "/etc/passwd"), None);
    assert_eq!(resolve_workspace_path("", "//evil.example/a.css"), None);
    assert_eq!(resolve_workspace_path("", "javascript:alert(1)"), None);

    // Render response sets a strict zero-network sandbox CSP and no attachment disposition.
    let response = render(bundled);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    assert!(response
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .is_none());
    let csp = response
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(csp, WORKSPACE_PREVIEW_CSP);
    // The page runs in an opaque origin however it is opened, not only
    // inside the panel's sandboxed frame.
    assert!(csp.contains("sandbox allow-scripts;"));
    assert!(!csp.contains("allow-same-origin"));
    assert!(csp.contains("connect-src 'none'"));
    assert!(csp.contains("frame-ancestors 'self'"));
    Ok(())
}

#[test]
fn enforces_extension_utf8_size_limits_and_subdir_relative_resolution() -> Result<()> {
    let root = TempDir::new("minarbot-ws-preview-limits").map_err(|_| Failure::storage())?;
    let ws = root.0.join("ws");
    std::fs::create_dir_all(ws.join("demos/synth")).map_err(|_| Failure::storage())?;
    std::fs::write(ws.join("demos/synth/theme.css"), "body { color: #eef; }")
        .map_err(|_| Failure::storage())?;

    let sub_html = b"<!doctype html><link rel=\"stylesheet\" href=\"./theme.css\"><h1>Sub</h1>";
    let out = bundle(&ws, "demos/synth/index.htm", "index.htm", sub_html)?;
    assert!(out.contains("body { color: #eef; }"));

    assert_eq!(
        bundle(&ws, "readme.txt", "readme.txt", b"hi")
            .err()
            .map(|e| e.status),
        Some(415)
    );
    assert_eq!(
        bundle(&ws, "bad.html", "bad.html", &[0xff, 0xfe])
            .err()
            .map(|e| e.status),
        Some(415)
    );
    assert_eq!(
        bundle(
            &ws,
            "huge.html",
            "huge.html",
            &vec![b'a'; MAX_HTML_BYTES + 1]
        )
        .err()
        .map(|e| e.status),
        Some(413)
    );
    Ok(())
}
