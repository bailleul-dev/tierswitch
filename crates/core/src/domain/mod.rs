//! The routing of requests among language model providers.
//!
//! Invariants, each tested under its name:
//! - R1: a provider the user disabled is never a candidate;
//! - R2: a provider that is down is a candidate only when no other is up;
//! - R3: the default mode offers one provider, never more;
//! - R4: round robin starts each request at the next provider;
//! - R5: the order holds every known provider once, and only them.

pub mod catalog;
pub mod discovery;
pub mod failure;
pub mod keys;
pub mod plan;
pub mod quirks;
pub mod quota;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// How requests are shared among the providers that are on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The first provider on, without falling back.
    #[default]
    Default,
    /// The first provider on; on failure, the next, in order.
    Ordered,
    /// Each request to the next provider on, in turn, falling back on failure.
    RoundRobin,
}

impl Mode {
    /// Every mode, in the order settings show them.
    pub const ALL: [Self; 3] = [Self::Default, Self::Ordered, Self::RoundRobin];

    /// Its name in the API: `default`, `ordered`, `round_robin`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Ordered => "ordered",
            Self::RoundRobin => "round_robin",
        }
    }

    /// Reads a mode's name.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == raw.trim())
    }
}

/// What the last check of a provider found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Health {
    /// Not checked yet.
    #[default]
    Unknown,
    /// It answered.
    Up {
        /// When it last answered.
        checked_at: Timestamp,
        /// How long it took, in milliseconds.
        latency_ms: u64,
    },
    /// It failed: left aside until a check passes again.
    Down {
        /// Since when it fails.
        since: Timestamp,
        /// When it last failed.
        checked_at: Timestamp,
        /// Why, in words.
        reason: String,
    },
}

impl Health {
    /// Whether it is left aside.
    pub fn is_down(&self) -> bool {
        matches!(self, Self::Down { .. })
    }
}

/// One provider, as the user and the checks left it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderState {
    /// Its name: `mistral`, `openrouter`…
    pub name: String,
    /// Whether the user lets it answer.
    pub enabled: bool,
    /// What the last check found.
    #[serde(default)]
    pub health: Health,
}

/// Why a change to the routing was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RoutingError {
    /// No such provider.
    #[error("unknown provider {0:?}")]
    Unknown(String),
    /// An order must name every provider once (R5).
    #[error("the order must name every provider once: {0}")]
    NotAnOrder(String),
}

/// The providers in the user's order, the mode, and their health.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routing {
    mode: Mode,
    /// In the user's order.
    providers: Vec<ProviderState>,
}

impl Routing {
    /// The `known` providers in that order, all on, not checked yet, in the
    /// default mode.
    pub fn new(known: &[&str]) -> Self {
        Self::new_with(known, |_| true)
    }

    /// The `known` providers in that order, those `on` says on, the others
    /// off (a provider of the catalogue comes in off).
    pub fn new_with(known: &[&str], on: impl Fn(&str) -> bool) -> Self {
        Self {
            mode: Mode::Default,
            providers: dedup(known)
                .into_iter()
                .map(|name| ProviderState {
                    name: name.to_owned(),
                    enabled: on(name),
                    health: Health::Unknown,
                })
                .collect(),
        }
    }

    /// R5: the routing kept, made to fit the `known` providers: those no
    /// longer known are dropped, new ones come last, on.
    pub fn reconcile(self, known: &[&str]) -> Self {
        self.reconcile_with(known, |_| true)
    }

    /// R5, as [`Self::reconcile`]; a new provider is on when `on` says so.
    pub fn reconcile_with(mut self, known: &[&str], on: impl Fn(&str) -> bool) -> Self {
        let known = dedup(known);
        self.providers.retain(|p| known.contains(&p.name.as_str()));
        let mut seen: Vec<String> = Vec::new();
        self.providers.retain(|p| {
            let first = !seen.contains(&p.name);
            seen.push(p.name.clone());
            first
        });
        for name in known {
            if !self.providers.iter().any(|p| p.name == name) {
                self.providers.push(ProviderState {
                    name: name.to_owned(),
                    enabled: on(name),
                    health: Health::Unknown,
                });
            }
        }
        self
    }

