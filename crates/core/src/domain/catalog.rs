//! What the catalogue says of a provider and its models: how it is spoken
//! to, where it answers, how its key is written, what its requests need,
//! whether it is free or paid, the free quotas of each key, and its
//! embedding models.
//!
//! Every type here is (de)serialized with serde, fields defaulted, so that a
//! catalogue can be kept in a store and edited.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::quota::Limits;

/// How a provider is spoken to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// OpenAI Chat Completions.
    #[default]
    OpenAi,
    /// OpenAI Responses only.
    Responses,
    /// Puter's `drivers/call` RPC.
    Puter,
}

impl Kind {
    /// Its name in the catalogue: `openai`, `responses`, `puter`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Responses => "responses",
            Self::Puter => "puter",
        }
    }

    /// Reads a kind's name.
    pub fn parse(raw: &str) -> Option<Self> {
        [Self::OpenAi, Self::Responses, Self::Puter]
            .into_iter()
            .find(|k| k.as_str() == raw)
    }
}

/// How a provider's embeddings API is spoken to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmbedStyle {
    /// OpenAI's `/embeddings`.
    #[default]
    OpenAi,
    /// Cohere's.
    Cohere,
    /// Hugging Face's.
    Huggingface,
    /// FreeAI's.
    Freeai,
    /// Roboflow's.
    Roboflow,
}

/// How a provider makes embeddings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedApi {
    /// Its shape.
    pub style: EmbedStyle,
    /// The full URL when not `<base_url>/embeddings`; may hold `{model}`
    /// and `{account}`.
    pub url: Option<String>,
    /// Extra string fields of an embeddings request.
    pub params: BTreeMap<String, String>,
}

/// How a provider's key test learns whether a key works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyCheck {
    /// A GET on `validate_url`, or the model list: any success is a good key.
    #[default]
    List,
    /// The same request, but only a 401 means a bad key.
    Unauthorized,
    /// A useless chat request: 401 and 403 mean a bad key.
    Post,
    /// Nothing free can tell: the key is not probed.
    Skip,
    /// One token of its smallest tier's model: for a paid provider, whose
    /// model list may answer without a valid key.
    Ping,
}

/// Whether a provider's keys cost money.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Billing {
    /// Free tiers, counted against each key's quotas.
    #[default]
    Free,
    /// Paid per use; out of credit, it answers 402 and is left aside a day.
    Paid {
        /// Where its credit is added, when known.
        credits_url: Option<String>,
    },
}

impl Billing {
    /// Whether it is paid.
    pub fn is_paid(&self) -> bool {
        matches!(self, Self::Paid { .. })
    }
}

/// The changes a provider's API needs on a Chat Completions request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Quirks {
    /// Request fields it refuses.
    pub drop_params: Vec<String>,
    /// It refuses message fields beyond the standard ones.
    pub strict_messages: bool,
    /// A message's content must be a string unless it holds images.
    pub flatten_content: bool,
    /// Tool schemas may not carry `$schema` nor `additionalProperties`.
    pub strip_schema_keys: bool,
    /// Gemini wants a thought signature on replayed tool calls.
    pub thought_signatures: bool,
    /// One tool call per answer.
    pub force_single_tool_call: bool,
    /// `max_completion_tokens` in place of `max_tokens`.
    pub max_completion_tokens: bool,
    /// The most output tokens it takes.
    pub max_output_tokens: Option<u64>,
    /// The fewest output tokens it takes.
    pub min_output_tokens: Option<u64>,
    /// `stop` must be an array.
    pub stop_array: bool,
    /// It wants a stable pseudonymous `safety_identifier`.
    pub safety_identifier: bool,
}

