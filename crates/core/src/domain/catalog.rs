//! What the catalogue says of a provider and its models: where it answers,
//! how its key is written, what its requests need, whether it is free or
//! paid, and the free quotas of each key.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::domain::quota::Limits;

/// How a provider's key test learns whether a key works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSpec {
    /// Its id: `groq`, `mistral`…
    pub id: String,
    /// Its name for people.
    pub name: String,
    /// Its Chat Completions base; may hold `{account}` (see `compound_key`).
    pub base_url: String,
    /// Headers it wants; values may hold `{account}`.
    pub headers: BTreeMap<String, String>,
    /// How long a request may take, in seconds.
    pub timeout_secs: u64,
    /// The key is written `account:token`.
    pub compound_key: bool,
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

impl ProviderSpec {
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSpec {
    /// Its provider's id.
    pub provider: String,
    /// Its id at the provider.
    pub id: String,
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
}

/// The providers and the models they serve.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    /// The providers, in the catalogue's order.
    pub providers: Vec<ProviderSpec>,
    /// Their chat models.
    pub models: Vec<ModelSpec>,
}

impl Catalog {
    /// `self` with `other`'s providers and models added; a provider of
    /// `other` with the same id replaces this one's, models included.
    pub fn merged(mut self, other: Catalog) -> Self {
        for provider in other.providers {
            self.models.retain(|m| m.provider != provider.id);
            match self.providers.iter_mut().find(|p| p.id == provider.id) {
                Some(kept) => *kept = provider,
                None => self.providers.push(provider),
            }
        }
        self.models.extend(other.models);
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
            headers: BTreeMap::new(),
            timeout_secs: 60,
            compound_key,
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

    #[test]
    fn a_catalogue_merged_takes_the_other_providers_over() {
        let model = |provider: &str, id: &str| ModelSpec {
            provider: provider.into(),
            id: id.into(),
            intelligence: 1,
            speed: 1,
            limits: Limits::default(),
            context: None,
            tools: true,
            vision: false,
        };
        let free = Catalog {
            providers: vec![spec(false)],
            models: vec![model("cloudflare", "free-one")],
        };
        let mut paid = spec(false);
        paid.billing = Billing::Paid { credits_url: None };
        paid.tiers = [("medium".to_owned(), "paid-medium".to_owned())].into();
        let merged = free.merged(Catalog {
            providers: vec![paid],
            models: Vec::new(),
        });
        assert_eq!(merged.providers.len(), 1);
        assert!(merged.providers[0].billing.is_paid());
        assert_eq!(merged.providers[0].model("medium"), Some("paid-medium"));
        assert_eq!(merged.models_of("cloudflare").count(), 0);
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