    /// The mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The providers, in order.
    pub fn providers(&self) -> &[ProviderState] {
        &self.providers
    }

    /// The provider `name`, if known.
    pub fn provider(&self, name: &str) -> Option<&ProviderState> {
        self.providers.iter().find(|p| p.name == name)
    }

    /// Shares requests by `mode` from now on.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// R5: puts the providers in `order`, which names each of them once.
    pub fn set_order(&mut self, order: &[String]) -> Result<(), RoutingError> {
        let names: Vec<&str> = order.iter().map(String::as_str).collect();
        if names.len() != self.providers.len()
            || dedup(&names).len() != names.len()
            || names.iter().any(|n| self.provider(n).is_none())
        {
            return Err(RoutingError::NotAnOrder(names.join(", ")));
        }
        let mut sorted = Vec::with_capacity(self.providers.len());
        for name in names {
            let index = self
                .providers
                .iter()
                .position(|p| p.name == name)
                .expect("invariant: every name was checked to be known");
            sorted.push(self.providers.remove(index));
        }
        self.providers = sorted;
        Ok(())
    }

    /// Lets `name` answer, or not.
    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> Result<(), RoutingError> {
        self.state(name)?.enabled = enabled;
        Ok(())
    }

    /// `name` answered at `at`, in `latency_ms`: it is up again.
    pub fn record_up(&mut self, name: &str, at: Timestamp, latency_ms: u64) {
        if let Ok(state) = self.state(name) {
            state.health = Health::Up {
                checked_at: at,
                latency_ms,
            };
        }
    }

    /// `name` failed at `at`: it is left aside, and stays down since the
    /// first failure.
    pub fn record_down(&mut self, name: &str, at: Timestamp, reason: impl Into<String>) {
        if let Ok(state) = self.state(name) {
            let since = match state.health {
                Health::Down { since, .. } => since,
                _ => at,
            };
            state.health = Health::Down {
                since,
                checked_at: at,
                reason: reason.into(),
            };
        }
    }

    /// The providers to try for a request, in the order to try them.
    /// `eligible` says which can serve it at all (a key, a model for the
    /// tier); `turn` counts the requests, for round robin.
    pub fn candidates(&self, eligible: impl Fn(&str) -> bool, turn: u64) -> Vec<String> {
        let on: Vec<&ProviderState> = self
            .providers
            .iter()
            .filter(|p| p.enabled && eligible(&p.name))
            .collect();
        let up: Vec<&ProviderState> = on.iter().copied().filter(|p| !p.health.is_down()).collect();
        let pool = if up.is_empty() { on } else { up };
        let mut names: Vec<String> = pool.iter().map(|p| p.name.clone()).collect();
        match self.mode {
            Mode::Default => names.truncate(1),
            Mode::Ordered => {}
            Mode::RoundRobin => {
                if !names.is_empty() {
                    let start = usize::try_from(turn % names.len() as u64).unwrap_or(0);
                    names.rotate_left(start);
                }
            }
        }
        names
    }

    fn state(&mut self, name: &str) -> Result<&mut ProviderState, RoutingError> {
        self.providers
            .iter_mut()
            .find(|p| p.name == name)
            .ok_or_else(|| RoutingError::Unknown(name.to_owned()))
    }
}