/// A provider of the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderSpec {
    /// Its id: `groq`, `mistral`…
    pub id: String,
    /// Its name for people.
    pub name: String,
    /// How it is spoken to.
    pub kind: Kind,
    /// Its API base; may hold `{account}` (see `compound_key`).
    pub base_url: String,
    /// Headers it wants; values may hold `{account}`.
    pub headers: BTreeMap<String, String>,
    /// How long a request may take, in seconds.
    pub timeout_secs: u64,
    /// Usable without a key.
    pub keyless: bool,
    /// The bearer sent when it is used without a key.
    pub anonymous_key: Option<String>,
    /// Its model list is trusted: models no longer in it are dropped, and
    /// new ones whose id ends with this are tried and adopted (`""`: all).
    pub adopt: Option<String>,
    /// The key is written `account:token`.
    pub compound_key: bool,
    /// Whether it streams its answers.
    pub streams: bool,
    /// For `responses`: a background job, polled.
    pub background: bool,
    /// How it makes embeddings.
    pub embeddings: EmbedApi,
    /// How its key is tested.
    pub key_check: KeyCheck,
    /// Where its key is tested, when not the model list.
    pub validate_url: Option<String>,
    /// Tried when `validate_url` refuses the key.
    pub validate_fallback_url: Option<String>,
    /// What its requests need.
    pub quirks: Quirks,
    /// The caps of a key over all its models.
    pub account: Limits,
    /// Free or paid.
    pub billing: Billing,
    /// Its model for each tier it fills (`small`, `medium`…). Empty: its
    /// models come from the catalogue and are chosen per request.
    pub tiers: BTreeMap<String, String>,
    /// Fields added to every request body (OpenRouter's `provider`…).
    pub extra_body: Value,
}

impl Default for ProviderSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: Kind::OpenAi,
            base_url: String::new(),
            headers: BTreeMap::new(),
            timeout_secs: 60,
            keyless: false,
            anonymous_key: None,
            adopt: None,
            compound_key: false,
            streams: true,
            background: false,
            embeddings: EmbedApi::default(),
            key_check: KeyCheck::List,
            validate_url: None,
            validate_fallback_url: None,
            quirks: Quirks::default(),
            account: Limits::default(),
            billing: Billing::Free,
            tiers: BTreeMap::new(),
            extra_body: Value::Null,
        }
    }
}

impl ProviderSpec {
    /// Whether a switch can route chat to it: Chat Completions, streamed,
    /// answered at once.
    pub fn routable(&self) -> bool {
        self.kind == Kind::OpenAi && self.streams && !self.background
    }

    /// Its model for `tier`, when it names one.
    pub fn model(&self, tier: &str) -> Option<&str> {
        self.tiers.get(tier).map(String::as_str)
    }

    /// The `account` part and the token of `key`: `("", key)` unless the
    /// key is compound; `None` when a compound key is not `account:token`.
    pub fn credentials<'a>(&self, key: &'a str) -> Option<(&'a str, &'a str)> {
        if !self.compound_key {
            return Some(("", key));
        }
        key.split_once(':').filter(|(account, token)| {
            !token.is_empty()
                && !account.is_empty()
                && account
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        })
    }
}

/// A chat model of the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelSpec {
    /// Its provider's id.
    pub provider: String,
    /// Its id at the provider.
    pub id: String,
    /// Its name for people, when the catalogue gives one.
    pub name: Option<String>,
    /// Rank, lower is smarter.
    pub intelligence: u32,
    /// Rank, lower is faster.
    pub speed: u32,
    /// The free quotas of one key on this model.
    pub limits: Limits,
    /// Its context, in tokens, when known.
    pub context: Option<u64>,
    /// Whether it calls tools.
    pub tools: bool,
    /// Whether it sees images.
    pub vision: bool,
    /// Whether it may be used.
    pub enabled: bool,
}

impl Default for ModelSpec {
    fn default() -> Self {
        Self {
            provider: String::new(),
            id: String::new(),
            name: None,
            intelligence: 50,
            speed: 50,
            limits: Limits::default(),
            context: None,
            tools: false,
            vision: false,
            enabled: true,
        }
    }
}

/// An embedding model of the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingSpec {
    /// Its provider's id.
    pub provider: String,
    /// Its id at the provider.
    pub id: String,
    /// Same family, same vector space: one stands in for another.
    pub family: String,
    /// Its vectors' size, when known.
    pub dimensions: Option<u32>,
    /// The free quotas of one key on this model.
    pub limits: Limits,
    /// Whether it may be used.
    pub enabled: bool,
}

