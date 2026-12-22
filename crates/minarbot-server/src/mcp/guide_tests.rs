use super::*;

#[test]
fn guide_pages_link_only_known_screens() -> Result<()> {
    let screens = screens()?;
    let missing: Vec<&str> = PAGES
        .split("[[")
        .skip(1)
        .filter_map(|rest| rest.split_once("]]").map(|(key, _)| key))
        .filter(|key| screens.get(*key).is_none())
        .collect();
    assert!(
        missing.is_empty(),
        "guide links without a screen: {missing:?}"
    );
    Ok(())
}

/// Vulp's screen for each Settings section. A new section must choose one.
fn settings_screen(route: crate::appearance::SettingsRoute) -> Option<&'static str> {
    use crate::appearance::SettingsRoute::*;
    match route {
        Index => None,
        // minarbot.com is not available yet.
        Hub => None,
        General => Some("settings.general"),
        Voice => Some("settings.voice"),
        Appearance => Some("settings.appearance"),
        Machines => Some("settings.machines"),
        Devices => Some("settings.devices"),
        Computer => Some("settings.computer"),
        Updates => Some("settings.updates"),
        Usage => Some("settings.usage"),
        Data => Some("settings.data"),
        Backup => Some("settings.backup"),
        External => Some("settings.external"),
        Providers => Some("settings.providers"),
        Vault => Some("settings.vault"),
        Email => Some("settings.email"),
        Decisions => Some("settings.decisions"),
        ConnectedApps => Some("settings.connected-apps"),
        Mcp => Some("settings.mcp"),
        Skills => Some("settings.skills"),
    }
}

#[test]
fn guide_pages_cover_every_settings_section() -> Result<()> {
    use crate::appearance::SettingsRoute::*;
    let screens = screens()?;
    let mut missing = Vec::new();
    for route in [
        General,
        Voice,
        Appearance,
        Machines,
        Devices,
        Computer,
        Updates,
        Usage,
        Data,
        Backup,
        External,
        Providers,
        Vault,
        Email,
        Decisions,
        ConnectedApps,
        Mcp,
        Skills,
    ] {
        let key = settings_screen(route).ok_or_else(Failure::storage)?;
        let path = screens.get(key).map(|screen| string(screen, "path"));
        if path.and_then(crate::appearance::SettingsRoute::from_path) != Some(route)
            || !PAGES.contains(&format!("[[{key}]]"))
        {
            missing.push(key);
        }
    }
    assert!(
        missing.is_empty(),
        "Settings sections Vulp does not describe: {missing:?}"
    );
    Ok(())
}

fn seed_prerequisite_change(
    db: &Connection,
    turn_id: &str,
    change_id: &str,
    request_id: &str,
    package: &str,
    expires: i64,
) -> Result<(Value, Value)> {
    let plan = json!({
        "tool": "repair_host_prerequisite",
        "vulpPrerequisiteOperation": "repair_host_prerequisite",
        "prerequisiteId": "browser",
        "recipe": "chrome_deb_apt",
        "needsSudoPassword": false,
        "target": {
            "prerequisite": "Chrome or Chromium",
            "platform": "Ubuntu 24.04 LTS (x86_64)",
        },
        "settings": {
            "package": package,
            "command": "sudo sh -c 'true'",
            "requiresSudo": true,
            "sudoPassword": "Not required (passwordless or root)",
        },
    });
    let shown = preview(&plan)?;
    let digest = crate::db::digest(&plan.to_string());
    db.execute(
        "INSERT INTO guide_changes(id,turn,request,plan,digest,expires) VALUES(?,?,?,?,?,?)",
        params![
            change_id,
            turn_id,
            request_id,
            plan.to_string(),
            digest,
            expires
        ],
    )?;
    Ok((plan, shown))
}

