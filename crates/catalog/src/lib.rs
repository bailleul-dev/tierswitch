//! # tierswitch-catalog
//!
//! The reference catalogue of language model providers, compiled in. These
//! files are the canonical ones; tiersurf and every other project read them
//! from here:
//!
//! - `data/providers.toml` and `data/models.toml`: the free tiers of many
//!   providers, their chat models and embedding models (MIT, first
//!   transcribed from freellmapi, MIT), whatever their protocol;
//! - `data/paid.toml`: the paid providers, each with its model for every
//!   tier.
//!
//! The whole catalogue is kept, providers a switch cannot route to
//! included (Responses, Puter, keyless, not streaming): a switch takes
//! [`Catalog::routable`]. A [`Catalog`] is plain data: a project may build
//! its own, lay its own entries over this one ([`Catalog::overlaid`], kept
//! in a [`CatalogStore`]) or add whole providers ([`Catalog::merged`]).
//!
//! [`CatalogStore`]: tierswitch_core::application::CatalogStore

use std::collections::BTreeMap;

use serde::Deserialize;
use tierswitch_core::domain::catalog::{
    Billing, Catalog, EmbedApi, EmbedStyle, EmbeddingSpec, KeyCheck, Kind, ModelSpec, ProviderSpec,
    Quirks,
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

/// The providers of `data/providers.toml`, as text: for a project that
/// reads the files itself.
pub const PROVIDERS_TOML: &str = PROVIDERS;
/// The models of `data/models.toml`, as text.
pub const MODELS_TOML: &str = MODELS;
/// The paid providers of `data/paid.toml`, as text.
pub const PAID_TOML: &str = PAID;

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
        ..Catalog::default()
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PaidFile {
    #[serde(default)]
    provider: Vec<Paid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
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
            billing: Billing::Paid {
                credits_url: self.credits_url,
            },
            tiers: self.tiers,
            extra_body: self.extra_body,
            ..ProviderSpec::default()
        }
    }
}

/// A catalogue from the two files `data/providers.toml` and
/// `data/models.toml` are written as; an unknown field is refused.
pub fn parse(providers: &str, models: &str) -> Result<Catalog, String> {
    let providers: ProvidersFile =
        toml::from_str(providers).map_err(|e| format!("catalogue providers: {e}"))?;
    let models: ModelsFile =
        toml::from_str(models).map_err(|e| format!("catalogue models: {e}"))?;
    Ok(Catalog {
        providers: providers
            .provider
            .into_iter()
            .map(Provider::into_spec)
            .collect(),
        models: models.model.into_iter().map(Model::into_spec).collect(),
        embeddings: models
            .embedding
            .into_iter()
            .map(Embedding::into_spec)
            .collect(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProvidersFile {
    #[serde(default)]
    provider: Vec<Provider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelsFile {
    #[serde(default)]
    model: Vec<Model>,
    #[serde(default)]
    embedding: Vec<Embedding>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    id: String,
    name: String,
    #[serde(default)]
    kind: Kind,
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
    adopt: Option<String>,
    #[serde(default)]
    anonymous_key: Option<String>,
    #[serde(default)]
    compound_key: bool,
    #[serde(default)]
    key_check: KeyCheck,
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
    embed_style: EmbedStyle,
    #[serde(default)]
    embed_url: Option<String>,
    #[serde(default)]
    embed_params: BTreeMap<String, String>,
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
    fn into_spec(self) -> ProviderSpec {
        ProviderSpec {
            id: self.id,
            name: self.name,
            kind: self.kind,
            base_url: self.base_url.trim_end_matches('/').to_owned(),
            headers: self.headers,
            timeout_secs: self.timeout_secs,
            keyless: self.keyless,
            anonymous_key: self.anonymous_key,
            adopt: self.adopt,
            compound_key: self.compound_key,
            streams: !self.no_stream,
            background: self.background,
            embeddings: EmbedApi {
                style: self.embed_style,
                url: self.embed_url,
                params: self.embed_params,
            },
            key_check: self.key_check,
            validate_url: self.validate_url,
            validate_fallback_url: self.validate_fallback_url,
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
            billing: if self.billed {
                Billing::Paid { credits_url: None }
            } else {
                Billing::Free
            },
            tiers: BTreeMap::new(),
            extra_body: serde_json::Value::Null,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    provider: String,
    id: String,
    #[serde(default)]
    name: Option<String>,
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
            name: self.name,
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
            enabled: self.enabled,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Embedding {
    provider: String,
    id: String,
    family: String,
    #[serde(default)]
    dimensions: Option<u32>,
    #[serde(default)]
    rpm: Option<u64>,
    #[serde(default)]
    rpd: Option<u64>,
    #[serde(default = "yes")]
    enabled: bool,
}

impl Embedding {
    fn into_spec(self) -> EmbeddingSpec {
        EmbeddingSpec {
            provider: self.provider,
            id: self.id,
            family: self.family,
            dimensions: self.dimensions,
            limits: Limits {
                rpm: self.rpm,
                rpd: self.rpd,
                ..Limits::default()
            },
            enabled: self.enabled,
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
    fn the_whole_catalogue_is_kept_and_a_switch_takes_what_it_can_route() {
        let catalog = free().expect("catalogue");
        let puter = catalog.provider("puter").expect("puter");
        assert_eq!(puter.kind, Kind::Puter);
        assert!(catalog.providers.iter().any(|p| p.keyless));
        assert!(catalog.providers.iter().any(|p| p.billing.is_paid()));
        assert!(catalog.providers.iter().any(|p| !p.streams));
        assert!(catalog.models.iter().any(|m| !m.enabled));
        assert!(catalog.embeddings.len() >= 5);
        assert!(
            catalog
                .models
                .iter()
                .chain(std::iter::empty())
                .all(|m| catalog.provider(&m.provider).is_some()),
            "every model has its provider"
        );
        assert!(
            catalog
                .embeddings
                .iter()
                .all(|m| catalog.provider(&m.provider).is_some()),
            "every embedding model has its provider"
        );
        let routable = catalog.clone().routable();
        assert!(routable.provider("puter").is_none());
        assert!(routable.provider("groq").is_some());
        assert!(routable.models.iter().all(|m| m.enabled));
        assert!(routable.providers.len() < catalog.providers.len());
    }

    #[test]
    fn the_canonical_files_are_given_as_text_too() {
        assert!(PROVIDERS_TOML.contains("[[provider]]"));
        assert!(MODELS_TOML.contains("[[embedding]]"));
        assert!(PAID_TOML.contains("[[provider]]"));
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
    fn an_unknown_field_is_refused() {
        let wrong = parse(
            "[[provider]]\nid = \"p\"\nname = \"P\"\nbase_url = \"https://p\"\nbase_ulr = \"x\"\n",
            "",
        );
        assert!(wrong.is_err());
    }

    #[test]
    fn every_field_is_read_and_defaults_apply() {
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
        assert_eq!(catalog.providers[0].adopt.as_deref(), Some(""));
        assert_eq!(catalog.models.len(), 2);
        assert!(!catalog.models[1].enabled);
        assert_eq!(catalog.models[0].intelligence, 50);
        assert_eq!(catalog.embeddings[0].family, "f");
    }
}
