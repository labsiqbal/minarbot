use super::*;
use std::{collections::HashMap, fs};

fn fixture(home: &ProbeHome, script: &str) -> Result<Process> {
    Process::launch(
        Path::new("/bin/sh"),
        &["-c".into(), script.into()],
        &home.0,
        &HashMap::new(),
    )
}

#[tokio::test]
async fn codex_follows_the_cursor_filters_hidden_and_marks_default() -> Result<()> {
    let home = ProbeHome::new().map_err(|_| Failure::storage())?;
    let process = fixture(
        &home,
        r#"
        IFS= read -r request
        case "$request" in *'"method":"initialize"'*) ;; *) exit 1 ;; esac
        printf '%s\n' '{"id":1,"result":{}}'
        IFS= read -r request
        case "$request" in *'"method":"initialized"'*) ;; *) exit 1 ;; esac
        IFS= read -r request
        case "$request" in *'"method":"model/list"'*) ;; *) exit 1 ;; esac
        printf '%s\n' '{"id":2,"result":{"data":[{"id":"hidden","hidden":true},{"id":"sol","displayName":"Sol","isDefault":true}],"nextCursor":"page 2"}}'
        IFS= read -r request
        case "$request" in *'"cursor":"page 2"'*) ;; *) exit 1 ;; esac
        printf '%s\n' '{"id":3,"result":{"data":[{"id":"terra"}],"nextCursor":null}}'
    "#,
    )?;
    assert_eq!(
        response(probe_process(process, "codex", PROBE_TIMEOUT).await?),
        json!({"models":["sol","terra"],"catalog":[{"id":"sol","label":"Sol","default":true},{"id":"terra","label":"terra"}]})
    );
    Ok(())
}

#[tokio::test]
async fn codex_caps_paginated_catalogs() -> Result<()> {
    let home = ProbeHome::new().map_err(|_| Failure::storage())?;
    let process = fixture(
        &home,
        r#"
        read -r init
        printf '%s\n' '{"id":1,"result":{}}'
        read -r initialized
        id=2
        while read -r page; do
            printf '{"id":%d,"result":{"data":[],"nextCursor":"cursor-%d"}}\n' "$id" "$id"
            id=$((id + 1))
        done
    "#,
    )?;
    let result = probe_process(process, "codex", PROBE_TIMEOUT).await;
    assert!(
        matches!(result, Err(error) if error.status == 502 && error.message.contains("pagination limit"))
    );
    Ok(())
}

#[tokio::test]
async fn claude_reads_initialize_catalog_after_stdin_closes() -> Result<()> {
    let home = ProbeHome::new().map_err(|_| Failure::storage())?;
    let process = fixture(
        &home,
        r#"
        IFS= read -r request
        case "$request" in *'"subtype":"initialize"'*) ;; *) exit 1 ;; esac
        if read -r extra; then exit 1; fi
        printf '%s\n' '{"type":"control_response","response":{"subtype":"success","request_id":"init","response":{"models":[{"value":"default","displayName":"Default (recommended)"},{"value":"opus","displayName":"Opus"}]}}}'
    "#,
    )?;
    assert_eq!(
        response(probe_process(process, "claude", PROBE_TIMEOUT).await?),
        json!({"models":["default","opus"],"catalog":[{"id":"default","label":"Default (recommended)","default":true},{"id":"opus","label":"Opus"}]})
    );
    Ok(())
}

#[tokio::test]
async fn timeout_kills_the_probe() -> crate::db::Result<()> {
    let home = ProbeHome::new()?;
    let process = fixture(&home, r#"printf '%s' "$$" > pid; exec /bin/sleep 60"#)
        .map_err(|error| error.message)?;
    let (result, pid) = tokio::join!(
        probe_process(process, "claude", Duration::from_millis(500)),
        timeout(Duration::from_secs(2), async {
            loop {
                if let Some(pid) = fs::read_to_string(home.0.join("pid"))
                    .ok()
                    .and_then(|pid| pid.parse::<u32>().ok())
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }),
    );
    assert!(
        matches!(result, Err(error) if error.status == 502 && error.message.contains("timed out"))
    );
    let pid = pid?;
    timeout(Duration::from_secs(2), async {
        while Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    Ok(())
}
