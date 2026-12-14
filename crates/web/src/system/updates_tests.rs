//! Tests for the Updates page's plan and status.

use super::*;

#[test]
fn fan_out_precedes_local_and_recovers_progress() -> Result<(), String> {
    let rows = (0..17)
        .map(|index| format!("peer-{index}"))
        .chain(["local".into()])
        .map(|id| Target {
            local: id == "local",
            name: id.clone(),
            id,
            current: "0.15.9".into(),
            target: Some("0.16.0".into()),
            source: Some(Source::Github),
            running: 0,
            skipped: None,
            status: "waiting".into(),
            reason: None,
            attempt_id: None,
        })
        .collect();
    let mut id = 0;
    let run = Run::plan(rows, || {
        id += 1;
        Ok(format!("request-{id}"))
    })?;
    assert_eq!(
        run.commands
            .iter()
            .map(|command| command.machines.len())
            .collect::<Vec<_>>(),
        [16, 1, 1]
    );
    assert_eq!(run.commands[2].machines, ["local"]);
    let raw = serde_json::to_string(&run).map_err(|error| error.to_string())?;
    let mut restored: Run = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    assert!(restored.valid());
    restored.commands[0].started_at = Some(1.0);
    restored.rows[0].refresh(&restored.commands[0], Some("0.16.0"), None, 2.0);
    assert_eq!(restored.rows[0].status, "done");
    assert!(newer("0.16.0", "0.16.0-beta"));
    assert!(!newer("0.16.0-beta2", "0.16.0-beta"));
    Ok(())
}

#[test]
fn unmanaged_local_target_reports_launcher_unavailable() -> Result<(), String> {
    let status: Status = serde_json::from_value(json!({
        "channel": "nightly",
        "current": { "id": "development", "version": "0.28.0", "notes": "", "created": "", "commit": "" },
        "launcherAvailable": false,
        "runningTurns": 0
    }))
    .map_err(|error| error.to_string())?;
    let rows = targets(&status, &[], &[], "This device".into());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].skipped.as_deref(), Some("Launcher unavailable"));
    assert!(status.offers().is_empty());
    Ok(())
}
