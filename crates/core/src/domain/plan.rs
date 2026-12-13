//! Which provider, model and key to try for a request, and in which order
//! (K1, K5, K6). From tiersurf.

use std::collections::BTreeMap;
use std::time::Duration;

use jiff::Timestamp;
use serde_json::Value;

use crate::domain::catalog::ModelSpec;
use crate::domain::keys::KeyId;
use crate::domain::quota::estimate_tokens;

/// K6: the most attempts for one request.
pub const MAX_ATTEMPTS: usize = 20;
/// K6: the longest one request may take, attempts included.
pub const BUDGET: Duration = Duration::from_secs(120);
/// Output tokens booked before the answer is known.
const OUTPUT_RESERVE: u64 = 2000;
/// What an image counts for, in characters.
const IMAGE_CHARS: usize = 4000;

/// What a request asks of a model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Needs {
    /// It offers tools.
    pub tools: bool,
    /// It holds an image.
    pub vision: bool,
    /// Its size, in tokens, roughly.
    pub input_tokens: u64,
    /// The tokens booked on the quotas: the input and some output.
    pub reserve: u64,
}

impl Needs {
    /// Reads a Chat Completions request.
    pub fn of(request: &Value) -> Self {
        let tools = request["tools"].as_array().is_some_and(|t| !t.is_empty());
        let mut chars = request["tools"].to_string().len() * usize::from(tools);
        let mut vision = false;
        for message in request["messages"].as_array().into_iter().flatten() {
            match &message["content"] {
                Value::String(text) => chars += text.len(),
                Value::Array(parts) => {
                    for part in parts {
                        if part["type"] == "image_url" {
                            vision = true;
                            chars += IMAGE_CHARS;
                        } else {
                            chars += part["text"].as_str().map_or(0, str::len);
                        }
                    }
                }
                _ => {}
            }
            if let Some(calls) = message["tool_calls"].as_array() {
                chars += calls.iter().map(|c| c.to_string().len()).sum::<usize>();
            }
        }
        let input_tokens = estimate_tokens(chars);
        let output = request["max_tokens"]
            .as_u64()
            .or_else(|| request["max_completion_tokens"].as_u64())
            .unwrap_or(OUTPUT_RESERVE)
            .min(OUTPUT_RESERVE);
        Self {
            tools,
            vision,
            input_tokens,
            reserve: input_tokens + output,
        }
    }

    /// Whether `model` can serve it.
    pub fn met_by(&self, model: &ModelSpec) -> bool {
        (!self.tools || model.tools)
            && (!self.vision || model.vision)
            && model.context.is_none_or(|c| self.input_tokens < c)
    }
}

/// Which models of a provider come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// The smartest: `medium`, `large`.
    Smart,
    /// The fastest: `small`.
    Fast,
}

/// The models of a catalogue provider to try for a request, in order:
/// only those that call tools and can serve
/// it, ranked by `order`, a model that fails moving back by its `penalty`.
pub fn chain<'a>(
    models: impl Iterator<Item = &'a ModelSpec>,
    order: Order,
    needs: &Needs,
    penalty: impl Fn(&ModelSpec) -> u32,
) -> Vec<&'a ModelSpec> {
    let mut models: Vec<&ModelSpec> = models
        .filter(|m| m.enabled && m.tools && needs.met_by(m))
        .collect();
    models.sort_by_key(|m| match order {
        Order::Smart => (m.intelligence + penalty(m), m.speed),
        Order::Fast => (m.speed + penalty(m), m.intelligence),
    });
    models
}

/// One provider chosen for a request: its models, in order, and how many
/// keys it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// Its models, in the order to try them.
    pub models: Vec<String>,
    /// How many keys it has.
    pub keys: usize,
}

/// One attempt: indices into the choices, their models and keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt {
    /// Which choice.
    pub provider: usize,
    /// Which of its models.
    pub model: usize,
    /// Which of its keys.
    pub key: usize,
}