#[test]
fn apply_outcomes_persist_across_reloads_for_verified_failed_and_unverified() -> Result<()> {
    let fixture = crate::turns::test_support::Fixture::open()
        .map_err(|err| error(500, format!("fixture: {err}")))?;
    let turn_id = "11111111-1111-4111-8111-111111111111";
    let ok_id = "22222222-2222-4222-8222-222222222222";
    let fail_id = "33333333-3333-4333-8333-333333333333";
    let unverified_id = "44444444-4444-4444-8444-444444444444";
    let now = fixture.state.config.now();
    {
        let lock = fixture
            .state
            .database
            .lock()
            .map_err(|_| Failure::storage())?;
        initialize(&lock.connection)?;
        lock.connection.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES(?,?,?,'done','2026-12-16T00:00:00Z')",
            params![turn_id, ID, "Install browser"],
        )?;
        seed_prerequisite_change(
            &lock.connection,
            turn_id,
            ok_id,
            "req-1",
            "google-chrome-stable",
            now + TTL_MS,
        )?;
        seed_prerequisite_change(
            &lock.connection,
            turn_id,
            fail_id,
            "req-2",
            "google-chrome-stable",
            now + TTL_MS,
        )?;
        seed_prerequisite_change(
            &lock.connection,
            turn_id,
            unverified_id,
            "req-3",
            "bubblewrap",
            now + TTL_MS,
        )?;
    }

    let ok_msg =
        "Installed google-chrome-stable. Verified: Installed (/usr/bin/google-chrome-stable).";
    let fail_msg =
        "Could not install google-chrome-stable: dpkg lock held. Current check: Not installed.";
    let unverified_msg =
        "Installer finished for bubblewrap, but the prerequisite check still reports: Not installed.";

    assert_eq!(
        record_apply(
            &fixture.state,
            ok_id,
            &Ok(json!({"message": ok_msg, "verified": true}))
        )?,
        "applied"
    );
    assert_eq!(
        record_apply(&fixture.state, fail_id, &Err(error(409, fail_msg)))?,
        "failed"
    );
    assert_eq!(
        record_apply(
            &fixture.state,
            unverified_id,
            &Err(error(409, unverified_msg))
        )?,
        "failed"
    );

    let lock = fixture
        .state
        .database
        .lock()
        .map_err(|_| Failure::storage())?;
    let loaded = actions(&lock.connection, turn_id, now)?;
    let changes = loaded["changes"].as_array().ok_or_else(Failure::storage)?;
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[0]["status"], "applied");
    assert_eq!(changes[0]["message"], ok_msg);
    assert_eq!(changes[1]["status"], "failed");
    assert_eq!(changes[1]["message"], fail_msg);
    assert_eq!(changes[2]["status"], "failed");
    assert_eq!(changes[2]["message"], unverified_msg);
    Ok(())
}

#[test]
fn repeated_or_concurrent_prerequisite_apply_cannot_start_second_install() -> Result<()> {
    let fixture = crate::turns::test_support::Fixture::open()
        .map_err(|err| error(500, format!("fixture: {err}")))?;
    let turn_id = "55555555-5555-4555-8555-555555555555";
    let first_id = "66666666-6666-4666-8666-666666666666";
    let second_id = "77777777-7777-4777-8777-777777777777";
    let now = fixture.state.config.now();
    let (_p1, shown1, _p2, shown2) = {
        let lock = fixture
            .state
            .database
            .lock()
            .map_err(|_| Failure::storage())?;
        initialize(&lock.connection)?;
        lock.connection.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES(?,?,?,'done','2026-12-16T00:00:00Z')",
            params![turn_id, ID, "Install browser"],
        )?;
        let (p1, s1) = seed_prerequisite_change(
            &lock.connection,
            turn_id,
            first_id,
            "req-1",
            "google-chrome-stable",
            now + TTL_MS,
        )?;
        let (p2, s2) = seed_prerequisite_change(
            &lock.connection,
            turn_id,
            second_id,
            "req-2",
            "bubblewrap",
            now + TTL_MS,
        )?;
        (p1, s1, p2, s2)
    };
    fixture.state.turns.repair_secrets.stage(
        second_id.to_owned(),
        "second-sudo-secret".into(),
        std::time::Duration::from_secs(60),
    );

    let guard1 = {
        let lock = fixture
            .state
            .database
            .lock()
            .map_err(|_| Failure::storage())?;
        let (_, guard) = claim(
            &fixture.state,
            &lock.connection,
            first_id,
            now,
            "apply",
            &shown1,
            None,
        )?;
        // Repeating Apply on the same in-flight card is rejected cleanly.
        let repeat = claim(
            &fixture.state,
            &lock.connection,
            first_id,
            now,
            "apply",
            &shown1,
            None,
        )
        .err()
        .ok_or_else(|| error(500, "expected repeat apply to fail"))?;
        assert_eq!(repeat.status, 409);
        assert!(repeat.message.contains("already being applied"));

        // Applying a second prerequisite repair card while the first runs is rejected
        // and leaves the second card pending with its staged secret intact.
        let concurrent = claim(
            &fixture.state,
            &lock.connection,
            second_id,
            now,
            "apply",
            &shown2,
            None,
        )
        .err()
        .ok_or_else(|| error(500, "expected concurrent apply to fail"))?;
        assert_eq!(concurrent.status, 409);
        assert!(concurrent
            .message
            .contains("Another prerequisite installation"));

        let second_row = one(
            &lock.connection,
            "SELECT status FROM guide_changes WHERE id=?",
            [second_id],
        )?
        .ok_or_else(Failure::storage)?;
        assert_eq!(second_row["status"], "pending");
        guard
    };

    // Once the first install finishes and drops its guard, the second card can apply.
    drop(guard1);
    let lock = fixture
        .state
        .database
        .lock()
        .map_err(|_| Failure::storage())?;
    let (_, guard2) = claim(
        &fixture.state,
        &lock.connection,
        second_id,
        now,
        "apply",
        &shown2,
        None,
    )?;
    assert!(guard2.is_some());
    assert_eq!(
        fixture
            .state
            .turns
            .repair_secrets
            .take(second_id)
            .as_deref(),
        Some("second-sudo-secret")
    );
    Ok(())
}

