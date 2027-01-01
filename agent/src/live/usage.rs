//! Standard USD rates from https://developers.openai.com/api/docs/pricing.
//! Audio-only GPT-Live-1.2 over WebSocket; muting input is still active time.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

const VOICE_PER_MINUTE: f64 = 0.05;
const SEARCH_PER_CALL: f64 = 0.01;
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(super) struct Usage {
    id: u64,
    seconds: Option<f64>,
    pub closed: bool,
    final_seconds: bool,
    responses: HashSet<String>,
    tokens_usd: f64,
    searches: usize,
    missing: bool,
}

impl Usage {
    pub fn new() -> Self {
        let mut usage = Self::default();
        usage.id = NEXT.fetch_add(1, Ordering::Relaxed);
        usage
    }

    pub fn observe(&mut self, event: &Value) {
        let kind = string(&event["type"]);
        match kind {
            "session.usage.updated" | "session.closed" => {
                self.closed = kind == "session.closed";
                if let Some(seconds) = event["usage"]["seconds"].as_f64().filter(|s| *s >= 0.) {
                    let changed = self.seconds != Some(seconds);
                    self.seconds = Some(seconds);
                    self.final_seconds = self.closed;
                    if changed && !self.closed {
                        println!(
                            "Live usage session={} seconds={seconds} voice_usd={:.8}",
                            self.id,
                            seconds * VOICE_PER_MINUTE / 60.
                        );
                    }
                }
            }
            "response.event" => self.backend(&event["event"]),
            _ => {}
        }
    }

    pub fn backend(&mut self, event: &Value) {
        if !matches!(
            string(&event["type"]),
            "response.completed" | "response.failed" | "response.incomplete" | "response.cancelled"
        ) {
            return;
        }
        let r = &event["response"];
        let Some(id) = r["id"].as_str().filter(|s| !s.is_empty()) else {
            self.missing = true;
            return;
        };
        if !self.responses.insert(id.to_owned()) {
            return;
        }
        let searches = r["output"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["type"] == "web_search_call")
            .count();
        self.searches += searches;
        let u = &r["usage"];
        let (Some(input), Some(output)) = (u["input_tokens"].as_u64(), u["output_tokens"].as_u64())
        else {
            self.missing = true;
            println!(
                "Live backend session={} usage=na searches={searches}",
                self.id
            );
            return;
        };
        let details = &u["input_tokens_details"];
        let cached = details["cached_tokens"].as_u64().unwrap_or(0);
        let writes = details["cache_write_tokens"].as_u64().unwrap_or(0);
        let long = details["cache_write_tokens_details"]["ttl_12h_tokens"]
            .as_u64()
            .unwrap_or(0);
        // GPT-6 Luna prices per million tokens. Reads and both write tiers
        // are already included in input_tokens.
        let plain = input.saturating_sub(cached).saturating_sub(writes);
        let usd = (plain as f64 * 0.10
            + cached as f64 * 0.01
            + writes.saturating_sub(long) as f64 * 0.125
            + long as f64 * 0.25
            + output as f64 * 0.50)
            / 1_000_000.;
        self.tokens_usd += usd;
        println!(
            "Live backend session={} response={} input={input} cached={cached} writes={writes} writes_12h={long} output={output} searches={searches} tokens_usd={usd:.8} search_usd={:.8}",
            self.id,
            self.responses.len(),
            searches as f64 * SEARCH_PER_CALL
        );
    }

    fn cost(&self) -> store::costs::Day {
        let seconds = self.seconds.unwrap_or_default();
        store::costs::Day {
            sessions: 1,
            partial: u64::from(!self.final_seconds || self.missing),
            seconds,
            voice: seconds * VOICE_PER_MINUTE / 60.,
            tokens: self.tokens_usd,
            search: self.searches as f64 * SEARCH_PER_CALL,
        }
    }

    fn summary(&self) -> String {
        let cost = self.cost();
        let seconds = self.seconds.map_or_else(|| "na".into(), |s| s.to_string());
        let search = cost.search;
        let voice = self.seconds.map(|_| cost.voice);
        let money = |v: Option<f64>| v.map_or_else(|| "na".into(), |x| format!("{x:.8}"));
        let total = voice.map(|v| v + self.tokens_usd + search);
        format!(
            "Live cost session={} confirmed={} partial={} seconds={seconds} voice_usd={} tokens_usd={:.8} searches={} search_usd={search:.8} estimated_usd={}",
            self.id,
            self.closed,
            cost.partial != 0,
            money(voice),
            self.tokens_usd,
            self.searches,
            money(total)
        )
    }
}

impl Drop for Usage {
    fn drop(&mut self) {
        println!("{}", self.summary());
        if !cfg!(test) && (self.seconds.is_some() || !self.responses.is_empty() || self.closed) {
            store::costs::record(self.cost());
        }
    }
}

#[test]
fn cumulative_seconds_and_unique_responses() {
    let mut u = Usage::new();
    assert!(u.summary().contains("estimated_usd=na"));
    for seconds in [12, 15, 15] {
        u.observe(&json!({"type":"session.usage.updated","usage":{"seconds":seconds}}));
    }
    assert!(
        u.summary()
            .contains("partial=true seconds=15 voice_usd=0.01250000")
    );
    let event = json!({"type":"response.completed","response":{"id":"one","usage":{
        "input_tokens":12000,"input_tokens_details":{"cached_tokens":4000,"cache_write_tokens":7000,
        "cache_write_tokens_details":{"ttl_12h_tokens":1000}},"output_tokens":100},
        "output":[{"type":"web_search_call"},{"type":"message"}]}});
    u.backend(&event);
    u.observe(&json!({"type":"response.event","event":event}));
    u.observe(&json!({"type":"session.closed","usage":{"seconds":30}}));
    assert!(
        u.summary()
            .contains("confirmed=true partial=false seconds=30")
    );
    assert!(u.summary().contains("estimated_usd=0.03619000"));
}

#[test]
fn incomplete_usage_is_visible() {
    let mut u = Usage::new();
    u.observe(&json!({"type":"session.usage.updated","usage":{"seconds":9}}));
    u.observe(&json!({"type":"session.closed"}));
    assert!(
        u.summary()
            .contains("confirmed=true partial=true seconds=9")
    );
    let mut u = Usage::new();
    u.backend(&json!({"type":"response.completed","response":{"id":"two"}}));
    u.observe(&json!({"type":"session.closed","usage":{"seconds":9}}));
    assert!(u.summary().contains("partial=true"));
}
