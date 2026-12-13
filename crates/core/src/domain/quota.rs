//! The free quotas of a key and the windows they are counted over (K2).
//! From tiersurf.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

/// Caps per minute and per day, in requests and in tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Requests per minute.
    pub rpm: Option<u64>,
    /// Requests per day.
    pub rpd: Option<u64>,
    /// Tokens per minute.
    pub tpm: Option<u64>,
    /// Tokens per day.
    pub tpd: Option<u64>,
}

impl Limits {
    fn per_minute(&self) -> bool {
        self.rpm.is_some() || self.tpm.is_some()
    }

    fn per_day(&self) -> bool {
        self.rpd.is_some() || self.tpd.is_some()
    }

    /// Whether it caps anything.
    pub fn any(&self) -> bool {
        self.per_minute() || self.per_day()
    }
}

/// What was used inside a window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Used {
    /// Requests made.
    pub requests: u64,
    /// Tokens booked.
    pub tokens: u64,
}

/// Whose usage a window counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// This model on this key.
    Model,
    /// Every model on this key.
    Account,
}

/// A window: what `scope` used since `since` must leave room under its caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// Whose usage it counts.
    pub scope: Scope,
    /// Since when.
    pub since: Timestamp,
    /// The most requests.
    pub max_requests: Option<u64>,
    /// The most tokens.
    pub max_tokens: Option<u64>,
}

impl Window {
    /// Whether one more request of `tokens` fits.
    pub fn has_room(&self, used: Used, tokens: u64) -> bool {
        self.max_requests.is_none_or(|max| used.requests < max)
            && self
                .max_tokens
                .is_none_or(|max| used.tokens.saturating_add(tokens) <= max)
    }
}

/// The start of a model's daily window: 24 sliding hours, except at
/// Google, which starts again at midnight in Los Angeles (`pacific`).
pub fn model_day_start(provider: &str, now: Timestamp, pacific: &TimeZone) -> Timestamp {
    let sliding = now - SignedDuration::from_hours(24);
    if provider != "google" {
        return sliding;
    }
    now.to_zoned_datetime(pacific.clone())
        .start_of_day()
        .map_or(sliding, |midnight| midnight.timestamp())
}

/// The start of the UTC day: account caps start again at midnight UTC.
pub fn utc_day_start(now: Timestamp) -> Timestamp {
    let day = 86_400;
    Timestamp::from_second(now.as_second() - now.as_second().rem_euclid(day)).unwrap_or(now)
}

/// Every window that caps a request on `provider`'s `limits` (one model) and
/// `account` (all its models) at `now`.
pub fn windows(
    provider: &str,
    limits: Limits,
    account: Limits,
    now: Timestamp,
    pacific: &TimeZone,
) -> Vec<Window> {
    let mut windows = Vec::new();
    for (scope, limits, day_start) in [
        (
            Scope::Model,
            limits,
            model_day_start(provider, now, pacific),
        ),
        (Scope::Account, account, utc_day_start(now)),
    ] {
        if limits.per_minute() {
            windows.push(Window {
                scope,
                since: now - SignedDuration::from_mins(1),
                max_requests: limits.rpm,
                max_tokens: limits.tpm,
            });
        }
        if limits.per_day() {
            windows.push(Window {
                scope,
                since: day_start,
                max_requests: limits.rpd,
                max_tokens: limits.tpd,
            });
        }
    }
    windows
}

/// Rough count: four characters per token.
pub fn estimate_tokens(chars: usize) -> u64 {
    u64::try_from(chars).unwrap_or(u64::MAX).div_ceil(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Timestamp {
        s.parse().expect("instant")
    }

    #[test]
    fn k2_google_starts_its_day_at_midnight_in_los_angeles() {
        let pacific = TimeZone::get("America/Los_Angeles").expect("zone");
        // 07:59 UTC on 15 January is still the 14th in Los Angeles.
        let before = at("2026-01-15T07:59:00Z");
        let after = at("2026-01-15T08:01:00Z");
        let start = model_day_start("google", after, &pacific);
        assert!(before < start && start <= after);
        assert_eq!(
            model_day_start("groq", after, &pacific),
            after - SignedDuration::from_hours(24)
        );
        assert_eq!(utc_day_start(after), at("2026-01-15T00:00:00Z"));
    }

    #[test]
    fn k2_a_key_is_capped_by_its_model_and_its_account() {
        let now = at("2026-01-15T10:00:05Z");
        let windows = windows(
            "p",
            Limits {
                rpm: Some(2),
                ..Limits::default()
            },
            Limits {
                tpd: Some(100),
                ..Limits::default()
            },
            now,
            &TimeZone::UTC,
        );
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].scope, Scope::Model);
        assert_eq!(windows[0].since, now - SignedDuration::from_mins(1));
        assert_eq!(windows[1].since, at("2026-01-15T00:00:00Z"));
        let used = |requests, tokens| Used { requests, tokens };
        assert!(windows[0].has_room(used(1, 0), 50));
        assert!(!windows[0].has_room(used(2, 0), 50));
        assert!(!windows[1].has_room(used(0, 60), 50));
        assert!(windows[1].has_room(used(0, 50), 50));
    }

    #[test]
    fn tokens_are_counted_four_characters_each() {
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(9), 3);
    }
}
