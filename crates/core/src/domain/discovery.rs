//! What asking the providers teaches about their models (a probe's
//! findings), and how it corrects what the catalogue says. From tiersurf.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::domain::catalog::{Catalog, ModelSpec};

/// A bad verdict is forgotten after this long, so that the model gets
/// another go.
pub const MEMORY: jiff::SignedDuration = jiff::SignedDuration::from_hours(7 * 24);
/// Ranks of a model nobody ranked: behind the known good ones.
const UNRANKED_INTELLIGENCE: u32 = 150;
const UNRANKED_SPEED: u32 = 50;

/// What a trial of a model found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    /// It answered a trial.
    Works {
        /// Whether it called a tool.
        tools: bool,
        /// Whether it saw an image.
        vision: bool,
    },
    /// Listed, but does not hold a conversation.
    Unfit,
    /// The provider no longer serves it.
    Gone,
}

/// One model's verdict, and when it was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// The provider.
    pub provider: String,
    /// The model.
    pub model: String,
    /// What was found.
    pub verdict: Verdict,
    /// When.
    pub checked_at: Timestamp,
}

impl Finding {
    /// Whether it still holds at `now`: a model that works stays so; a bad
    /// verdict is forgotten after [`MEMORY`].
    pub fn is_current(&self, now: Timestamp) -> bool {
        matches!(self.verdict, Verdict::Works { .. }) || now < self.checked_at + MEMORY
    }
}

/// The catalogue as the `findings` correct it at `now`: a model found
/// unfit or gone is dropped, one found working takes what was found of its
/// tools and vision, and a working model the catalogue does not know is
/// added, ranked behind the known ones.
pub fn effective(mut catalog: Catalog, findings: &[Finding], now: Timestamp) -> Catalog {
    let current = |provider: &str, model: &str| {
        findings
            .iter()
            .find(|f| f.provider == provider && f.model == model && f.is_current(now))
            .map(|f| f.verdict)
    };
    catalog.models = catalog
        .models
        .into_iter()
        .filter_map(|m| match current(&m.provider, &m.id) {
            Some(Verdict::Unfit | Verdict::Gone) => None,
            Some(Verdict::Works { tools, vision }) => Some(ModelSpec { tools, vision, ..m }),
            None => Some(m),
        })
        .collect();
    for finding in findings {
        let Verdict::Works { tools, vision } = finding.verdict else {
            continue;
        };
        if catalog.provider(&finding.provider).is_none()
            || catalog.model(&finding.provider, &finding.model).is_some()
        {
            continue;
        }
        catalog.models.push(ModelSpec {
            provider: finding.provider.clone(),
            id: finding.model.clone(),
            intelligence: UNRANKED_INTELLIGENCE,
            speed: UNRANKED_SPEED,
            tools,
            vision,
            ..ModelSpec::default()
        });
    }
    catalog
}

/// Whether a model id is worth a trial: providers also list models that
/// transcribe, speak, embed or moderate.
pub fn may_converse(id: &str) -> bool {
    const OTHER_TRADES: [&str; 13] = [
        "whisper",
        "tts",
        "orpheus",
        "embed",
        "rerank",
        "guard",
        "safety",
        "detector",
        "pii",
        "clip",
        "translate",
        "decider",
        "calibration",
    ];
    let id = id.to_ascii_lowercase();
    !OTHER_TRADES.iter().any(|word| id.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::catalog::ProviderSpec;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).expect("instant")
    }

    fn model(id: &str) -> ModelSpec {
        ModelSpec {
            provider: "p".into(),
            id: id.into(),
            name: None,
            intelligence: 1,
            speed: 1,
            tools: true,
            ..ModelSpec::default()
        }
    }

    fn finding(id: &str, verdict: Verdict, checked_at: Timestamp) -> Finding {
        Finding {
            provider: "p".into(),
            model: id.into(),
            verdict,
            checked_at,
        }
    }

    #[test]
    fn findings_correct_the_catalogue() {
        let catalog = Catalog {
            providers: vec![ProviderSpec {
                id: "p".into(),
                ..ProviderSpec::default()
            }],
            models: vec![model("kept"), model("gone"), model("seen")],
            ..Catalog::default()
        };
        let works = Verdict::Works {
            tools: false,
            vision: true,
        };
        let findings = [
            finding("gone", Verdict::Gone, at(0)),
            finding("seen", works, at(0)),
            finding("new", works, at(0)),
            finding("useless", Verdict::Unfit, at(0)),
        ];
        let models = effective(catalog.clone(), &findings, at(1)).models;
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["kept", "seen", "new"]);
        assert!(models[1].vision && !models[1].tools);
        assert_eq!(models[2].intelligence, UNRANKED_INTELLIGENCE);
        let later = at(0) + MEMORY + jiff::SignedDuration::from_secs(1);
        assert_eq!(
            effective(catalog, &findings, later).models.len(),
            4,
            "a week later, the retired one gets another chance"
        );
    }

    #[test]
    fn other_trades_are_not_tried() {
        assert!(may_converse("moonshotai/kimi-k3.1-pro"));
        assert!(!may_converse("whisper-large-v3"));
        assert!(!may_converse("nvidia/nemotron-3.5-content-safety"));
    }

    #[test]
    fn a_finding_is_kept_as_json() {
        let found = finding(
            "m",
            Verdict::Works {
                tools: true,
                vision: false,
            },
            at(5),
        );
        let kept = serde_json::to_string(&found).expect("json");
        assert_eq!(serde_json::from_str::<Finding>(&kept).expect("read"), found);
    }
}
