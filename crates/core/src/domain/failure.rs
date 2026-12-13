//! What a provider's failure means, and how long its key and model are left
//! aside for it (K3 and K4). From tiersurf.

use std::time::Duration;

use jiff::Timestamp;
use serde_json::Value;

/// Why an attempt failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The key itself is refused.
    Auth,
    /// The account is out of credit.
    Payment,
    /// This key may not use this model.
    Forbidden,
    /// The provider no longer serves the model.
    ModelGone,
    /// Too many requests.
    RateLimited,
    /// The prompt does not fit this model; another may take it.
    TooLarge,
    /// The provider refused the request's shape; another may accept it.
    BadRequest,
    /// 5xx, timeout, network.
    Transient,
}

const HOUR: Duration = Duration::from_secs(3600);
/// The longest a key or a model is left aside.
pub const DAY: Duration = Duration::from_secs(24 * 3600);
const TRANSIENT: Duration = Duration::from_secs(90);
/// K3: repeated rate limits on one route, with no answer between.
const RATE_LIMIT_LADDER: [Duration; 4] = [
    TRANSIENT,
    Duration::from_secs(2 * 60),
    Duration::from_secs(10 * 60),
    HOUR,
];

impl Failure {
    /// Reads a failure: `status` is the HTTP status, absent when the
    /// provider was not reached; `message` what it said.
    pub fn classify(status: Option<u16>, message: &str) -> Self {
        let message = message.to_ascii_lowercase();
        let has = |needles: &[&str]| needles.iter().any(|n| message.contains(n));
        let status = status.unwrap_or(0);
        if status == 402
            || has(&[
                "insufficient credit",
                "insufficient balance",
                "payment required",
            ])
        {
            Self::Payment
        } else if status == 401 || has(&["invalid api key", "api key not valid", "invalid_api_key"])
        {
            Self::Auth
        } else if status == 429
            || has(&[
                "rate limit",
                "too many requests",
                "resource_exhausted",
                "quota exceeded",
            ])
        {
            Self::RateLimited
        } else if status == 413
            || has(&[
                "context length",
                "context_length_exceeded",
                "maximum context",
                "request too large",
                "prompt is too long",
            ])
        {
            Self::TooLarge
        } else if status == 403 {
            Self::Forbidden
        } else if status == 404 || status == 410 {
            Self::ModelGone
        } else if matches!(status, 400 | 405 | 422) {
            Self::BadRequest
        } else {
            Self::Transient
        }
    }

    /// K3: whether it leaves aside every model of the key.
    pub fn key_wide(self) -> bool {
        matches!(self, Self::Auth | Self::Payment)
    }

    /// K4: whether the request itself was refused: neither key nor model
    /// is at fault.
    pub fn rejects_request(self) -> bool {
        matches!(self, Self::BadRequest | Self::TooLarge)
    }

    /// K3: how long to leave the key and model aside. `strikes` counts the
    /// rate limits in a row on the route, from 1; a stated `retry_after`
    /// lengthens it, never shortens it, up to a day.
    pub fn cooldown(self, strikes: usize, retry_after: Option<Duration>) -> Option<Duration> {
        let base = match self {
            Self::Auth => HOUR,
            Self::Payment | Self::Forbidden | Self::ModelGone => DAY,
            Self::RateLimited => {
                RATE_LIMIT_LADDER[strikes.saturating_sub(1).min(RATE_LIMIT_LADDER.len() - 1)]
            }
            Self::Transient => TRANSIENT,
            Self::TooLarge | Self::BadRequest => return None,
        };
        Some(retry_after.map_or(base, |r| r.max(base).min(DAY)))
    }

    /// Its stable code, kept with a cooldown: each client says it in its
    /// own words.
    pub fn code(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Payment => "payment",
            Self::Forbidden => "forbidden",
            Self::ModelGone => "model_gone",
            Self::RateLimited => "rate_limited",
            Self::TooLarge => "too_large",
            Self::BadRequest => "bad_request",
            Self::Transient => "transient",
        }
    }

    /// Every failure, to read a code back.
    pub const ALL: [Self; 8] = [
        Self::Auth,
        Self::Payment,
        Self::Forbidden,
        Self::ModelGone,
        Self::RateLimited,
        Self::TooLarge,
        Self::BadRequest,
        Self::Transient,
    ];

    /// Reads a code back.
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.code() == code)
    }
}

/// A key, or one of its models, left aside until an instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cooldown {
    /// The provider.
    pub provider: String,
    /// The model; `None` for every model of the key.
    pub model: Option<String>,
    /// The key.
    pub key: crate::domain::keys::KeyId,
    /// Until when.
    pub until: Timestamp,
    /// Why: a [`Failure::code`].
    pub reason: String,
}

impl Cooldown {
    /// Whether it keeps `model` of its key aside at `now`.
    pub fn holds(&self, model: &str, now: Timestamp) -> bool {
        now < self.until && self.model.as_deref().is_none_or(|m| m == model)
    }
}

/// `Retry-After`, in seconds (the HTTP date form is read by the caller).
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    value.trim().parse::<f64>().ok().and_then(seconds)
}

fn seconds(secs: f64) -> Option<Duration> {
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs.min(DAY.as_secs_f64())))
}