#[test]
fn initialize_migrates_legacy_guide_changes_table_without_outcome_column() -> Result<()> {
    let fixture = crate::turns::test_support::Fixture::open()
        .map_err(|err| error(500, format!("fixture: {err}")))?;
    let lock = fixture
        .state
        .database
        .lock()
        .map_err(|_| Failure::storage())?;
    lock.connection.execute_batch(
        "DROP TABLE IF EXISTS guide_changes;
         CREATE TABLE guide_changes(
             id TEXT PRIMARY KEY, turn TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
             request TEXT NOT NULL, plan TEXT NOT NULL, digest TEXT NOT NULL,
             expires INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'pending'
                 CHECK(status IN ('pending','applying','applied','cancelled','expired','failed','unknown')),
             UNIQUE(turn,request)
         ) STRICT;",
    )?;
    initialize(&lock.connection)?;
    let cols = all(&lock.connection, "PRAGMA table_info(guide_changes)", [])?;
    for expected in [
        "outcome",
        "reviewed_at",
        "reviewed_by_machine",
        "reviewed_by_machine_name",
        "continue_after_apply",
        "followup_reported",
        "followup_turn",
        "followup_data",
    ] {
        assert!(
            cols.iter().any(|c| c["name"] == expected),
            "missing column {expected}"
        );
    }
    assert!(exists(
        &lock.connection,
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='guide_turn_sources'",
        [],
    )?);
    Ok(())
}

