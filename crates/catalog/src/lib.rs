//! # tierswitch-catalog
//!
//! The reference catalogue, compiled in: the free tiers of many providers,
//! read from tiersurf's catalogue (`data/providers.toml`, `data/models.toml`,
//! MIT, itself transcribed from freellmapi, MIT), and the paid providers
//! (`data/paid.toml`), each with its model for every tier.
//!
//! Of the free ones, only the providers that speak OpenAI's Chat
//! Completions, need a key and stream are kept; the fields tierswitch does
//! not use are ignored. A [`Catalog`] is plain data: a project may build its
//! own, or add to this one with [`Catalog::merged`].

use std::collections::BTreeMap;

use serde::Deserialize;
use tierswitch_core::domain::catalog::{
    Billing, Catalog, KeyCheck, ModelSpec, ProviderSpec, Quirks,
};
use tierswitch_core::domain::quota::Limits;

const PROVIDERS: &str = include_str!("../data/providers.toml");
const MODELS: &str = include_str!("../data/models.toml");
const PAID: &str = include_str!("../data/paid.toml");

/// The catalogue compiled in: the free providers and the paid ones; a paid
/// one replaces a free one of the same id.
pub fn builtin() -> Result<Catalog, String> {
    Ok(free()?.merged(paid()?))
}

/// The free providers compiled in.
pub fn free() -> Result<Catalog, String> {
    parse(PROVIDERS, MODELS)
}

/// The paid providers compiled in.
pub fn paid() -> Result<Catalog, String> {
    parse_paid(PAID)
}

/// Paid providers written as `data/paid.toml` is.
pub fn parse_paid(text: &str) -> Result<Catalog, String> {
    let file: PaidFile = toml::from_str(text).map_err(|e| format!("paid providers: {e}"))?;
    Ok(Catalog {
        providers: file.provider.into_iter().map(Paid::into_spec).collect(),
        models: Vec::new(),
    })
}

#[derive(Deserialize)]
struct PaidFile {
    #[serde(default)]
    provider: Vec<Paid>,
}

#[derive(Deserialize)]
struct Paid {
    id: String,
    name: String,
    base_url: String,
    #[serde(default)]
    credits_url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default = "default_timeout")]
    timeout_secs: u64,
    #[serde(default)]
    compound_key: bool,
    #[serde(default)]
    tiers: BTreeMap<String, String>,
    #[serde(default)]
    extra_body: serde_json::Value,
}

impl Paid {
    fn into_spec(self) -> ProviderSpec {
        ProviderSpec {
            id: self.id,
            name: self.name,
            base_url: self.base_url.trim_end_matches('/').to_owned(),
            headers: self.headers,
            timeout_secs: self.timeout_secs,
            compound_key: self.compound_key,
            key_check: KeyCheck::Ping,
            validate_url: None,
            validate_fallback_url: None,
            quirks: Quirks::default(),
            account: Limits::default(),
            billing: Billing::Paid {
                credits_url: self.credits_url,
            },
            tiers: self.tiers,
            extra_body: self.extra_body,
        }
    }
}

/// A catalogue from tiersurf's two files.
pub fn parse(providers: &str, models: &str) -> Result<Catalog, String> {
    let providers: ProvidersFile =
        toml::from_str(providers).map_err(|e| format!("catalogue providers: {e}"))?;
    let models: ModelsFile =
        toml::from_str(models).map_err(|e| format!("catalogue models: {e}"))?;
    let providers: Vec<ProviderSpec> = providers
        .provider
        .into_iter()
        .filter(Provider::kept)
        .map(Provider::into_spec)
        .collect();
    let models = models
        .model
        .into_iter()
        .filter(|m| m.enabled && providers.iter().any(|p| p.id == m.provider))
        .map(Model::into_spec)
        .collect();
    Ok(Catalog { providers, models })
}

#[derive(Deserialize)]
struct ProvidersFile {
    #[serde(default)]
    provider: Vec<Provider>,
}

#[derive(Deserialize)]
struct ModelsFile {
    #[serde(default)]
    model: Vec<Model>,
}

#[derive(Deserialize)]
struct Provider {
    id: String,
    name: String,
    #[serde(default)]
    kind: Option<String>,
    base_url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default = "default_timeout")]
    timeout_secs: u64,
    #[serde(default)]
    keyless: bool,
    #[serde(default)]
    billed: bool,
    #[serde(default)]
    compound_key: bool,
    #[serde(default)]
    key_check: Option<String>,
    #[serde(default)]
    validate_url: Option<String>,
    #[serde(default)]
    validate_fallback_url: Option<String>,
    #[serde(default)]
    drop_params: Vec<String>,
    #[serde(default)]
    strict_messages: bool,
    #[serde(default)]
    flatten_content: bool,
    #[serde(default)]
    strip_schema_keys: bool,
    #[serde(default)]
    thought_signatures: bool,
    #[serde(default)]
    force_single_tool_call: bool,
    #[serde(default)]
    max_completion_tokens: bool,
    #[serde(default)]
    max_output_tokens: Option<u64>,
    #[serde(default)]
    min_output_tokens: Option<u64>,
    #[serde(default)]
    stop_array: bool,
    #[serde(default)]
    safety_identifier: bool,
    #[serde(default)]
    no_stream: bool,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    rpm: Option<u64>,
    #[serde(default)]
    rpd: Option<u64>,
    #[serde(default)]
    tpd: Option<u64>,
}

fn default_timeout() -> u64 {
    60
}

impl Provider {
    /// Chat Completions, with a key, streaming, free.
    fn kept(&self) -> bool {
        self.kind.as_deref().is_none_or(|k| k == "openai")
            && !self.keyless
            && !self.billed
            && !self.no_stream
            && !self.background
    }

