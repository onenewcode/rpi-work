//! Runtime metrics and their portable formatting rules.

use serde_json::Value;
use std::collections::BTreeMap;
use work_core::{MessageBlock, RunProjection, ToolStatus};

// Epochs invalidate observations, not the lifetime of a same-scope write.
pub fn observation_matches(
    expected: (&str, Option<&str>, u64, u64),
    current: (&str, Option<&str>, u64, u64),
) -> bool {
    expected == current
}

fn number(source: Option<&Value>, keys: &[&str]) -> Option<f64> {
    let source = source?;
    keys.iter().find_map(|key| {
        [
            source.get(key),
            source.get("usage").and_then(|usage| usage.get(key)),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .find(|n| n.is_finite() && *n >= 0.0)
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metrics {
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cached: Option<f64>,
    pub writes: Option<f64>,
    pub uncached: Option<f64>,
    pub total: Option<f64>,
    pub cache_percent: Option<f64>,
    pub cost: Option<f64>,
    pub reasoning: Option<f64>,
    pub requests: Option<f64>,
    pub retries: Option<f64>,
    pub first_token_ms: Option<f64>,
    pub speed: Option<f64>,
    pub compactions: Option<f64>,
}

impl Metrics {
    // get_state.stats uses native input (excluding cache reads/writes). An explicit
    // uncachedTokens already includes writes: never add cacheWrite a second time.
    pub fn session(source: Option<&Value>) -> Self {
        let mut metrics = Self::reported(source);
        metrics.uncached = number(source, &["uncachedTokens", "uncached_tokens"]).or_else(|| {
            number(source, &["inputTokens", "input_tokens", "input"])
                .zip(metrics.writes)
                .map(|(input, writes)| input + writes)
        });
        metrics.input = metrics
            .cached
            .zip(metrics.uncached)
            .map(|(cached, uncached)| cached + uncached);
        metrics.finish(source);
        metrics
    }

    // Only explicit settlement usage belongs here. No fallback to get_state.stats.
    pub fn turn(source: Option<&Value>) -> Self {
        let mut metrics = Self::reported(source);
        let input = number(source, &["inputTokens", "input_tokens", "input"]);
        metrics.input = input
            .zip(metrics.cached)
            .zip(metrics.writes)
            .map(|((input, cached), writes)| input + cached + writes);
        metrics.uncached = input
            .zip(metrics.writes)
            .map(|(input, writes)| input + writes);
        metrics.finish(source);
        metrics
    }

    fn reported(source: Option<&Value>) -> Self {
        Self {
            output: number(source, &["outputTokens", "output_tokens", "output"]),
            cached: number(
                source,
                &[
                    "cachedTokens",
                    "cacheReadTokens",
                    "cache_read_tokens",
                    "cacheRead",
                    "cache_read",
                ],
            ),
            writes: number(
                source,
                &[
                    "cacheWriteTokens",
                    "cache_write_tokens",
                    "cacheWrite",
                    "cache_write",
                ],
            ),
            total: number(source, &["totalTokens", "total_tokens"]),
            cost: number(source, &["costTotal", "totalCost", "cost_total"])
                .or_else(|| number(source.and_then(|v| v.get("cost")), &["total"]))
                .or_else(|| number(source, &["cost"])),
            reasoning: number(source, &["reasoningTokens", "reasoning_tokens"]),
            requests: number(source, &["requests", "requestCount"]),
            retries: number(source, &["retries", "retryCount"]),
            first_token_ms: number(source, &["firstTokenMs", "first_token_ms"]),
            speed: number(source, &["tokensPerSecond", "tokens_per_second"]),
            compactions: number(source, &["compactionCount", "compactions"]),
            ..Self::default()
        }
    }

    fn finish(&mut self, source: Option<&Value>) {
        self.input = self.input.or_else(|| {
            self.total
                .zip(self.output)
                .filter(|(total, output)| total >= output)
                .map(|(total, output)| total - output)
                .filter(|input| self.cached.is_none_or(|cached| cached <= *input))
        });
        self.output = self.output.or_else(|| {
            self.total
                .zip(self.input)
                .filter(|(total, input)| total >= input)
                .map(|(total, input)| total - input)
        });
        self.total = self
            .total
            .or_else(|| self.input.zip(self.output).map(|(i, o)| i + o));
        self.cache_percent = number(source, &["cacheHitRatio", "cache_hit_ratio"])
            .filter(|ratio| *ratio <= 1.0)
            .map(|ratio| ratio * 100.0)
            .or_else(|| {
                self.cached
                    .zip(self.input)
                    .filter(|(c, i)| *i > 0.0 && c <= i)
                    .map(|(c, i)| c / i * 100.0)
            });
    }

    pub fn has_token_usage(&self) -> bool {
        [
            self.total,
            self.input,
            self.output,
            self.cached,
            self.writes,
        ]
        .into_iter()
        .flatten()
        .any(|value| value > 0.0)
    }

    /// A message sum is a lower bound on recorded usage for the session.
    pub fn undercounts(&self, messages: &Self) -> bool {
        if !self.has_token_usage() {
            return messages.has_token_usage();
        }
        match self.total.zip(messages.total) {
            Some((reported, loaded)) if reported < loaded => return true,
            Some((reported, loaded)) if reported > loaded => return false,
            _ => {}
        }
        [
            (self.input, messages.input),
            (self.output, messages.output),
            (self.cached, messages.cached),
            (self.writes, messages.writes),
        ]
        .into_iter()
        .any(|(reported, loaded)| reported.zip(loaded).is_some_and(|(a, b)| a < b))
    }
}

#[derive(Clone, Debug, Default)]
pub struct MessageUsage {
    metrics: Metrics,
    incomplete_input: bool,
}

impl MessageUsage {
    pub fn extend(&mut self, history: &[Value]) {
        for entry in history {
            let message = entry.get("message").unwrap_or(entry);
            if message
                .get("role")
                .or_else(|| message.get("kind"))
                .and_then(Value::as_str)
                != Some("assistant")
            {
                continue;
            }
            let usage = Metrics::turn(message.get("usage"));
            self.incomplete_input |= usage.input.is_none() || usage.cached.is_none();
            for (sum, value) in [
                (&mut self.metrics.input, usage.input),
                (&mut self.metrics.output, usage.output),
                (&mut self.metrics.cached, usage.cached),
                (&mut self.metrics.writes, usage.writes),
                (&mut self.metrics.total, usage.total),
            ] {
                if let Some(value) = value {
                    *sum = Some(sum.unwrap_or_default() + value);
                }
            }
        }
    }

    pub fn into_metrics(mut self) -> Metrics {
        self.metrics.cache_percent = self
            .metrics
            .cached
            .zip(self.metrics.input)
            .filter(|(cached, input)| !self.incomplete_input && *input > 0.0 && cached <= input)
            .map(|(cached, input)| cached / input * 100.0);
        self.metrics
    }
}

pub fn shown(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |n| format!("{n:.0}"))
}
pub fn tokens(value: Option<f64>) -> String {
    value.map_or_else(
        || "—".into(),
        |n| {
            if n >= 1000.0 {
                format!("{:.1}k", n / 1000.0).replace(".0k", "k")
            } else {
                format!("{n:.0}")
            }
        },
    )
}
pub fn grouped(value: Option<f64>) -> String {
    let Some(value) = value else {
        return "—".into();
    };
    let digits = format!("{value:.0}");
    let mut result = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            result.push(',');
        }
        result.push(ch);
    }
    result
}
pub fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |n| format!("{n:.0}%"))
}
pub fn cost(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |n| format!("${n:.4}"))
}