fn dedup<'a>(names: &[&'a str]) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::with_capacity(names.len());
    for name in names {
        if !out.contains(name) {
            out.push(name);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNOWN: [&str; 3] = ["mistral", "openrouter", "kilo"];

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).expect("instant")
    }

    fn all(_: &str) -> bool {
        true
    }

    fn routing(mode: Mode) -> Routing {
        let mut routing = Routing::new(&KNOWN);
        routing.set_mode(mode);
        routing
    }

    #[test]
    fn without_settings_the_first_provider_answers_alone() {
        assert_eq!(routing(Mode::Default).candidates(all, 7), ["mistral"]);
    }

    #[test]
    fn r1_a_provider_the_user_disabled_is_never_a_candidate() {
        for mode in Mode::ALL {
            let mut routing = routing(mode);
            routing.set_enabled("mistral", false).expect("known");
            routing.record_down("openrouter", at(1), "401");
            routing.record_down("kilo", at(1), "401");
            assert!(
                (0..4).all(|turn| !routing
                    .candidates(all, turn)
                    .contains(&"mistral".to_owned())),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn r2_a_provider_down_is_tried_only_when_none_is_up() {
        let mut routing = routing(Mode::Ordered);
        routing.record_down("mistral", at(1), "HTTP 401");
        assert_eq!(routing.candidates(all, 0), ["openrouter", "kilo"]);
        routing.record_down("openrouter", at(2), "HTTP 402");
        routing.record_down("kilo", at(2), "timeout");
        assert_eq!(
            routing.candidates(all, 0),
            ["mistral", "openrouter", "kilo"],
            "all down: trying beats giving up"
        );
        routing.record_up("mistral", at(3), 420);
        assert_eq!(routing.candidates(all, 0), ["mistral"]);
    }

    #[test]
    fn r3_the_default_mode_offers_one_provider() {
        let mut routing = routing(Mode::Default);
        assert_eq!(routing.candidates(all, 3).len(), 1);
        routing.record_down("mistral", at(1), "HTTP 401");
        assert_eq!(routing.candidates(all, 3), ["openrouter"]);
    }

    #[test]
    fn r4_round_robin_starts_each_request_at_the_next_provider() {
        let routing = routing(Mode::RoundRobin);
        let firsts: Vec<String> = (0..4)
            .map(|turn| routing.candidates(all, turn)[0].clone())
            .collect();
        assert_eq!(firsts, ["mistral", "openrouter", "kilo", "mistral"]);
        assert_eq!(
            routing.candidates(all, 1),
            ["openrouter", "kilo", "mistral"],
            "the others follow, to fall back on"
        );
    }

    #[test]
    fn r5_the_order_names_every_provider_once() {
        let mut routing = routing(Mode::Ordered);
        let order = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(routing.set_order(&order(&["kilo", "mistral"])).is_err());
        assert!(
            routing
                .set_order(&order(&["kilo", "kilo", "mistral"]))
                .is_err()
        );
        assert!(
            routing
                .set_order(&order(&["kilo", "eden", "mistral"]))
                .is_err()
        );
        routing
            .set_order(&order(&["kilo", "mistral", "openrouter"]))
            .expect("an order");
        assert_eq!(routing.candidates(all, 0)[0], "kilo");
        let kept = routing.reconcile(&["mistral", "kilo", "requesty", "mistral"]);
        let names: Vec<&str> = kept.providers().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["kilo", "mistral", "requesty"]);
    }

    #[test]
    fn a_provider_that_cannot_serve_is_skipped() {
        let routing = routing(Mode::Ordered);
        assert_eq!(
            routing.candidates(|name| name != "openrouter", 0),
            ["mistral", "kilo"]
        );
    }

    #[test]
    fn down_since_the_first_failure_and_up_again_when_it_answers() {
        let mut routing = routing(Mode::Ordered);
        routing.record_down("kilo", at(10), "HTTP 401");
        routing.record_down("kilo", at(20), "HTTP 401");
        assert_eq!(
            routing.provider("kilo").map(|p| p.health.clone()),
            Some(Health::Down {
                since: at(10),
                checked_at: at(20),
                reason: "HTTP 401".into()
            })
        );
        routing.record_up("kilo", at(30), 250);
        assert!(!routing.provider("kilo").is_some_and(|p| p.health.is_down()));
        assert!(routing.set_enabled("eden", false).is_err());
    }
}