impl Default for EmbeddingSpec {
    fn default() -> Self {
        Self {
            provider: String::new(),
            id: String::new(),
            family: String::new(),
            dimensions: None,
            limits: Limits::default(),
            enabled: true,
        }
    }
}

/// The providers, the models they serve, and their embedding models.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Catalog {
    /// The providers, in the catalogue's order.
    pub providers: Vec<ProviderSpec>,
    /// Their chat models.
    pub models: Vec<ModelSpec>,
    /// Their embedding models.
    pub embeddings: Vec<EmbeddingSpec>,
}

impl Catalog {
    /// `self` with `other`'s providers and models added; a provider of
    /// `other` with the same id replaces this one's, models included.
    pub fn merged(mut self, other: Catalog) -> Self {
        for provider in other.providers {
            self.models.retain(|m| m.provider != provider.id);
            self.embeddings.retain(|m| m.provider != provider.id);
            match self.providers.iter_mut().find(|p| p.id == provider.id) {
                Some(kept) => *kept = provider,
                None => self.providers.push(provider),
            }
        }
        self.models.extend(other.models);
        self.embeddings.extend(other.embeddings);
        self
    }

    /// `self` with `entries` laid over it, one entry at a time: a provider
    /// replaces this one's of the same id and keeps its models, a model or
    /// an embedding model replaces this one's of the same provider and id;
    /// new ones are added, in the order given. How a project's own entries
    /// (a [`CatalogStore`]) correct the compiled-in catalogue.
    ///
    /// [`CatalogStore`]: crate::application::CatalogStore
    pub fn overlaid(mut self, entries: Catalog) -> Self {
        for provider in entries.providers {
            match self.providers.iter_mut().find(|p| p.id == provider.id) {
                Some(kept) => *kept = provider,
                None => self.providers.push(provider),
            }
        }
        for model in entries.models {
            match self
                .models
                .iter_mut()
                .find(|m| m.provider == model.provider && m.id == model.id)
            {
                Some(kept) => *kept = model,
                None => self.models.push(model),
            }
        }
        for embedding in entries.embeddings {
            match self
                .embeddings
                .iter_mut()
                .find(|m| m.provider == embedding.provider && m.id == embedding.id)
            {
                Some(kept) => *kept = embedding,
                None => self.embeddings.push(embedding),
            }
        }
        self
    }

    /// Only what a switch can route chat to: routable providers, and their
    /// enabled models.
    pub fn routable(mut self) -> Self {
        self.providers.retain(ProviderSpec::routable);
        let ids: Vec<String> = self.providers.iter().map(|p| p.id.clone()).collect();
        self.models
            .retain(|m| m.enabled && ids.iter().any(|id| id == &m.provider));
        self
    }

    /// The provider `id`.
    pub fn provider(&self, id: &str) -> Option<&ProviderSpec> {
        self.providers.iter().find(|p| p.id == id)
    }

    /// The models of `provider`.
    pub fn models_of<'a>(&'a self, provider: &'a str) -> impl Iterator<Item = &'a ModelSpec> {
        self.models.iter().filter(move |m| m.provider == provider)
    }