#[test]
fn remote_claim_records_source_machine_and_prevents_replay_or_mismatch() -> Result<()> {
    let fixture = crate::turns::test_support::Fixture::open()
        .map_err(|err| error(500, format!("fixture: {err}")))?;
    let turn_id = "88888888-8888-4888-8888-888888888881";
    let change_a = "88888888-8888-4888-8888-888888888882";
    let change_b = "88888888-8888-4888-8888-888888888883";
    let now = fixture.state.config.now();
    let reviewer = crate::computer::ReviewMachine {
        id: "99999999-9999-4999-8999-999999999991".into(),
        name: "Studio".into(),
    };
    let lock = fixture
        .state
        .database
        .lock()
        .map_err(|_| Failure::storage())?;
    initialize(&lock.connection)?;
    lock.connection.execute(
        "INSERT INTO turns(id,agent,text,status,created) VALUES(?,?,?,'done','2026-12-16T00:00:00Z')",
        params![turn_id, ID, "Create agent"],
    )?;
    let (_, shown_a) = seed_prerequisite_change(
        &lock.connection,
        turn_id,
        change_a,
        "req-a",
        "google-chrome-stable",
        now + TTL_MS,
    )?;
    let (_, shown_b) = seed_prerequisite_change(
        &lock.connection,
        turn_id,
        change_b,
        "req-b",
        "bubblewrap",
        now + TTL_MS,
    )?;

    // Pointing card B's preview at card A's ID is rejected.
    let mismatch = claim(
        &fixture.state,
        &lock.connection,
        change_a,
        now,
        "cancel",
        &shown_b,
        Some(&reviewer),
    )
    .err()
    .ok_or_else(|| error(500, "expected mismatch failure"))?;
    assert_eq!(mismatch.status, 409);

    // Cancelling from the paired machine records its ID, name, and timestamp.
    let (_, guard) = claim(
        &fixture.state,
        &lock.connection,
        change_a,
        now,
        "cancel",
        &shown_a,
        Some(&reviewer),
    )?;
    assert!(guard.is_none());

    // Replaying the same review is rejected.
    let replay = claim(
        &fixture.state,
        &lock.connection,
        change_a,
        now,
        "apply",
        &shown_a,
        Some(&reviewer),
    )
    .err()
    .ok_or_else(|| error(500, "expected replay failure"))?;
    assert_eq!(replay.status, 409);

    let loaded = actions(&lock.connection, turn_id, now)?;
    let first = &loaded["changes"][0];
    assert_eq!(first["status"], "cancelled");
    assert_eq!(first["reviewedAt"], now);
    assert_eq!(first["reviewedBy"]["machine"], reviewer.id);
    assert_eq!(first["reviewedBy"]["name"], "Studio");
    assert!(loaded["changes"][1].get("reviewedBy").is_none());
    Ok(())
}

#[test]
fn viewer_context_and_proposal_context_reflect_live_owner_pairing() -> Result<()> {
    let fixture = crate::turns::test_support::Fixture::open()
        .map_err(|err| error(500, format!("fixture: {err}")))?;
    let lock = fixture
        .state
        .database
        .lock()
        .map_err(|_| Failure::storage())?;
    let db = &lock.connection;
    initialize(db)?;
    let now = fixture.state.config.now();
    db.execute(
        "UPDATE environment_identity SET name='Workshop' WHERE singleton=1",
        [],
    )?;
    let local_turn = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
    let owner_turn = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
    let shared_turn = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3";
    for turn in [local_turn, owner_turn, shared_turn] {
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES(?,?,?,'running','2026-12-16T00:00:00Z')",
            params![turn, ID, "Create an agent"],
        )?;
    }
    db.execute(
        "INSERT INTO mcp_server_tokens(id,token_hash,kind,name,scopes,created,revoked,expires,request_digest)
         VALUES('tok-owner','h1','peer','Studio','[\"agents:message\",\"agents:operate\",\"machines:settings\"]',?,NULL,NULL,'d1')",
        [now],
    )?;
    db.execute(
        "INSERT INTO mcp_server_tokens(id,token_hash,kind,name,scopes,created,revoked,expires,request_digest)
         VALUES('tok-shared','h2','peer','Guest','[\"agents:message\",\"agents:operate\"]',?,NULL,NULL,'d2')",
        [now],
    )?;
    db.execute(
        "INSERT INTO paired_machines(environment_id,name,origin,token,local_token_id,return_token,state,status,version,last_seen,agents,allow_agent_messaging)
         VALUES('env-owner','Studio','https://studio.example','t','tok-owner','r','paired','online','0.35.1',?,'[]',1)",
        [now],
    )?;
    db.execute(
        "INSERT INTO paired_machines(environment_id,name,origin,token,local_token_id,return_token,state,status,version,last_seen,agents,allow_agent_messaging)
         VALUES('env-shared','Guest','https://guest.example','t','tok-shared','r','paired','online','0.35.1',?,'[]',1)",
        [now],
    )?;
    db.execute(
        "INSERT INTO guide_turn_sources(turn,machine,machine_name,token_id) VALUES(?,'env-owner','Studio','tok-owner')",
        [owner_turn],
    )?;
    db.execute(
        "INSERT INTO guide_turn_sources(turn,machine,machine_name,token_id) VALUES(?,'env-shared','Guest','tok-shared')",
        [shared_turn],
    )?;

    // Local turn has no remote note or proposal block.
    assert!(turn_review_hint(db, local_turn, now)?.is_empty());
    assert!(proposal_context(db, local_turn, "create_agent", now)?.is_none());

    // Owner-paired remote turn allows regular proposals, blocks add_guide_machine.
    let owner_hint = turn_review_hint(db, owner_turn, now)?;
    assert!(owner_hint.contains("Studio"));
    assert!(owner_hint.contains("Apply or Cancel"));
    assert!(proposal_context(db, owner_turn, "create_agent", now)?.is_none());
    let add_machine =
        proposal_context(db, owner_turn, "add_guide_machine", now)?.ok_or_else(Failure::storage)?;
    assert_eq!(add_machine["reviewableHere"], false);
    assert_eq!(add_machine["reviewMachine"], "Workshop");

    // Shared (non-owner) remote turn warns Chief of Staff not to tell owner to click Apply.
    let shared_hint = turn_review_hint(db, shared_turn, now)?;
    assert!(shared_hint.contains("Guest"));
    assert!(shared_hint.contains("Workshop"));
    assert!(shared_hint.contains("Do NOT tell the owner to click Apply"));
    let shared_ctx =
        proposal_context(db, shared_turn, "create_agent", now)?.ok_or_else(Failure::storage)?;
    assert_eq!(shared_ctx["reviewableHere"], false);
    assert_eq!(shared_ctx["reviewMachine"], "Workshop");

    // Revoking the owner token flips the live viewer check to read-only immediately.
    db.execute(
        "UPDATE mcp_server_tokens SET revoked=? WHERE id='tok-owner'",
        [now],
    )?;
    let revoked_ctx =
        proposal_context(db, owner_turn, "create_agent", now)?.ok_or_else(Failure::storage)?;
    assert_eq!(revoked_ctx["reviewableHere"], false);
    assert_eq!(revoked_ctx["reviewMachine"], "Workshop");
    Ok(())
}

