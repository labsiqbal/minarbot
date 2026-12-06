//! HTML reply messages.

use serde_json::json;

use super::{js, obj, Fake, FakeHost, Result, CHANNEL, RENDER};
use crate::conversation::frames::html_reply::{self, Message, Throttle};

fn html(data: &Fake) -> Option<Message> {
    html_reply::read_message(data, true, "null", CHANNEL, RENDER, &FakeHost)
}

fn html_value(method: &str, value: Fake) -> Option<Message> {
    html(&obj(&[
        ("channel", Fake::Str(CHANNEL.into())),
        ("method", Fake::Str(method.into())),
        ("value", value),
    ]))
}

fn draft(text: &str) -> Option<Message> {
    Some(Message::Draft {
        text: text.into(),
        well_formed: true,
    })
}

#[test]
fn html_reply_accepts_bounded_messages() -> Result {
    assert_eq!(html_value("ready", Fake::Undefined), Some(Message::Ready));
    assert_eq!(
        html_value("size", js(json!(123.2))),
        Some(Message::Size(124))
    );
    assert_eq!(html_value("size", js(json!(10))), Some(Message::Size(80)));
    assert_eq!(html_value("size", js(json!(0.5))), Some(Message::Size(80)));
    assert_eq!(
        html_value("size", js(json!(50_000))),
        Some(Message::Size(20_000))
    );
    assert_eq!(
        html_value("draft", js(json!("  Pick blue \n"))),
        draft("Pick blue")
    );
    assert_eq!(
        html_value("draft", js(json!("a\tb\r\nc"))),
        draft("a\tb\r\nc")
    );
    // JavaScript's trim keeps U+0085 and removes U+FEFF.
    assert_eq!(html_value("draft", js(json!("\u{85}"))), draft("\u{85}"));
    assert_eq!(
        html_value("draft", js(json!("\u{feff}x\u{feff}"))),
        draft("x")
    );
    assert_eq!(
        html_value("draft", js(json!("é".repeat(16_000)))),
        draft(&"é".repeat(16_000))
    );
    assert_eq!(
        html_value("draft", Fake::Lone(vec![0x61, 0xd800])),
        Some(Message::Draft {
            text: "a\u{fffd}".into(),
            well_formed: false
        })
    );
    assert_eq!(
        html_value("context", js(json!(r#"{"choice":"blue"}"#))),
        Some(Message::Context {
            data: r#"{"choice":"blue"}"#.into(),
            well_formed: true
        })
    );
    let full = format!("\"{}\"", "a".repeat(4094));
    assert_eq!(
        html_value("context", Fake::Str(full.clone())),
        Some(Message::Context {
            data: full,
            well_formed: true
        })
    );
    assert_eq!(
        html_value("link", js(json!("HTTPS://Example.com/a?b"))),
        Some(Message::Link("https://example.com/a?b".into()))
    );
    assert_eq!(
        html_value("link", js(json!("http://example.com"))),
        Some(Message::Link("http://example.com/".into()))
    );
    // A non-plain object passes the object test but has no channel.
    assert_eq!(html(&Fake::Map), None);
    Ok(())
}

#[test]
fn html_reply_rejects_hostile_messages() -> Result {
    let ready = obj(&[
        ("channel", Fake::Str(CHANNEL.into())),
        ("method", Fake::Str("ready".into())),
    ]);
    assert!(html(&ready).is_some());
    // Wrong source or origin.
    assert_eq!(
        html_reply::read_message(&ready, false, "null", CHANNEL, RENDER, &FakeHost),
        None
    );
    for origin in ["http://127.0.0.1:4317", "https://evil.example", ""] {
        assert_eq!(
            html_reply::read_message(&ready, true, origin, CHANNEL, RENDER, &FakeHost),
            None
        );
    }
    // Wrong, missing or non-string channel.
    for channel in [
        Fake::Str("6c0b8d1e-4a7f-4b0e-9f43-2d6a1c9e5b71".into()),
        Fake::Undefined,
        Fake::Num(1.0),
        Fake::Lone(vec![0xd800]),
    ] {
        assert_eq!(
            html(&obj(&[
                ("channel", channel),
                ("method", Fake::Str("ready".into()))
            ])),
            None
        );
    }
    // Not an object envelope.
    for data in [
        Fake::Null,
        Fake::Undefined,
        Fake::Str(CHANNEL.into()),
        Fake::Num(1.0),
        Fake::Big,
        js(json!([CHANNEL, "ready"])),
    ] {
        assert_eq!(html(&data), None);
    }
    // Unknown or non-string methods.
    assert_eq!(html_value("theme", Fake::Undefined), None);
    assert_eq!(
        html(&obj(&[
            ("channel", Fake::Str(CHANNEL.into())),
            ("method", Fake::Num(1.0))
        ])),
        None
    );
    // Sizes.
    for value in [
        js(json!(0)),
        js(json!(-5)),
        Fake::Num(f64::NAN),
        Fake::Num(f64::INFINITY),
        js(json!("100")),
        Fake::Undefined,
    ] {
        assert_eq!(html_value("size", value), None);
    }
    // Drafts: empty, too long, control characters, not a string.
    for value in [
        js(json!("   ")),
        js(json!("\u{feff}")),
        js(json!("a".repeat(16_001))),
        js(json!("a\u{7}b")),
        js(json!("a\u{b}")),
        js(json!("\u{7f}")),
        js(json!(5)),
        Fake::Null,
    ] {
        assert_eq!(html_value("draft", value), None);
    }
    // Context: not JSON, over 4 KiB in UTF-16 or UTF-8, not a string.
    for value in [
        js(json!("not json")),
        js(json!("")),
        Fake::Str(format!("\"{}\"", "a".repeat(4095))),
        Fake::Str(format!("\"{}\"", "é".repeat(2048))),
        js(json!({"choice": "blue"})),
        Fake::Undefined,
    ] {
        assert_eq!(html_value("context", value), None);
    }
    assert!(!html_reply::valid_context("not-a-uuid", "{}", &FakeHost));
    // Links: other schemes, credentials, too long, unparsable.
    for value in [
        "javascript:alert(1)",
        "ftp://example.com/",
        "//example.com/",
        " https://example.com/",
        "https://user:secret@example.com/",
        "https://user@example.com/",
        "https://",
        "https:// /",
    ] {
        assert_eq!(html_value("link", js(json!(value))), None, "{value}");
    }
    assert_eq!(
        html_value(
            "link",
            js(json!(format!("https://example.com/{}", "a".repeat(2029))))
        ),
        None
    );
    assert!(html_value(
        "link",
        js(json!(format!("https://example.com/{}", "a".repeat(2028))))
    )
    .is_some());
    assert_eq!(
        html_value("link", js(json!(["https://example.com/"]))),
        None
    );
    Ok(())
}

#[test]
fn html_reply_throttles_each_kind_but_sizes() -> Result {
    let mut throttle = Throttle::default();
    let size = Message::Size(100);
    let context = Message::Context {
        data: "{}".into(),
        well_formed: true,
    };
    assert!(throttle.allow(&Message::Ready, 1000.0));
    assert!(!throttle.allow(&Message::Ready, 1249.0));
    assert!(throttle.allow(&Message::Ready, 1250.0));
    assert!(throttle.allow(&context, 1251.0));
    assert!(throttle.allow(&size, 1252.0));
    assert!(throttle.allow(&size, 1253.0));
    assert!(!throttle.allow(&context, 1300.0));
    Ok(())
}