/// K1: every attempt, in order: the providers as chosen, then each of their
/// models, then each of their keys, starting at the next key each `turn`.
pub fn attempts(choices: &[Choice], turn: u64) -> Vec<Attempt> {
    let mut out = Vec::new();
    for (provider, choice) in choices.iter().enumerate() {
        if choice.keys == 0 {
            continue;
        }
        let start = usize::try_from(turn % choice.keys as u64).unwrap_or(0);
        for model in 0..choice.models.len() {
            for i in 0..choice.keys {
                out.push(Attempt {
                    provider,
                    model,
                    key: (start + i) % choice.keys,
                });
            }
        }
    }
    out
}

/// The most a model may move back.
const MAX_PENALTY: u32 = 10;
/// How long a penalty point lasts.
const FADE: Duration = Duration::from_secs(120);

/// K5: how far back each model that failed moves, by provider and model.
#[derive(Debug, Clone, Default)]
pub struct Penalties {
    points: BTreeMap<(String, String), (u32, Timestamp)>,
}

impl Penalties {
    /// Its penalty at `now`: what it earned, less a point per two minutes.
    pub fn of(&self, provider: &str, model: &str, now: Timestamp) -> u32 {
        self.points
            .get(&(provider.to_owned(), model.to_owned()))
            .map_or(0, |(points, at)| faded(*points, *at, now))
    }

    /// It failed: one point more.
    pub fn failed(&mut self, provider: &str, model: &str, now: Timestamp) {
        let points = (self.of(provider, model, now) + 1).min(MAX_PENALTY);
        self.points
            .insert((provider.to_owned(), model.to_owned()), (points, now));
    }

    /// It answered: one point less.
    pub fn answered(&mut self, provider: &str, model: &str, now: Timestamp) {
        let points = self.of(provider, model, now).saturating_sub(1);
        let key = (provider.to_owned(), model.to_owned());
        if points == 0 {
            self.points.remove(&key);
        } else {
            self.points.insert(key, (points, now));
        }
    }
}

fn faded(points: u32, at: Timestamp, now: Timestamp) -> u32 {
    let elapsed = now.duration_since(at).as_secs().max(0).unsigned_abs();
    let gone = u32::try_from(elapsed / FADE.as_secs()).unwrap_or(u32::MAX);
    points.saturating_sub(gone)
}

/// K3: the rate limits in a row on each route (provider, model, key), with
/// no answer between.
#[derive(Debug, Clone, Default)]
pub struct Strikes {
    counts: BTreeMap<(String, String, KeyId), usize>,
}

impl Strikes {
    /// One more rate limit on the route: how many in a row now.
    pub fn hit(&mut self, provider: &str, model: &str, key: &KeyId) -> usize {
        let count = self
            .counts
            .entry((provider.to_owned(), model.to_owned(), key.clone()))
            .or_insert(0);
        *count += 1;
        *count
    }

