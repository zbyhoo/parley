//! Normalize CLI counters. A new meter belongs to exactly one worker process.
//! Only Codex and Antigravity final reports cover the whole conversation.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub total: u64,
}

impl Usage {
    fn new(input: u64, output: u64, cached: u64) -> Self {
        Self {
            input,
            output,
            cached,
            total: input.saturating_add(output),
        }
    }

    pub fn combine(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Self {
                input: a.input.saturating_add(b.input),
                output: a.output.saturating_add(b.output),
                cached: a.cached.saturating_add(b.cached),
                total: a.total.saturating_add(b.total),
            }),
            _ => a.or(b),
        }
    }

    fn claude(u: &Value, previous: Self) -> Option<Self> {
        let mut value = previous;
        if let Some(input) = u["input_tokens"].as_u64() {
            value.cached = count(u, "cache_read_input_tokens");
            value.input = input
                .saturating_add(value.cached)
                .saturating_add(count(u, "cache_creation_input_tokens"));
        } else if u["output_tokens"].as_u64().is_none() {
            return None;
        }
        // message_delta only carries cumulative output on some versions.
        value.output = count(u, "output_tokens").max(previous.output);
        Some(Self::new(value.input, value.output, value.cached))
    }

    // Per turn, even on resume. Output already includes reasoning tokens.
    pub(in crate::team) fn grok(u: &Value) -> Option<Self> {
        let field = |key| match u.get(key) {
            None | Some(Value::Null) => Some(0),
            Some(v) => v.as_u64(),
        };
        let cached = field("cache_read_input_tokens")?;
        let input = field("input_tokens")?
            .saturating_add(cached)
            .saturating_add(field("cache_creation_input_tokens")?);
        let mut usage = Self::new(input, field("output_tokens")?, cached);
        usage.total = usage.total.max(field("total_tokens")?);
        (usage.total != 0).then_some(usage)
    }

    fn pi(u: &Value) -> Option<Self> {
        let cached = count(u, "cacheRead");
        let input = count(u, "input")
            .saturating_add(cached)
            .saturating_add(count(u, "cacheWrite"));
        let mut usage = Self::new(input, count(u, "output"), cached);
        usage.total = count(u, "totalTokens").max(usage.total);
        // Pi fills partial messages with an empty counter before a report arrives.
        (usage.total != 0).then_some(usage)
    }
}

fn count(u: &Value, key: &str) -> u64 {
    u[key].as_u64().unwrap_or(0)
}

// A missing field is not a measured zero. Keep that distinction in the
// native session snapshot, even though public usage totals are numeric.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) struct Counters {
    input: Option<u64>,
    output: Option<u64>,
    cached: Option<u64>,
    total: Option<u64>,
}

impl Counters {
    fn from_cli(u: &Value) -> Self {
        let input = u["input_tokens"].as_u64();
        let output = u["output_tokens"].as_u64();
        // Codex includes cache hits in input. AGY reports them separately.
        Self {
            input,
            output,
            cached: u["cached_input_tokens"]
                .as_u64()
                .or(u["cache_read_tokens"].as_u64()),
            total: u["total_tokens"]
                .as_u64()
                .or_else(|| Some(input?.saturating_add(output?))),
        }
    }

    fn since(self, before: Self) -> Self {
        if self
            .total
            .zip(before.total)
            .is_some_and(|(now, old)| now < old)
        {
            return self;
        }
        let delta = |now: Option<u64>, old: Option<u64>| {
            let now = now?;
            Some(now.checked_sub(old?).unwrap_or(now))
        };
        Self {
            input: delta(self.input, before.input),
            output: delta(self.output, before.output),
            cached: delta(self.cached, before.cached),
            total: delta(self.total, before.total),
        }
    }

    fn usage(self) -> Option<Usage> {
        if self.input.is_none() && self.output.is_none() && self.total.is_none() {
            return None;
        }
        let mut usage = Usage::new(
            self.input.unwrap_or_default(),
            self.output.unwrap_or_default(),
            self.cached.unwrap_or_default(),
        );
        usage.total = self.total.unwrap_or(usage.total);
        Some(usage)
    }
}

#[derive(Default)]
pub(super) struct Meter {
    pi_completed: Option<Usage>,
    steps: HashMap<String, Usage>,
    message_id: Option<String>,
    resumed: bool,
    previous: Option<Counters>,
    pub session_usage: Option<Counters>,
}

impl Meter {
    pub fn resume(&mut self, previous: Option<Counters>) {
        self.resumed = true;
        self.previous = previous;
    }

    fn cumulative(&mut self, report: &Value) -> Option<Usage> {
        let current = Counters::from_cli(report);
        let usage = current.usage()?;
        self.session_usage = Some(current);
        // Without a baseline, keep only independently measured steps, if any.
        // Never subtract a previous report from this same process.
        if self.resumed {
            current.since(self.previous?).usage()
        } else {
            Some(usage)
        }
    }