pub fn compact_outcome_label(outcome: &str) -> &'static str {
    match outcome {
        "compacted" => "已完成",
        "declined" => "无需压缩",
        "aborted" => "已中止",
        "failed" => "失败",
        _ => "已结算（未知结果）",
    }
}

// Only stable call IDs from actual history/projection count as invocations.
// A result and its originating call are one invocation; configuration is ignored.
pub fn tool_counts(history: &[Value], projection: Option<&RunProjection>) -> (usize, usize) {
    let mut ids = BTreeMap::<String, bool>::new();
    for entry in history {
        let message = entry.get("message").unwrap_or(entry);
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if matches!(role, "tool" | "toolResult" | "tool_result") {
            if let Some(id) = message
                .get("toolCallId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let failed = message
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                *ids.entry(id.into()).or_default() |= failed;
            }
        }
        if let Some(content) = message.get("content").and_then(Value::as_array) {
            for block in content {
                if matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("toolCall" | "tool_call" | "tool_use")
                ) {
                    if let Some(id) = block
                        .get("id")
                        .or_else(|| block.get("toolCallId"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        ids.entry(id.into()).or_default();
                    }
                }
            }
        }
    }
    if let Some(projection) = projection {
        for block in &projection.blocks {
            if let MessageBlock::ToolCall { id, status, .. } = block {
                if !id.is_empty() {
                    *ids.entry(id.clone()).or_default() |= *status == ToolStatus::Failed;
                }
            }
        }
    }
    (ids.len(), ids.values().filter(|failed| **failed).count())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompactResult {
    pub outcome: String,
    pub summary: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    pub tokens: Option<f64>,
    pub window: Option<f64>,
    pub percent: Option<f64>,
    pub threshold: Option<f64>,
    pub estimated: bool,
}
impl Context {
    pub fn reported(source: Option<&Value>) -> Self {
        let tokens = number(source, &["tokens"]);
        let reported_window = number(source, &["window", "contextWindow", "context_window"]);
        let window = reported_window.filter(|window| *window > 0.0);
        let percent = if reported_window == Some(0.0) {
            None
        } else {
            tokens
                .zip(window)
                .map(|(tokens, window)| tokens / window * 100.0)
                .filter(|ratio| ratio.is_finite())
                .or_else(|| number(source, &["percent"]))
        };
        Self {
            tokens,
            window,
            percent,
            threshold: number(source, &["threshold"]),
            estimated: source
                .and_then(|value| value.get("estimated"))
                .and_then(Value::as_bool)
                == Some(true)
                || number(source, &["trailingTokens"]).is_some_and(|tokens| tokens > 0.0),
        }
    }

    pub fn percent_for(&self, tokens: Option<f64>) -> Option<f64> {
        tokens
            .zip(self.window.filter(|window| *window > 0.0))
            .map(|(tokens, window)| tokens / window * 100.0)
            .filter(|percent| percent.is_finite() && *percent >= 0.0)
    }

    /// The last successful provider measurement in the uncompressed tail.
    pub fn last_measured(history: &[Value]) -> Option<f64> {
        for entry in history.iter().rev() {
            let message = entry.get("message").unwrap_or(entry);
            let role = message
                .get("role")
                .or_else(|| message.get("kind"))
                .and_then(Value::as_str);
            match role {
                Some("compaction" | "compactionSummary") => break,
                Some("assistant") => {
                    let stop = message
                        .get("stopReason")
                        .or_else(|| message.get("stop_reason"));
                    if matches!(stop.and_then(Value::as_str), Some("aborted" | "error")) {
                        continue;
                    }
                    let usage = Metrics::turn(message.get("usage"));
                    let measured = usage.total.filter(|tokens| *tokens > 0.0).or_else(|| {
                        usage
                            .input
                            .zip(usage.output)
                            .map(|(input, output)| input + output)
                    });
                    if let Some(tokens) =
                        measured.filter(|tokens| *tokens > 0.0 && tokens.is_finite())
                    {
                        return Some(tokens);
                    }
                }
                _ => {}
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn current_context_uses_token_counts_and_marks_estimated_tail() {
        let context = Context::reported(Some(&json!({
            "tokens": 101_500, "window": 100_000, "percent": 99.0,
            "estimated": false, "trailingTokens": 400,
        })));
        assert_eq!(context.tokens, Some(101_500.0));
        assert_eq!(context.window, Some(100_000.0));
        assert!(
            context
                .percent
                .is_some_and(|percent| (percent - 101.5).abs() < 1e-9)
        );
        assert!(context.estimated);
        assert_eq!(context.percent_for(Some(10_000.0)), Some(10.0));
        assert_eq!(context.percent_for(None), None);

        let context = Context::reported(Some(&json!({"tokens": 120, "window": 0, "percent": 0})));
        assert_eq!(context.tokens, Some(120.0));
        assert_eq!(context.window, None);
        assert_eq!(context.percent, None);
        assert_eq!(context.percent_for(Some(10.0)), None);
    }

    #[test]
    fn measured_context_ignores_failed_requests_and_prior_compaction_history() {
        let mut history = vec![
            json!({"role":"assistant", "usage":{"totalTokens": 90_000}}),
            json!({"role":"compaction"}),
            json!({"role":"assistant", "usage":{"totalTokens": 0, "input": 10, "output": 5, "cacheRead": 20, "cacheWrite": 3}}),
            json!({"role":"assistant", "stopReason":"aborted", "usage":{"totalTokens": 45}}),
            json!({"role":"toolResult", "usage":{"totalTokens": 10}}),
        ];
        assert_eq!(Context::last_measured(&history), Some(38.0));
        history.remove(2);
        assert_eq!(Context::last_measured(&history), None);
    }

    #[test]
    fn message_usage_detects_incomplete_native_totals() {
        let mut messages = MessageUsage::default();
        messages.extend(&[json!({"role":"assistant", "usage": {
            "input": 10, "output": 5, "cacheRead": 20, "cacheWrite": 3, "totalTokens": 38,
        }})]);
        let messages = messages.into_metrics();
        let reported = |cached, uncached, total| {
            Metrics::session(Some(&json!({
                "cachedTokens": cached, "uncachedTokens": uncached, "totalTokens": total,
            })))
        };
        assert!(reported(0, 0, 0).undercounts(&messages));
        assert!(reported(12, 8, 22).undercounts(&messages));
        assert!(!reported(20, 13, 38).undercounts(&messages));
        assert!(!reported(25, 17, 50).undercounts(&messages));
        assert!(!reported(12, 8, 50).undercounts(&messages));
    }

    #[test]
    fn input_can_be_recovered_from_total_and_output_without_guessing_cache() {
        let source = json!({"output": null, "usage": {"totalTokens": 125, "output": 25}});
        let metrics = Metrics::turn(Some(&source));
        assert_eq!(metrics.input, Some(100.0));
        assert_eq!(metrics.output, Some(25.0));
        assert_eq!(metrics.cached, None);
        assert_eq!(metrics.cache_percent, None);

        let source = json!({"totalTokens": 125, "output": 25, "cacheRead": 101});
        assert_eq!(Metrics::turn(Some(&source)).input, None);
    }
}
