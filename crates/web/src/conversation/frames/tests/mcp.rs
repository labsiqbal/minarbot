//! MCP app messages.

use serde_json::{json, Value};

use super::{js, obj, Fake, FakeHost, Result, CHANNEL};
use crate::conversation::frames::{
    data::Data,
    mcp_app::{self, Admission, IdKey, Incoming, Requests},
};

fn envelope(rpc: Fake) -> Fake {
    obj(&[("channel", Fake::Str(CHANNEL.into())), ("rpc", rpc)])
}

fn mcp(data: &Fake) -> Option<Incoming<Fake>> {
    mcp_app::read_message(data, true, "null", CHANNEL)
}

fn request(id: Fake, method: &str) -> Fake {
    envelope(obj(&[
        ("jsonrpc", Fake::Str("2.0".into())),
        ("id", id),
        ("method", Fake::Str(method.into())),
    ]))
}

fn key(incoming: Option<Incoming<Fake>>) -> Option<IdKey> {
    match incoming? {
        Incoming::Request { key, .. } => Some(key),
        _ => None,
    }
}

#[test]
fn mcp_app_reads_requests_notifications_and_close() -> Result {
    assert_eq!(
        key(mcp(&request(js(json!("a")), "ping"))),
        Some(IdKey::Text("a".into()))
    );
    assert_eq!(
        key(mcp(&request(js(json!(7)), "ping"))),
        Some(IdKey::Number(7))
    );
    assert_eq!(
        key(mcp(&request(Fake::Num(-0.0), "ping"))),
        Some(IdKey::Number(0))
    );
    assert_eq!(
        key(mcp(&request(Fake::Num(9_007_199_254_740_991.0), "ping"))),
        Some(IdKey::Number(9_007_199_254_740_991))
    );
    assert_eq!(
        key(mcp(&request(Fake::Str("x".repeat(128)), "ping"))),
        Some(IdKey::Text("x".repeat(128)))
    );
    assert_eq!(
        key(mcp(&request(Fake::Lone(vec![0xd800]), "ping"))),
        Some(IdKey::Units(vec![0xd800]))
    );
    let Some(Incoming::Request { method, params, .. }) = mcp(&envelope(obj(&[
        ("jsonrpc", Fake::Str("2.0".into())),
        ("id", js(json!(1))),
        ("method", Fake::Str("tools/call".into())),
        ("params", js(json!({"name": "add"}))),
    ]))) else {
        return Err("request rejected".into());
    };
    assert_eq!(
        (
            method.as_str(),
            params.get("name").text().map(|text| text.value)
        ),
        ("tools/call", Some("add".into()))
    );
    let notification = envelope(obj(&[
        ("jsonrpc", Fake::Str("2.0".into())),
        ("method", Fake::Str("ui/notifications/initialized".into())),
    ]));
    assert!(
        matches!(mcp(&notification), Some(Incoming::Notification { method, params: Fake::Undefined }) if method == "ui/notifications/initialized")
    );
    assert!(matches!(
        mcp(&obj(&[
            ("channel", Fake::Str(CHANNEL.into())),
            ("closed", Fake::Bool(true))
        ])),
        Some(Incoming::Closed)
    ));
    Ok(())
}

#[test]
fn mcp_app_rejects_hostile_messages() -> Result {
    let ping = request(js(json!(1)), "ping");
    assert!(mcp(&ping).is_some());
    // Wrong source, origin or channel.
    assert!(mcp_app::read_message(&ping, false, "null", CHANNEL).is_none());
    assert!(mcp_app::read_message(&ping, true, "http://127.0.0.1:4317", CHANNEL).is_none());
    assert!(
        mcp_app::read_message(&ping, true, "null", "6c0b8d1e-4a7f-4b0e-9f43-2d6a1c9e5b71")
            .is_none()
    );
    // The envelope and the RPC must be plain objects.
    for data in [
        Fake::Map,
        Fake::Null,
        js(json!([CHANNEL])),
        Fake::Str(CHANNEL.into()),
        envelope(Fake::Map),
        envelope(js(json!([1]))),
    ] {
        assert!(mcp(&data).is_none());
    }
    // `closed` must be exactly true.
    assert!(mcp(&obj(&[
        ("channel", Fake::Str(CHANNEL.into())),
        ("closed", Fake::Str("true".into()))
    ]))
    .is_none());
    let rpc = |fields: &[(&str, Fake)]| {
        let mut all = vec![
            ("jsonrpc", Fake::Str("2.0".into())),
            ("id", js(json!(1))),
            ("method", Fake::Str("ping".into())),
        ];
        for (key, value) in fields {
            all.retain(|(name, _)| name != key);
            all.push((key, value.clone()));
        }
        mcp(&envelope(obj(&all)))
    };
    assert!(rpc(&[]).is_some());
    for (field, value) in [
        ("jsonrpc", Fake::Str("1.0".into())),
        ("jsonrpc", Fake::Undefined),
        ("jsonrpc", Fake::Num(2.0)),
        ("method", Fake::Num(1.0)),
        ("method", Fake::Undefined),
        ("method", Fake::Str("m".repeat(81))),
        // A response, even an empty one, is not a request.
        ("result", Fake::Undefined),
        ("result", js(json!({}))),
        ("error", js(json!({"code": 1}))),
        ("params", Fake::Null),
        ("params", js(json!([1]))),
        ("params", Fake::Str("x".into())),
        ("params", Fake::Map),
        ("id", Fake::Null),
        ("id", Fake::Bool(true)),
        ("id", Fake::Num(1.5)),
        ("id", Fake::Num(9_007_199_254_740_992.0)),
        ("id", Fake::Num(f64::NAN)),
        ("id", Fake::Str("x".repeat(129))),
        ("id", js(json!({"id": 1}))),
        // JSON.stringify throws on a bigint.
        ("params", obj(&[("n", Fake::Big)])),
    ] {
        assert!(
            rpc(&[(field, value.clone())]).is_none(),
            "{field}: {value:?}"
        );
    }
    assert!(rpc(&[("method", Fake::Str("m".repeat(80)))]).is_some());
    // The whole RPC is limited to 64,000 UTF-16 units and UTF-8 bytes.
    let padded = |text: String| rpc(&[("params", obj(&[("pad", Fake::Str(text))]))]);
    let overhead = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"pad":""}}"#.len();
    assert!(padded("a".repeat(64_000 - overhead)).is_some());
    assert!(padded("a".repeat(64_001 - overhead)).is_none());
    assert!(padded("é".repeat(32_000)).is_none());
    Ok(())
}