#[test]
fn eligibility_and_wake_allow_main_chat_and_secondary_conversations_only() {
    let base = json!({
        "agent": ID,
        "channel": null,
        "thread": null,
        "parent": null,
        "origin": null,
        "workflow_run": null,
    });
    assert!(eligible(&base));
    assert!(!is_wake(&base));
    assert!(can_route(&base));

    let mut thread_turn = base.clone();
    thread_turn["thread"] = json!("11111111-1111-4111-8111-111111111111");
    assert!(eligible(&thread_turn));
    assert!(!is_wake(&thread_turn));
    assert!(can_route(&thread_turn));

    let mut main_wake = base.clone();
    main_wake["origin"] = json!(super::super::vulp_report::WAKE_ORIGIN);
    main_wake["parent"] = json!("22222222-2222-4222-8222-222222222222");
    assert!(!eligible(&main_wake));
    assert!(is_wake(&main_wake));
    assert!(can_route(&main_wake));

    let mut thread_wake = main_wake.clone();
    thread_wake["thread"] = json!("11111111-1111-4111-8111-111111111111");
    assert!(!eligible(&thread_wake));
    assert!(is_wake(&thread_wake));
    assert!(is_handoff_wake(&thread_wake));
    assert!(!is_review_wake(&thread_wake));
    assert!(can_route(&thread_wake));

    let mut review_wake = base.clone();
    review_wake["origin"] = json!(REVIEW_WAKE_ORIGIN);
    review_wake["parent"] = json!("22222222-2222-4222-8222-222222222222");
    assert!(!eligible(&review_wake));
    assert!(is_wake(&review_wake));
    assert!(is_review_wake(&review_wake));
    assert!(!is_handoff_wake(&review_wake));
    assert!(can_route(&review_wake));

    // Channels, peer origins, non-wake parents, and workflow runs stay ineligible.
    for (field, value) in [
        ("channel", json!("33333333-3333-4333-8333-333333333333")),
        ("origin", json!("peer:remote")),
        ("parent", json!("22222222-2222-4222-8222-222222222222")),
        (
            "workflow_run",
            json!("44444444-4444-4444-8444-444444444444"),
        ),
    ] {
        let mut refused = thread_turn.clone();
        refused[field] = value;
        assert!(!eligible(&refused), "expected ineligible for {field}");
        assert!(!can_route(&refused), "expected non-routable for {field}");
    }
}

