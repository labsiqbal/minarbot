//! Token usage a harness reports for one prompt.
//!
//! `input` counts every prompt token the model processed, cached or not, the
//! way OpenAI and Codex count it. `cache_read` and `cache_write` say how many
//! of those tokens were read from or written to the provider's prompt cache.

use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Usage {
    pub(super) input: i64,
    pub(super) output: i64,
    pub(super) cache_read: i64,
    pub(super) cache_write: i64,
}

impl std::ops::Add for Usage {
    type Output = Usage;
    fn add(self, other: Usage) -> Usage {
        Usage {
            input: self.input + other.input,
            output: self.output + other.output,
            cache_read: self.cache_read + other.cache_read,
            cache_write: self.cache_write + other.cache_write,
        }
    }
}

impl std::ops::Sub for Usage {
    type Output = Usage;
    fn sub(self, other: Usage) -> Usage {
        Usage {
            input: self.input - other.input,
            output: self.output - other.output,
            cache_read: self.cache_read - other.cache_read,
            cache_write: self.cache_write - other.cache_write,
        }
    }
}

impl Usage {
    /// OpenAI `/v1/chat/completions` usage (`prompt_tokens` includes cached tokens).
    pub(super) fn openai(usage: &Value) -> Option<Usage> {
        let input = usage["prompt_tokens"]
            .as_i64()
            .or_else(|| usage["input_tokens"].as_i64())?;
        let output = usage["completion_tokens"]
            .as_i64()
            .or_else(|| usage["output_tokens"].as_i64())?;
        let cache_read = usage["prompt_tokens_details"]["cached_tokens"]
            .as_i64()
            .or_else(|| usage["cache_read_input_tokens"].as_i64())
            .unwrap_or(0);
        Some(Usage {
            input,
            output,
            cache_read,
            cache_write: 0,
        })
    }

    /// Usage whose input count leaves out cache reads and writes, as Claude
    /// Code and Pi report it.
    fn uncached(usage: &Value, keys: [&str; 4]) -> Option<Usage> {
        let [input, output, read, write] = keys;
        let cache_read = usage[read].as_i64().unwrap_or(0);
        let cache_write = usage[write].as_i64().unwrap_or(0);
        Some(Usage {
            input: usage[input].as_i64()? + cache_read + cache_write,
            output: usage[output].as_i64()?,
            cache_read,
            cache_write,
        })
    }

    /// Claude Code's `result` sums the prompt's model calls. Its input count
    /// excludes cache reads and writes.
    pub(super) fn claude(usage: &Value) -> Option<Usage> {
        Self::uncached(
            usage,
            [
                "input_tokens",
                "output_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
            ],
        )
    }

    /// The usage an ACP engine reports with a prompt's result: Antigravity's
    /// `inputTokens` counts every prompt token, cache reads among them.
    pub(super) fn acp(usage: &Value) -> Option<Usage> {
        Some(Usage {
            input: usage["inputTokens"].as_i64()?,
            output: usage["outputTokens"].as_i64()?,
            cache_read: usage["cachedReadTokens"].as_i64().unwrap_or(0),
            cache_write: usage["cachedWriteTokens"].as_i64().unwrap_or(0),
        })
    }

    /// The usage of one Pi assistant message, that is one model call.
    pub(super) fn pi(usage: &Value) -> Option<Usage> {
        Self::uncached(usage, ["input", "output", "cacheRead", "cacheWrite"])
    }

    /// A Codex `TokenUsageBreakdown`, whose `inputTokens` already includes
    /// cached tokens.
    fn codex(breakdown: &Value) -> Option<Usage> {
        Some(Usage {
            input: breakdown["inputTokens"].as_i64()?,
            output: breakdown["outputTokens"].as_i64()?,
            cache_read: breakdown["cachedInputTokens"].as_i64().unwrap_or(0),
            cache_write: breakdown["cacheWriteInputTokens"].as_i64().unwrap_or(0),
        })
    }

    /// The prompt's usage so far from a Codex `thread/tokenUsage/updated`
    /// notification. `last` covers only the latest model call, so the prompt
    /// uses the thread total minus the total before its first call (`start`).
    pub(super) fn codex_update(token_usage: &Value, start: &mut Option<Usage>) -> Option<Usage> {
        let last = Self::codex(&token_usage["last"])?;
        let Some(total) = Self::codex(&token_usage["total"]) else {
            return Some(last);
        };
        Some(total - *start.get_or_insert(total - last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_input_includes_the_cache() -> crate::db::Result<()> {
        let claude = json!({"input_tokens": 4, "output_tokens": 348,
            "cache_read_input_tokens": 33552, "cache_creation_input_tokens": 33781});
        assert_eq!(
            Usage::claude(&claude),
            Some(Usage {
                input: 67337,
                output: 348,
                cache_read: 33552,
                cache_write: 33781
            })
        );
        assert_eq!(Usage::claude(&json!({"output_tokens": 1})), None);
        let pi = json!({"input": 3, "output": 5, "cacheRead": 7});
        assert_eq!(
            Usage::pi(&pi),
            Some(Usage {
                input: 10,
                output: 5,
                cache_read: 7,
                cache_write: 0
            })
        );
        Ok(())
    }

    #[test]
    fn antigravity_reports_usage_with_the_prompt_result() -> crate::db::Result<()> {
        // The `session/prompt` result of a signed-in agy 1.5.26.
        let usage = json!({"inputTokens": 25460, "outputTokens": 24, "cachedReadTokens": 0,
            "cachedWriteTokens": 0, "thoughtTokens": 14, "totalTokens": 25484});
        assert_eq!(
            Usage::acp(&usage),
            Some(Usage {
                input: 25460,
                output: 24,
                cache_read: 0,
                cache_write: 0
            })
        );
        assert_eq!(Usage::acp(&json!(null)), None);
        Ok(())
    }

    #[test]
    fn codex_sums_every_model_call_of_the_prompt() {
        let update = |total: [i64; 3], last: [i64; 3]| {
            let breakdown = |[input, cached, output]: [i64; 3]| json!({"inputTokens": input, "cachedInputTokens": cached, "outputTokens": output});
            json!({"total": breakdown(total), "last": breakdown(last)})
        };
        let mut start = None;
        // The thread already holds 1000 input tokens from earlier prompts.
        let first = Usage::codex_update(&update([1006, 502, 103], [6, 2, 3]), &mut start);
        assert_eq!(
            first,
            Some(Usage {
                input: 6,
                output: 3,
                cache_read: 2,
                cache_write: 0
            })
        );
        let second = Usage::codex_update(&update([1011, 504, 107], [5, 2, 4]), &mut start);
        assert_eq!(
            second,
            Some(Usage {
                input: 11,
                output: 7,
                cache_read: 4,
                cache_write: 0
            })
        );
        // A repeated notification does not count the call twice.
        let again = Usage::codex_update(&update([1011, 504, 107], [5, 2, 4]), &mut start);
        assert_eq!(again, second);
        let only_last = json!({"last": {"inputTokens": 11, "outputTokens": 7}});
        assert_eq!(
            Usage::codex_update(&only_last, &mut None),
            Some(Usage {
                input: 11,
                output: 7,
                cache_read: 0,
                cache_write: 0
            })
        );
    }
}
