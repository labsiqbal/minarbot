use super::{
    tabs::SessionState,
    types::{Out, Track, MAX_TABS_PER_SESSION},
};
use crate::computer::Result;
use serde_json::{json, Value};

fn drive_create_and_attach(
    state: &mut SessionState,
    outputs: Vec<Out>,
    next_id: &mut u64,
    new_tid: &str,
    new_sid: &str,
) {
    let mut create_id = None;
    for item in &outputs {
        if let Out::Cdp {
            method: "Target.createTarget",
            track: Track::Create,
            ..
        } = item
        {
            *next_id += 1;
            state.record_sent(Track::Create, *next_id);
            create_id = Some(*next_id);
        }
    }
    if let Some(cid) = create_id {
        let out2 = state.handle_cdp_msg(&json!({
            "id": cid,
            "result": { "targetId": new_tid }
        }));
        let mut attach_id = None;
        for item in &out2 {
            if let Out::Cdp {
                method: "Target.attachToTarget",
                track: Track::Attach,
                ..
            } = item
            {
                *next_id += 1;
                state.record_sent(Track::Attach, *next_id);
                attach_id = Some(*next_id);
            }
        }
        if let Some(aid) = attach_id {
            let out3 = state.handle_cdp_msg(&json!({
                "id": aid,
                "result": { "sessionId": new_sid }
            }));
            for item in &out3 {
                if let Out::SwitchActive { .. } = item {
                    *next_id += 1;
                    state.record_sent(Track::Screenshot, *next_id);
                }
            }
        }
    }
}

#[test]
fn init_new_select_close_tabs_and_popup() -> Result<()> {
    let mut state = SessionState::new("t1".into(), "s1".into(), Some("ctx1".into()));
    let mut id = 10_u64;

    let out = state.handle_client_cmd(&json!({
        "type": "init",
        "tabs": [
            { "clientKey": 1, "url": "https://example.com" },
            { "clientKey": 2, "url": "https://minarbot.com" }
        ],
        "activeClientKey": 2
    }));
    assert_eq!(state.tabs[0].client_key, Some(1));
    assert_eq!(state.tabs[0].url, "https://example.com/");
    drive_create_and_attach(&mut state, out, &mut id, "t2", "s2");
    assert_eq!(state.tabs.len(), 2);
    assert_eq!(state.active_target, "t2");
    assert_eq!(state.tabs[1].client_key, Some(2));
    assert_eq!(state.tabs[1].url, "https://minarbot.com/");

    // Selecting tab 1 switches active target and screencast.
    let out = state.handle_client_cmd(&json!({ "type": "selectTab", "tabId": "t1" }));
    assert!(out.iter().any(|item| matches!(
        item,
        Out::SwitchActive {
            prev_session: Some(prev),
            next_session,
            next_target,
        } if prev == "s2" && next_session == "s1" && next_target == "t1"
    )));
    assert_eq!(state.active_target, "t1");

    // Popup created by page (has openerId) attaches as a new active tab.
    let out = state.handle_cdp_msg(&json!({
        "method": "Target.targetCreated",
        "params": {
            "targetInfo": {
                "targetId": "t3",
                "type": "page",
                "openerId": "t1",
                "url": "https://example.org/popup"
            }
        }
    }));
    id += 1;
    assert!(out.iter().any(|item| matches!(
        item,
        Out::Cdp {
            method: "Target.attachToTarget",
            track: Track::Attach,
            ..
        }
    )));
    state.record_sent(Track::Attach, id);
    let _ = state.handle_cdp_msg(&json!({
        "id": id,
        "result": { "sessionId": "s3" }
    }));
    assert_eq!(state.tabs.len(), 3);
    assert_eq!(state.active_target, "t3");

    // Closing active tab activates adjacent tab and closes target.
    let out = state.handle_client_cmd(&json!({ "type": "closeTab", "tabId": "t3" }));
    assert!(out.iter().any(|item| matches!(
        item,
        Out::Cdp {
            method: "Target.closeTarget",
            params,
            ..
        } if params["targetId"] == "t3"
    )));
    assert_eq!(state.tabs.len(), 2);
    assert_eq!(state.active_target, "t2");

    // Closing down to 1 tab and closing the last tab resets to blank instead of closing Chrome.
    let _ = state.handle_client_cmd(&json!({ "type": "closeTab", "tabId": "t2" }));
    assert_eq!(state.tabs.len(), 1);
    let out = state.handle_client_cmd(&json!({
        "type": "closeTab",
        "tabId": "t1",
        "newClientKey": 9
    }));
    assert_eq!(state.tabs.len(), 1);
    assert_eq!(state.tabs[0].client_key, Some(9));
    assert!(state.tabs[0].url.is_empty());
    assert!(out.iter().any(|item| matches!(
        item,
        Out::Cdp {
            method: "Page.navigate",
            params,
            ..
        } if params["url"] == "about:blank"
    )));
    Ok(())
}