#[test]
fn chief_of_staff_instructions_match_direct_access_and_delegation() -> Result<()> {
    let fixture = crate::turns::test_support::Fixture::open()
        .map_err(|err| error(500, format!("fixture: {err}")))?;
    let lock = fixture
        .state
        .database
        .lock()
        .map_err(|_| Failure::storage())?;
    let db = &lock.connection;
    initialize(db)?;
    let prompt = instructions(
        db,
        &json!({
            "agent": ID,
            "channel": null,
            "thread": null,
            "parent": null,
            "origin": null,
            "workflow_run": null,
        }),
    );
    assert!(prompt.contains("look at and act on this machine yourself"));
    assert!(prompt.contains("hand project code and specialist execution to specialist agents"));
    assert!(prompt.contains("Call only the workspace tools a request actually needs"));
    assert!(!prompt.contains("for any command, file change, or network access"));
    assert!(!prompt.contains("before answering or acting"));
    Ok(())
}

#[tokio::test]
async fn chief_of_staff_identity_reflects_renamed_profile_and_self_tools() -> Result<()> {
    let fixture = crate::turns::test_support::Fixture::open()
        .map_err(|err| error(500, format!("fixture: {err}")))?;
    let turn_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1";
    let direct_turn = json!({
        "id": turn_id,
        "agent": ID,
        "channel": null,
        "thread": null,
        "parent": null,
        "origin": null,
        "workflow_run": null,
    });
    let mut wake_turn = direct_turn.clone();
    wake_turn["origin"] = json!(super::super::vulp_report::WAKE_ORIGIN);
    wake_turn["parent"] = json!("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2");
    {
        let lock = fixture
            .state
            .database
            .lock()
            .map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        crate::mcp::initialize(db)?;
        initialize(db)?;
        db.execute(
            "INSERT INTO turns(id,agent,text,status,created) VALUES(?,?,?,'running','2026-12-16T00:00:00Z')",
            params![turn_id, ID, "Who are you?"],
        )?;
        db.execute(
            "UPDATE agents SET name='Alpha', role='Head of Ops', revision=2 WHERE id=?",
            [ID],
        )?;
        assert_eq!(identity(db), ("Alpha".to_owned(), "Head of Ops".to_owned()));
        assert_eq!(display_name(db), "Alpha");
        let direct = instructions(db, &direct_turn);
        assert!(direct.contains(
            "You are Alpha (role: \"Head of Ops\", agent ID: 00000000-0000-4000-8000-000000000005)"
        ));
        assert!(direct.contains("current profile display name on this machine is \"Alpha\""));
        assert!(instructions(db, &wake_turn).contains("You are Alpha (role: \"Head of Ops\""));
    }

    let agents = call(
        &fixture.state,
        &direct_turn,
        "list_guide_agents",
        &json!({}),
    )
    .await?;
    assert_eq!(agents["self"]["id"], ID);
    assert_eq!(agents["self"]["name"], "Alpha");
    assert_eq!(agents["self"]["role"], "Head of Ops");
    assert_eq!(agents["self"]["revision"], 2);

    let connections = call(
        &fixture.state,
        &direct_turn,
        "list_guide_connections",
        &json!({}),
    )
    .await?;
    assert_eq!(connections["current"]["id"], ID);
    assert_eq!(connections["current"]["name"], "Alpha");
    assert_eq!(connections["current"]["role"], "Head of Ops");
    assert_eq!(connections["current"]["revision"], 2);

    {
        let lock = fixture
            .state
            .database
            .lock()
            .map_err(|_| Failure::storage())?;
        let db = &lock.connection;
        db.execute("UPDATE agents SET name='   ', role='' WHERE id=?", [ID])?;
        assert_eq!(identity(db), (NAME.to_owned(), ROLE.to_owned()));
    }
    Ok(())
}