    pub fn event(&mut self, v: &Value) -> Option<Usage> {
        let msg = &v["message"];
        match v["type"].as_str() {
            Some("turn.completed") => return self.cumulative(&v["usage"]),
            Some("message_update") => {
                let partial = Usage::pi(&v["assistantMessageEvent"]["partial"]["usage"])?;
                return Usage::combine(self.pi_completed, Some(partial));
            }
            Some("message_end") if msg["role"] == "assistant" => {
                let usage = Usage::pi(&msg["usage"])?;
                self.pi_completed = Usage::combine(self.pi_completed, Some(usage));
                return self.pi_completed;
            }
            // Final CLI summaries supersede all the intermediate snapshots.
            Some("result") => return Usage::claude(&v["usage"], Usage::default()),
            Some("assistant" | "stream_event") => {
                let ev = &v["event"];
                let (id, usage) = match ev["type"].as_str() {
                    Some("message_start") => {
                        self.message_id = ev["message"]["id"].as_str().map(str::to_owned);
                        (self.message_id.as_deref()?, &ev["message"]["usage"])
                    }
                    Some("message_delta") => (self.message_id.as_deref()?, &ev["usage"]),
                    None if v["type"] == "assistant" => (msg["id"].as_str()?, &msg["usage"]),
                    _ => return None,
                };
                let previous = self.steps.get(id).copied().unwrap_or_default();
                self.steps
                    .insert(id.into(), Usage::claude(usage, previous)?);
            }
            _ if v["event"] == "result" => return self.cumulative(&v["result"]["usage"]),
            _ if v["event"] == "step_update" => {
                let step = &v["step_update"];
                let usage = Counters::from_cli(&step["usage"]).usage()?;
                self.steps
                    .insert(step["step_index"].as_u64()?.to_string(), usage);
            }
            _ => return None,
        }
        self.steps
            .values()
            .copied()
            .map(Some)
            .fold(None, Usage::combine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn incomplete_snapshot_cannot_turn_a_missing_counter_into_a_zero_baseline() {
        let mut first = Meter::default();
        first.event(&json!({"type":"turn.completed","usage":{"input_tokens":100,"output_tokens":10,"cached_input_tokens":80}}));
        let mut next = Meter::default();
        next.resume(first.session_usage);
        assert_eq!(
            next.event(&json!({"type":"turn.completed","usage":{"total_tokens":130}})),
            Some(Usage {
                total: 20,
                ..Usage::default()
            })
        );
        let mut last = Meter::default();
        last.resume(next.session_usage);
        let report = json!({"type":"turn.completed","usage":{"input_tokens":140,"output_tokens":16,"cached_input_tokens":110}});
        assert_eq!(
            last.event(&report),
            Some(Usage {
                total: 26,
                ..Usage::default()
            })
        );
        let mut unchanged = Meter::default();
        unchanged.resume(last.session_usage);
        assert_eq!(unchanged.event(&report), Some(Usage::default()));
    }

    #[test]
    fn codex_usage_counts_cache_and_reasoning_only_once() {
        let mut meter = Meter::default();
        assert_eq!(meter.event(&json!({"type":"turn.completed","usage":{"input_tokens":200,"cached_input_tokens":80,"output_tokens":30,"reasoning_output_tokens":18}})),Some(Usage::new(200,30,80)));
        assert_eq!(meter.event(&json!({"type":"turn.completed"})), None);
        assert_eq!(
            meter.event(&json!({"type":"user","usage":{"input_tokens":456}})),
            None
        );
    }

    #[test]
    fn pi_partial_and_final_are_one_message_and_tool_results_do_not_count() {
        let mut m = Meter::default();
        let delta = json!({"type":"message_update","assistantMessageEvent":{"partial":{"usage":{"input":10,"cacheRead":7,"cacheWrite":1,"output":2,"totalTokens":20}}}});
        assert_eq!(m.event(&delta), Some(Usage::new(18, 2, 7)));
        let end = json!({"type":"message_end","message":{"role":"assistant","usage":{"input":10,"cacheRead":7,"cacheWrite":1,"output":5,"totalTokens":23}}});
        assert_eq!(m.event(&end), Some(Usage::new(18, 5, 7)));
        assert_eq!(
            m.event(
                &json!({"type":"message_end","message":{"role":"toolResult","usage":{"input":500}}})
            ),
            None
        );
        assert_eq!(m.event(&delta), Some(Usage::new(36, 7, 14)));
        assert_eq!(m.event(&end), Some(Usage::new(36, 10, 14)));
    }

    #[test]
    fn claude_repeated_blocks_and_final_summary_replace_intermediate_counts() {
        let mut m = Meter::default();
        let msg = json!({"id":"msg_a","usage":{"input_tokens":3,"cache_read_input_tokens":10,"cache_creation_input_tokens":5,"output_tokens":1}});
        assert_eq!(
            m.event(&json!({"type":"stream_event","event":{"type":"message_start","message":msg}})),
            Some(Usage::new(18, 1, 10))
        );
        assert_eq!(m.event(&json!({"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":7}}})),Some(Usage::new(18,7,10)));
        assert_eq!(
            m.event(&json!({"type":"assistant","message":msg})),
            Some(Usage::new(18, 7, 10))
        );
        assert_eq!(m.event(&json!({"type":"assistant","message":{"id":"msg_b","usage":{"input_tokens":2,"output_tokens":4}}})),Some(Usage::new(20,11,10)));
        assert_eq!(m.event(&json!({"type":"result","usage":{"input_tokens":5,"cache_read_input_tokens":10,"cache_creation_input_tokens":5,"output_tokens":15}})),Some(Usage::new(20,15,10)));
    }

    #[test]
    fn agy_steps_updated_in_place_and_replaced_by_final_summary() {
        let mut m = Meter::default();
        let step = |i, n| json!({"event":"step_update","step_update":{"step_index":i,"usage":{"input_tokens":100,"output_tokens":n,"cache_read_tokens":80,"thinking_tokens":1}}});
        assert_eq!(m.event(&step(0, 1)), Some(Usage::new(100, 1, 80)));
        assert_eq!(m.event(&step(0, 3)), Some(Usage::new(100, 3, 80)));
        assert_eq!(m.event(&step(1, 2)), Some(Usage::new(200, 5, 160)));
        assert_eq!(m.event(&json!({"event":"result","result":{"usage":{"input_tokens":200,"output_tokens":7,"cache_read_tokens":160,"total_tokens":207}}})),Some(Usage::new(200,7,160)));
    }
}