    /// The route answered: the count starts again.
    pub fn clear(&mut self, provider: &str, model: &str, key: &KeyId) {
        self.counts
            .remove(&(provider.to_owned(), model.to_owned(), key.clone()));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::domain::keys::Secret;
    use crate::domain::quota::Limits;

    fn model(id: &str, intelligence: u32, speed: u32, tools: bool) -> ModelSpec {
        ModelSpec {
            provider: "groq".into(),
            id: id.into(),
            name: None,
            intelligence,
            speed,
            limits: Limits::default(),
            context: Some(8000),
            tools,
            vision: false,
            enabled: true,
        }
    }

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).expect("instant")
    }

    #[test]
    fn k1_providers_then_models_then_keys_from_the_next_key() {
        let choices = [
            Choice {
                models: vec!["a1".into(), "a2".into()],
                keys: 2,
            },
            Choice {
                models: vec!["b1".into()],
                keys: 0,
            },
            Choice {
                models: vec!["c1".into()],
                keys: 1,
            },
        ];
        let seen = |turn| {
            attempts(&choices, turn)
                .into_iter()
                .map(|a| (a.provider, a.model, a.key))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            seen(0),
            [(0, 0, 0), (0, 0, 1), (0, 1, 0), (0, 1, 1), (2, 0, 0)]
        );
        assert_eq!(
            seen(1),
            [(0, 0, 1), (0, 0, 0), (0, 1, 1), (0, 1, 0), (2, 0, 0)],
            "the next request starts at the next key"
        );
    }

    #[test]
    fn the_smartest_or_the_fastest_models_that_call_tools_come_first() {
        let models = [
            model("slow-smart", 1, 9, true),
            model("fast-dumb", 9, 1, true),
            model("no-tools", 0, 0, false),
        ];
        let needs = Needs::default();
        let ids = |order| {
            chain(models.iter(), order, &needs, |_| 0)
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Order::Smart), ["slow-smart", "fast-dumb"]);
        assert_eq!(ids(Order::Fast), ["fast-dumb", "slow-smart"]);
    }

    #[test]
    fn a_model_that_cannot_serve_the_request_is_left_out() {
        let mut seeing = model("sees", 5, 5, true);
        seeing.vision = true;
        let models = [model("blind", 1, 1, true), seeing];
        let request = json!({"messages": [{"role": "user", "content": [
            {"type": "text", "text": "what is it?"},
            {"type": "image_url", "image_url": {"url": "data:"}}
        ]}]});
        let needs = Needs::of(&request);
        assert!(needs.vision && !needs.tools);
        let ids: Vec<&str> = chain(models.iter(), Order::Smart, &needs, |_| 0)
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ids, ["sees"]);
        let long = json!({"messages": [{"role": "user", "content": "x".repeat(40_000)}]});
        assert!(!Needs::of(&long).met_by(&model("short", 1, 1, true)));
    }

    #[test]
    fn a_request_books_its_input_and_some_output() {
        let request = json!({
            "max_tokens": 10,
            "messages": [{"role": "user", "content": "12345678"}],
        });
        let needs = Needs::of(&request);
        assert_eq!(needs.input_tokens, 2);
        assert_eq!(needs.reserve, 12);
        assert_eq!(Needs::of(&json!({"messages": []})).reserve, OUTPUT_RESERVE);
    }

    #[test]
    fn k5_a_model_that_fails_moves_back_and_returns_as_it_answers_or_time_passes() {
        let mut penalties = Penalties::default();
        for _ in 0..12 {
            penalties.failed("groq", "m", at(0));
        }
        assert_eq!(penalties.of("groq", "m", at(0)), MAX_PENALTY);
        penalties.answered("groq", "m", at(0));
        assert_eq!(penalties.of("groq", "m", at(0)), MAX_PENALTY - 1);
        assert_eq!(penalties.of("groq", "m", at(240)), MAX_PENALTY - 3);
        assert_eq!(penalties.of("groq", "m", at(10_000)), 0);
        assert_eq!(penalties.of("groq", "other", at(0)), 0);
        let models = [model("first", 1, 1, true), model("second", 2, 2, true)];
        penalties.failed("groq", "first", at(0));
        penalties.failed("groq", "first", at(0));
        let ids: Vec<&str> = chain(models.iter(), Order::Smart, &Needs::default(), |m| {
            penalties.of(&m.provider, &m.id, at(0))
        })
        .iter()
        .map(|m| m.id.as_str())
        .collect();
        assert_eq!(ids, ["second", "first"]);
    }

    #[test]
    fn k3_rate_limits_are_counted_in_a_row_until_an_answer() {
        let key = Secret::new("k").expect("a key").id();
        let mut strikes = Strikes::default();
        assert_eq!(strikes.hit("groq", "m", &key), 1);
        assert_eq!(strikes.hit("groq", "m", &key), 2);
        assert_eq!(strikes.hit("groq", "other", &key), 1);
        strikes.clear("groq", "m", &key);
        assert_eq!(strikes.hit("groq", "m", &key), 1);
    }

    #[test]
    fn k6_a_request_is_bounded() {
        assert_eq!(MAX_ATTEMPTS, 20);
        assert_eq!(BUDGET, Duration::from_secs(120));
    }
}