/// A back-off stated in an error's body: a `retryDelay` or `retry_after`
/// field (Gemini says "17s"), or words such as "try again in 1m26s".
pub fn stated_retry(body: &str) -> Option<Duration> {
    fn field(node: &Value, depth: u8) -> Option<Duration> {
        if depth > 6 {
            return None;
        }
        match node {
            Value::Array(items) => items.iter().find_map(|v| field(v, depth + 1)),
            Value::Object(map) => map.iter().find_map(|(k, v)| {
                let k = k.to_ascii_lowercase().replace(['_', '-'], "");
                let delay = matches!(
                    k.as_str(),
                    "retrydelay" | "retryafter" | "retryafterseconds"
                )
                .then(|| match v {
                    Value::Number(n) => n.as_f64().and_then(seconds),
                    Value::String(s) => s
                        .trim()
                        .trim_end_matches('s')
                        .parse()
                        .ok()
                        .and_then(seconds),
                    _ => None,
                })
                .flatten();
                delay.or_else(|| field(v, depth + 1))
            }),
            _ => None,
        }
    }
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| field(&v, 0))
        .or_else(|| prose_retry(body))
}

fn prose_retry(text: &str) -> Option<Duration> {
    let text = text.to_ascii_lowercase();
    let mut rest = [
        "try again in ",
        "retry in ",
        "retry after ",
        "try again after ",
    ]
    .iter()
    .find_map(|p| text.find(p).map(|i| &text[i + p.len()..]))?;
    let mut total = None;
    loop {
        rest = rest.trim_start();
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let Ok(amount) = rest[..digits].trim_end_matches('.').parse::<f64>() else {
            break;
        };
        rest = rest[digits..].trim_start();
        let letters = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let unit = match &rest[..letters] {
            "ms" => 0.001,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hour" | "hours" => 3600.0,
            _ => break,
        };
        total = Some(total.unwrap_or(0.0) + amount * unit);
        rest = &rest[letters..];
    }
    total.and_then(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn k3_a_failure_is_read_from_its_status_and_words() {
        let of = |status, message| Failure::classify(Some(status), message);
        assert_eq!(of(429, "slow down"), Failure::RateLimited);
        assert_eq!(of(400, "API key not valid"), Failure::Auth);
        assert_eq!(of(400, "context_length_exceeded"), Failure::TooLarge);
        assert_eq!(of(422, "extra field"), Failure::BadRequest);
        assert_eq!(of(403, "nope"), Failure::Forbidden);
        assert_eq!(of(410, "gone"), Failure::ModelGone);
        assert_eq!(of(402, ""), Failure::Payment);
        assert_eq!(of(502, "bad gateway"), Failure::Transient);
        assert_eq!(Failure::classify(None, "timeout"), Failure::Transient);
    }

    #[test]
    fn k3_how_long_a_key_is_left_aside() {
        assert_eq!(Failure::Auth.cooldown(1, None), Some(HOUR));
        assert_eq!(Failure::Payment.cooldown(1, None), Some(DAY));
        assert_eq!(Failure::ModelGone.cooldown(1, None), Some(DAY));
        assert_eq!(Failure::Transient.cooldown(1, None), Some(TRANSIENT));
        assert!(Failure::Auth.key_wide() && Failure::Payment.key_wide());
        assert!(!Failure::RateLimited.key_wide());
    }

    #[test]
    fn k3_rate_limits_in_a_row_leave_aside_longer_and_retry_after_only_lengthens() {
        let f = Failure::RateLimited;
        let ladder: Vec<_> = (1..=5).map(|s| f.cooldown(s, None)).collect();
        assert_eq!(
            ladder,
            [
                Some(TRANSIENT),
                Some(Duration::from_secs(120)),
                Some(Duration::from_secs(600)),
                Some(HOUR),
                Some(HOUR)
            ]
        );
        assert_eq!(f.cooldown(1, Some(HOUR * 2)), Some(HOUR * 2));
        assert_eq!(f.cooldown(1, Some(Duration::from_secs(1))), Some(TRANSIENT));
        assert_eq!(f.cooldown(1, Some(DAY * 3)), Some(DAY));
    }

    #[test]
    fn k4_a_refused_request_leaves_nothing_aside() {
        assert!(Failure::BadRequest.rejects_request());
        assert!(Failure::TooLarge.rejects_request());
        assert_eq!(Failure::BadRequest.cooldown(1, None), None);
        assert_eq!(Failure::TooLarge.cooldown(1, None), None);
    }

    #[test]
    fn a_stated_back_off_is_read() {
        let secs = |body: &str| stated_retry(body).map(|d| d.as_secs_f64());
        assert_eq!(
            secs(r#"{"error": {"details": [{"retryDelay": "17s"}]}}"#),
            Some(17.0)
        );
        assert_eq!(
            secs(r#"{"error": {"message": "Please try again in 1m26s."}}"#),
            Some(86.0)
        );
        assert_eq!(secs("retry after 30 seconds"), Some(30.0));
        assert_eq!(secs(r#"{"error": {"message": "model 3 failed"}}"#), None);
        assert_eq!(parse_retry_after("1.5"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_retry_after("99999999999"), Some(DAY));
    }

    #[test]
    fn a_failure_is_kept_by_a_stable_code() {
        for failure in Failure::ALL {
            assert_eq!(Failure::parse(failure.code()), Some(failure));
        }
        assert_eq!(Failure::Payment.code(), "payment");
        assert_eq!(Failure::parse("crédit épuisé"), None);
    }

    #[test]
    fn a_cooldown_holds_its_model_or_the_whole_key_until_its_end() {
        let key = crate::domain::keys::Secret::new("k").expect("a key").id();
        let at = |s| Timestamp::from_second(s).expect("instant");
        let model = Cooldown {
            provider: "groq".into(),
            model: Some("m1".into()),
            key: key.clone(),
            until: at(100),
            reason: "quota atteint".into(),
        };
        assert!(model.holds("m1", at(99)));
        assert!(!model.holds("m2", at(99)));
        assert!(!model.holds("m1", at(100)));
        let whole = Cooldown {
            model: None,
            ..model
        };
        assert!(whole.holds("m2", at(99)));
    }
}