fn params(value: Value) -> Fake {
    js(value)
}

#[test]
fn mcp_app_messages_need_user_text_blocks() -> Result {
    let text = |value: Value| mcp_app::message(&params(value)).map(|text| text.value);
    assert_eq!(
        text(json!({"role": "user", "content": {"type": "text", "text": " Hi "}})),
        Some("Hi".into())
    );
    assert_eq!(
        text(
            json!({"role": "user", "content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]})
        ),
        Some("a\nb".into())
    );
    let holes = obj(&[
        ("role", Fake::Str("user".into())),
        (
            "content",
            Fake::Arr(vec![
                Some(js(json!({"type": "text", "text": "a"}))),
                None,
                Some(js(json!({"type": "text", "text": "b"}))),
            ]),
        ),
    ]);
    assert_eq!(
        mcp_app::message(&holes).map(|text| text.value),
        Some("a\n\nb".into())
    );
    let lone = obj(&[
        ("role", Fake::Str("user".into())),
        (
            "content",
            obj(&[
                ("type", Fake::Str("text".into())),
                ("text", Fake::Lone(vec![0x68, 0xdc00])),
            ]),
        ),
    ]);
    assert!(mcp_app::message(&lone).is_some_and(|text| !text.well_formed()));
    for value in [
        json!({"role": "assistant", "content": {"type": "text", "text": "Hi"}}),
        json!({"content": {"type": "text", "text": "Hi"}}),
        json!({"role": "user", "content": []}),
        json!({"role": "user"}),
        json!({"role": "user", "content": "Hi"}),
        json!({"role": "user", "content": [{"type": "image", "text": "Hi"}]}),
        json!({"role": "user", "content": [{"type": "text", "text": 5}]}),
        json!({"role": "user", "content": [{"type": "text", "text": "  "}]}),
        json!({"role": "user", "content": [{"type": "text", "text": "a\u{0}"}]}),
        json!({"role": "user", "content": [{"type": "text", "text": "a".repeat(16_001)}]}),
    ] {
        assert_eq!(text(value.clone()), None, "{value}");
    }
    assert_eq!(
        text(json!({"role": "user", "content": [{"type": "text", "text": "a".repeat(16_000)}]}))
            .map(|text| text.len()),
        Some(16_000)
    );
    Ok(())
}

#[test]
fn mcp_app_context_is_bounded_json() -> Result {
    let context = |value: Value| mcp_app::context(&params(value));
    assert_eq!(context(json!({})), Some(String::new()));
    assert_eq!(context(json!({"content": []})), Some(String::new()));
    assert_eq!(
        context(json!({"content": [], "structuredContent": {}})),
        Some(r#"{"content":[],"structuredContent":{}}"#.into())
    );
    assert_eq!(
        context(json!({"content": [{"type": "text", "text": "hi"}]})),
        Some(r#"{"content":[{"type":"text","text":"hi"}]}"#.into())
    );
    assert_eq!(
        context(json!({"structuredContent": {"a": 1}})),
        Some(r#"{"structuredContent":{"a":1}}"#.into())
    );
    for value in [
        json!({"content": "hi"}),
        json!({"content": null}),
        json!({"content": [{"type": "image"}]}),
        json!({"content": [{"type": "text", "text": 1}]}),
        json!({"structuredContent": [1]}),
        json!({"structuredContent": null}),
        json!({"structuredContent": "x"}),
    ] {
        assert_eq!(context(value.clone()), None, "{value}");
    }
    assert_eq!(
        mcp_app::context(&obj(&[("structuredContent", Fake::Map)])),
        None
    );
    let overhead = r#"{"structuredContent":{"a":""}}"#.len();
    assert_eq!(
        context(json!({"structuredContent": {"a": "x".repeat(4096 - overhead)}}))
            .map(|data| data.len()),
        Some(4096)
    );
    assert_eq!(
        context(json!({"structuredContent": {"a": "x".repeat(4097 - overhead)}})),
        None
    );
    Ok(())
}

#[test]
fn mcp_app_tool_calls_are_bounded() -> Result {
    let call = mcp_app::tool(&params(
        json!({"name": "add", "arguments": {"a": 1, "b": [2]}}),
    ))
    .ok_or("call rejected")?;
    assert_eq!(call.name, "add");
    assert_eq!(
        call.body(None),
        r#"{"name":"add","arguments":{"a":1,"b":[2]}}"#
    );
    assert_eq!(
        call.body(Some(r#""f47ac10b-58cc-4372-a567-0e02b2c3d479""#)),
        r#"{"name":"add","arguments":{"a":1,"b":[2]},"approval":"f47ac10b-58cc-4372-a567-0e02b2c3d479"}"#
    );
    assert_eq!(
        call.arguments_pretty,
        "{\n  \"a\": 1,\n  \"b\": [\n    2\n  ]\n}"
    );
    let bare = mcp_app::tool(&params(json!({"name": "list"}))).ok_or("call rejected")?;
    assert_eq!(
        (bare.body(None).as_str(), bare.arguments_pretty.as_str()),
        (r#"{"name":"list","arguments":{}}"#, "{}")
    );
    for value in [
        json!({"name": " ", "arguments": {}}),
        json!({"name": "x".repeat(257)}),
        json!({"name": 1}),
        json!({"arguments": {}}),
        json!({"name": "add", "arguments": [1]}),
        json!({"name": "add", "arguments": null}),
        json!({"name": "add", "arguments": "{}"}),
        json!({"name": "add", "arguments": {"a": "x".repeat(32_000)}}),
    ] {
        assert!(mcp_app::tool(&params(value.clone())).is_none(), "{value}");
    }
    assert!(mcp_app::tool(&params(json!({"name": "x".repeat(256)}))).is_some());
    assert!(mcp_app::tool(&obj(&[
        ("name", Fake::Str("add".into())),
        ("arguments", Fake::Map)
    ]))
    .is_none());
    let overhead = r#"{"a":""}"#.len();
    assert!(mcp_app::tool(&params(
        json!({"name": "add", "arguments": {"a": "x".repeat(32_000 - overhead)}})
    ))
    .is_some());
    Ok(())
}

#[test]
fn mcp_app_links_and_heights() -> Result {
    let link = |value: Fake| mcp_app::link(&value, &FakeHost);
    assert_eq!(
        link(js(json!("https://example.com/a"))),
        Some("https://example.com/a".into())
    );
    assert_eq!(
        link(js(json!("HTTP://EXAMPLE.com"))),
        Some("http://example.com/".into())
    );
    for value in [
        js(json!("javascript:alert(1)")),
        js(json!("ftp://example.com/")),
        js(json!("https://user:pw@example.com/")),
        js(json!("not a url")),
        js(json!(format!("https://example.com/{}", "a".repeat(2029)))),
        js(json!(1)),
        Fake::Undefined,
    ] {
        assert_eq!(link(value.clone()), None, "{value:?}");
    }
    let height = |value: Fake| mcp_app::height(&obj(&[("height", value)]));
    assert_eq!(height(js(json!(300.1))), Some(301));
    assert_eq!(height(js(json!(1))), Some(80));
    assert_eq!(height(js(json!(9000))), Some(2000));
    for value in [
        js(json!(0)),
        js(json!(-1)),
        Fake::Num(f64::INFINITY),
        js(json!("300")),
        Fake::Undefined,
    ] {
        assert_eq!(height(value.clone()), None, "{value:?}");
    }
    Ok(())
}

#[test]
fn mcp_app_requests_are_rate_limited() -> Result {
    let mut requests = Requests::default();
    let id = |n: i64| IdKey::Number(n);
    for n in 0..4 {
        assert_eq!(requests.admit(&id(n), 100.0), Admission::Run);
    }
    assert_eq!(requests.admit(&id(0), 100.0), Admission::Duplicate);
    assert_eq!(requests.admit(&id(4), 100.0), Admission::TooMany);
    // A finished request frees its ID and its slot.
    requests.finish(&id(0));
    assert_eq!(requests.admit(&id(0), 100.0), Admission::Run);
    requests.pending.clear();
    for n in 5..11 {
        assert_eq!(requests.admit(&id(n), 200.0), Admission::Run);
        requests.pending.clear();
    }
    // The 13th request in one second is refused even with none open.
    assert_eq!(requests.admit(&id(12), 900.0), Admission::TooMany);
    assert_eq!(requests.admit(&id(13), 1000.0), Admission::Run);
    Ok(())
}
