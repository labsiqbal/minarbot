//! Token usage the fake harnesses report. A fake Codex turn is two model
//! calls on a thread that already holds 1000 input tokens; a fake Claude
//! turn reports one summed result. Either way Minarbot should record
//! [`TURN`].

use serde_json::{json, Value};

/// One fake turn as Minarbot records it: input (cache included), output,
/// cache read and cache write tokens.
pub const TURN: [i64; 4] = [11, 7, 4, 2];

/// The `thread/tokenUsage/updated` params of a fake Codex turn, one per
/// model call.
pub fn codex() -> [Value; 2] {
    let breakdown = |[input, cached, written, output]: [i64; 4]| {
        json!({"inputTokens": input, "cachedInputTokens": cached,
            "cacheWriteInputTokens": written, "outputTokens": output})
    };
    [
        ([1006, 502, 1, 103], [6, 2, 1, 3]),
        ([1011, 504, 2, 107], [5, 2, 1, 4]),
    ]
    .map(
        |(total, last)| json!({"tokenUsage": {"total": breakdown(total), "last": breakdown(last)}}),
    )
}

/// Claude's `result` usage. Its `input_tokens` leaves out the cache share,
/// 4 tokens read and 2 written, when `input` is large enough to hold it.
pub fn claude(input: i64, output: i64) -> Value {
    let [read, written] = if input >= 6 {
        [TURN[2], TURN[3]]
    } else {
        [0, 0]
    };
    json!({"input_tokens": input - read - written, "output_tokens": output,
        "cache_read_input_tokens": read, "cache_creation_input_tokens": written})
}

/// Whether a `/api/usage` report holds a call with the tokens of `turns`
/// fake turns, as a done-check reminder adds a second.
pub fn reported(usage: &Value, turns: i64) -> bool {
    let keys = [
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
    ];
    usage["calls"].as_array().is_some_and(|calls| {
        calls.iter().any(|call| {
            keys.map(|key| call[key].as_i64()) == TURN.map(|tokens| Some(tokens * turns))
        })
    })
}