    fn into_spec(self) -> ProviderSpec {
        ProviderSpec {
            key_check: match self.key_check.as_deref() {
                Some("unauthorized") => KeyCheck::Unauthorized,
                Some("post") => KeyCheck::Post,
                Some("skip") => KeyCheck::Skip,
                _ => KeyCheck::List,
            },
            quirks: Quirks {
                drop_params: self.drop_params,
                strict_messages: self.strict_messages,
                flatten_content: self.flatten_content,
                strip_schema_keys: self.strip_schema_keys,
                thought_signatures: self.thought_signatures,
                force_single_tool_call: self.force_single_tool_call,
                max_completion_tokens: self.max_completion_tokens,
                max_output_tokens: self.max_output_tokens,
                min_output_tokens: self.min_output_tokens,
                stop_array: self.stop_array,
                safety_identifier: self.safety_identifier,
            },
            account: Limits {
                rpm: self.rpm,
                rpd: self.rpd,
                tpm: None,
                tpd: self.tpd,
            },
            id: self.id,
            name: self.name,
            base_url: self.base_url.trim_end_matches('/').to_owned(),
            headers: self.headers,
            timeout_secs: self.timeout_secs,
            compound_key: self.compound_key,
            validate_url: self.validate_url,
            validate_fallback_url: self.validate_fallback_url,
            billing: Billing::Free,
            tiers: BTreeMap::new(),
            extra_body: serde_json::Value::Null,
        }
    }
}

#[derive(Deserialize)]
struct Model {
    provider: String,
    id: String,
    #[serde(default = "default_rank")]
    intelligence: u32,
    #[serde(default = "default_rank")]
    speed: u32,
    #[serde(default)]
    rpm: Option<u64>,
    #[serde(default)]
    rpd: Option<u64>,
    #[serde(default)]
    tpm: Option<u64>,
    #[serde(default)]
    tpd: Option<u64>,
    #[serde(default)]
    context: Option<u64>,
    #[serde(default)]
    tools: bool,
    #[serde(default)]
    vision: bool,
    #[serde(default = "yes")]
    enabled: bool,
}

fn default_rank() -> u32 {
    50
}

fn yes() -> bool {
    true
}

impl Model {
    fn into_spec(self) -> ModelSpec {
        ModelSpec {
            provider: self.provider,
            id: self.id,
            intelligence: self.intelligence,
            speed: self.speed,
            limits: Limits {
                rpm: self.rpm,
                rpd: self.rpd,
                tpm: self.tpm,
                tpd: self.tpd,
            },
            context: self.context,
            tools: self.tools,
            vision: self.vision,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builtin_catalogue_reads() {
        let catalog = free().expect("catalogue");
        assert!(catalog.providers.len() > 50, "{}", catalog.providers.len());
        let groq = catalog.provider("groq").expect("groq");
        assert_eq!(groq.base_url, "https://api.groq.com/openai/v1");
        assert!(groq.quirks.strict_messages);
        assert!(catalog.models_of("groq").any(|m| m.tools));
        let cloudflare = catalog.provider("cloudflare").expect("cloudflare");
        assert!(cloudflare.compound_key);
        let google = catalog.provider("google").expect("google");
        assert!(google.quirks.thought_signatures);
    }

    #[test]
    fn only_free_streaming_chat_completions_with_a_key_are_kept() {
        let catalog = free().expect("catalogue");
        for gone in [
            "puter", "sail", "aclide", "aihorde", "ovh", "requesty", "eden",
        ] {
            assert!(catalog.provider(gone).is_none(), "{gone}");
        }
        assert!(
            catalog
                .models
                .iter()
                .all(|m| catalog.provider(&m.provider).is_some())
        );
    }

    #[test]
    fn paid_providers_name_a_model_for_each_tier_and_win_over_free_ones() {
        let paid = paid().expect("paid");
        let names: Vec<&str> = paid.providers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(names, ["mistral", "openrouter", "requesty", "kilo", "eden"]);
        let mistral = paid.provider("mistral").expect("mistral");
        assert!(mistral.billing.is_paid());
        assert_eq!(mistral.key_check, KeyCheck::Ping);
        assert_eq!(mistral.model("embed"), Some("mistral-embed"));
        assert_eq!(mistral.model("medium"), Some("mistral-medium-latest"));
        assert_eq!(mistral.extra_body, serde_json::Value::Null);
        let openrouter = paid.provider("openrouter").expect("openrouter");
        assert_eq!(openrouter.extra_body["provider"]["data_collection"], "deny");
        assert_eq!(
            openrouter.extra_body["provider"]["require_parameters"],
            true
        );
        assert_eq!(
            paid.provider("requesty").and_then(|p| p.model("embed")),
            None
        );
        let all = builtin().expect("catalogue");
        for id in names {
            assert!(all.provider(id).expect("kept").billing.is_paid(), "{id}");
            assert_eq!(all.models_of(id).count(), 0, "{id}");
        }
        assert!(!all.provider("groq").expect("groq").billing.is_paid());
    }

    #[test]
    fn unknown_fields_are_ignored_and_defaults_apply() {
        let catalog = parse(
            r#"
            [[provider]]
            id = "p"
            name = "P"
            base_url = "https://p.example/v1/"
            adopt = ""
            embed_style = "openai"
            "#,
            r#"
            [[model]]
            provider = "p"
            id = "m"
            tools = true
            [[model]]
            provider = "p"
            id = "off"
            enabled = false
            [[embedding]]
            provider = "p"
            id = "e"
            family = "f"
            "#,
        )
        .expect("catalogue");
        assert_eq!(catalog.providers[0].base_url, "https://p.example/v1");
        assert_eq!(catalog.providers[0].timeout_secs, 60);
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].intelligence, 50);
    }
}