#[test]
fn tab_cap_and_create_context_fallback_and_screencast_filter() -> Result<()> {
    let mut state = SessionState::new("t1".into(), "s1".into(), Some("ctx1".into()));
    let mut id = 1_u64;

    // Simulate context rejection retry.
    let _ = state.handle_client_cmd(&json!({ "type": "newTab", "clientKey": 2 }));
    id += 1;
    state.record_sent(Track::Create, id);
    let retry_out = state.handle_cdp_msg(&json!({
        "id": id,
        "error": { "code": -32000, "message": "No such browser context" }
    }));
    assert!(retry_out.iter().any(|item| matches!(
        item,
        Out::Cdp {
            method: "Target.createTarget",
            params,
            track: Track::Create,
            ..
        } if params.get("browserContextId").is_none()
    )));
    drive_create_and_attach(&mut state, retry_out, &mut id, "t2", "s2");

    // Screencast frames from inactive tab s1 are acked but not forwarded to WS.
    let frame_out = state.handle_cdp_msg(&json!({
        "method": "Page.screencastFrame",
        "sessionId": "s1",
        "params": { "sessionId": 42, "data": "abc" }
    }));
    assert!(frame_out.iter().any(|item| matches!(
        item,
        Out::Cdp {
            method: "Page.screencastFrameAck",
            ..
        }
    )));
    assert!(!frame_out
        .iter()
        .any(|item| matches!(item, Out::Ws(v) if v["type"] == "frame")));

    // Fill up to MAX_TABS_PER_SESSION.
    for i in 3..=MAX_TABS_PER_SESSION {
        let out = state.handle_client_cmd(&json!({ "type": "newTab", "clientKey": i as u64 }));
        drive_create_and_attach(&mut state, out, &mut id, &format!("t{i}"), &format!("s{i}"));
    }
    assert_eq!(state.tabs.len(), MAX_TABS_PER_SESSION);

    // Extra newTab navigates active tab instead of creating another tab.
    let out = state.handle_client_cmd(&json!({
        "type": "newTab",
        "clientKey": 99,
        "url": "https://example.com/capped"
    }));
    assert_eq!(state.tabs.len(), MAX_TABS_PER_SESSION);
    assert!(out.iter().any(|item| matches!(
        item,
        Out::Cdp {
            method: "Page.navigate",
            params,
            ..
        } if params["url"] == "https://example.com/capped"
    )));
    let _: Value = state.tabs_snapshot();
    Ok(())
}

#[test]
fn remember_login_query_defaults_off_and_capture_collects_text_and_screenshot() {
    assert!(!super::wants_remember_login(None));
    assert!(!super::wants_remember_login(Some("remember=0")));
    assert!(!super::wants_remember_login(Some("remember=false")));
    assert!(super::wants_remember_login(Some("remember=1")));
    assert!(super::wants_remember_login(Some("foo=bar&remember=true")));
    assert!(!super::CAPTURE_PAGE_JS.contains("cookie"));
    assert!(!super::CAPTURE_PAGE_JS.contains("localStorage"));

    let mut cap = super::PendingCapture {
        eval_id: Some(10),
        shot_id: Some(11),
        url: "https://example.com".into(),
        title: "Old".into(),
        text: String::new(),
        screenshot: None,
    };
    assert!(!cap.is_ready());
    assert!(cap.handle_cdp(&json!({
        "id": 10,
        "result": {
            "result": {
                "value": r#"{"url":"https://example.com/docs","title":"Docs","text":"Hello world"}"#
            }
        }
    })));
    assert!(!cap.is_ready());
    assert!(cap.handle_cdp(&json!({
        "id": 11,
        "result": { "data": "ZmFrZWpwZWc=" }
    })));
    assert!(cap.is_ready());
    let out = cap.payload();
    assert_eq!(out["type"], "captured");
    assert_eq!(out["url"], "https://example.com/docs");
    assert_eq!(out["title"], "Docs");
    assert_eq!(out["text"], "Hello world");
    assert_eq!(out["screenshot"], "ZmFrZWpwZWc=");
}

#[test]
fn resize_and_init_viewport_clamp_and_deduplicate() {
    let mut state = SessionState::new("t1".into(), "s1".into(), None);
    assert_eq!(state.viewport.width, 1280);
    assert_eq!(state.viewport.height, 800);

    // Init with custom panel size applies viewport before navigation.
    let out = state.handle_client_cmd(&json!({
        "type": "init",
        "width": 720,
        "height": 900,
        "tabs": [{ "clientKey": 1, "url": "https://example.com" }],
        "activeClientKey": 1
    }));
    assert_eq!(state.viewport.width, 720);
    assert_eq!(state.viewport.height, 900);
    assert!(matches!(
        out.first(),
        Some(Out::ApplyViewport(v)) if v.width == 720 && v.height == 900
    ));
    assert!(out.iter().any(|item| matches!(
        item,
        Out::Ws(v) if v["type"] == "viewport" && v["width"] == 720 && v["height"] == 900
    )));

    // Identical resize is a no-op.
    assert!(state
        .handle_client_cmd(&json!({ "type": "resize", "width": 720, "height": 900 }))
        .is_empty());

    // Extreme dimensions are clamped safely.
    let out = state.handle_client_cmd(&json!({
        "type": "resize",
        "width": 100,
        "height": 9999
    }));
    assert_eq!(state.viewport.width, 320);
    assert_eq!(state.viewport.height, 1600);
    assert!(out
        .iter()
        .any(|item| matches!(item, Out::ApplyViewport(v) if v.width == 320 && v.height == 1600)));

    // Invalid dimensions are ignored.
    assert!(state
        .handle_client_cmd(&json!({ "type": "resize", "width": 0, "height": -50 }))
        .is_empty());
}