    /// The model `id` of `provider`.
    pub fn model(&self, provider: &str, id: &str) -> Option<&ModelSpec> {
        self.models
            .iter()
            .find(|m| m.provider == provider && m.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(compound_key: bool) -> ProviderSpec {
        ProviderSpec {
            id: "cloudflare".into(),
            name: "Cloudflare".into(),
            base_url: "https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1".into(),
            compound_key,
            ..ProviderSpec::default()
        }
    }

    #[test]
    fn a_catalogue_merged_takes_the_other_providers_over() {
        let model = |provider: &str, id: &str| ModelSpec {
            provider: provider.into(),
            id: id.into(),
            intelligence: 1,
            speed: 1,
            tools: true,
            ..ModelSpec::default()
        };
        let free = Catalog {
            providers: vec![spec(false)],
            models: vec![model("cloudflare", "free-one")],
            embeddings: vec![EmbeddingSpec {
                provider: "cloudflare".into(),
                id: "bge".into(),
                family: "bge".into(),
                ..EmbeddingSpec::default()
            }],
        };
        let mut paid = spec(false);
        paid.billing = Billing::Paid { credits_url: None };
        paid.tiers = [("medium".to_owned(), "paid-medium".to_owned())].into();
        let merged = free.merged(Catalog {
            providers: vec![paid],
            ..Catalog::default()
        });
        assert_eq!(merged.providers.len(), 1);
        assert!(merged.providers[0].billing.is_paid());
        assert_eq!(merged.providers[0].model("medium"), Some("paid-medium"));
        assert_eq!(merged.models_of("cloudflare").count(), 0);
        assert!(merged.embeddings.is_empty(), "its embeddings went with it");
    }

    #[test]
    fn entries_laid_over_replace_one_at_a_time() {
        let model = |id: &str, speed| ModelSpec {
            provider: "cloudflare".into(),
            id: id.into(),
            speed,
            ..ModelSpec::default()
        };
        let base = Catalog {
            providers: vec![spec(false)],
            models: vec![model("a", 1), model("b", 1)],
            ..Catalog::default()
        };
        let mut renamed = spec(false);
        renamed.name = "Workers AI".into();
        let mut other = spec(false);
        other.id = "mine".into();
        let laid = base.overlaid(Catalog {
            providers: vec![renamed, other],
            models: vec![model("b", 9), model("c", 2)],
            ..Catalog::default()
        });
        let ids: Vec<&str> = laid.providers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["cloudflare", "mine"]);
        assert_eq!(laid.providers[0].name, "Workers AI");
        let models: Vec<(&str, u32)> = laid
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.speed))
            .collect();
        assert_eq!(
            models,
            [("a", 1), ("b", 9), ("c", 2)],
            "its models are kept"
        );
    }

    #[test]
    fn only_routable_providers_and_enabled_models_are_routed() {
        let mut responses = spec(false);
        responses.id = "codex".into();
        responses.kind = Kind::Responses;
        let mut silent = spec(false);
        silent.id = "silent".into();
        silent.streams = false;
        let model = |provider: &str, id: &str, enabled| ModelSpec {
            provider: provider.into(),
            id: id.into(),
            enabled,
            ..ModelSpec::default()
        };
        let catalog = Catalog {
            providers: vec![spec(false), responses, silent],
            models: vec![
                model("cloudflare", "on", true),
                model("cloudflare", "off", false),
                model("codex", "gpt", true),
            ],
            ..Catalog::default()
        }
        .routable();
        let ids: Vec<&str> = catalog.providers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["cloudflare"]);
        let models: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(models, ["on"]);
    }

    #[test]
    fn a_catalogue_is_kept_as_json_and_read_back_whole() {
        let mut paid = spec(true);
        paid.billing = Billing::Paid {
            credits_url: Some("https://credits".into()),
        };
        paid.extra_body = serde_json::json!({"provider": {"data_collection": "deny"}});
        let catalog = Catalog {
            providers: vec![paid],
            ..Catalog::default()
        };
        let kept = serde_json::to_string(&catalog).expect("json");
        assert_eq!(
            serde_json::from_str::<Catalog>(&kept).expect("read"),
            catalog
        );
        let sparse: ProviderSpec =
            serde_json::from_str(r#"{"id": "p", "base_url": "https://p"}"#).expect("defaults");
        assert!(sparse.streams && sparse.timeout_secs == 60 && sparse.routable());
    }

    #[test]
    fn a_compound_key_is_written_account_colon_token() {
        assert_eq!(spec(true).credentials("acc-1:tok"), Some(("acc-1", "tok")));
        assert_eq!(spec(true).credentials("tok"), None);
        assert_eq!(spec(true).credentials("acc 1:tok"), None);
        assert_eq!(spec(true).credentials("acc:"), None);
        assert_eq!(spec(false).credentials("a:b"), Some(("", "a:b")));
    }
}
