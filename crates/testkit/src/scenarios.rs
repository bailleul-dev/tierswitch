//! The scenarios of the conformance suite.

use jiff::Timestamp;
use tierswitch_core::application::{KeyStore, Ledger, RoutingStore};
use tierswitch_core::domain::failure::Cooldown;
use tierswitch_core::domain::keys::{ProviderKey, Secret};
use tierswitch_core::domain::quota::Used;
use tierswitch_core::domain::{Mode, Routing};

fn routing() -> Routing {
    let mut routing = Routing::new(&["mistral", "openrouter", "kilo"]);
    routing.set_mode(Mode::Ordered);
    routing
        .set_order(&["kilo".into(), "mistral".into(), "openrouter".into()])
        .expect("an order");
    routing.set_enabled("openrouter", false).expect("known");
    let at = Timestamp::from_second(1_795_700_000).expect("instant");
    routing.record_down("kilo", at, "HTTP 401: INVALID_TOKEN");
    routing.record_up("mistral", at, 412);
    routing
}

/// A store that never saved holds nothing.
pub async fn a_new_store_holds_no_routing(store: impl RoutingStore) {
    assert_eq!(store.load().await.expect("load"), None);
}

/// Mode, order, switches and health come back as saved.
pub async fn the_routing_saved_is_the_routing_loaded(store: impl RoutingStore) {
    store.save(&routing()).await.expect("save");
    assert_eq!(store.load().await.expect("load"), Some(routing()));
}

/// A second save replaces the first.
pub async fn saving_again_replaces(store: impl RoutingStore) {
    store.save(&routing()).await.expect("save");
    let mut changed = routing();
    changed.set_mode(Mode::RoundRobin);
    changed.set_enabled("openrouter", true).expect("known");
    store.save(&changed).await.expect("save again");
    assert_eq!(store.load().await.expect("load"), Some(changed));
}

fn key(provider: &str, secret: &str, second: i64) -> ProviderKey {
    ProviderKey {
        provider: provider.into(),
        secret: Secret::new(secret).expect("a key"),
        added_at: Timestamp::from_second(second).expect("instant"),
    }
}

fn at_ms(millisecond: i64) -> Timestamp {
    Timestamp::from_millisecond(millisecond).expect("instant")
}

/// Several keys per provider come back as kept, oldest first; the same
/// key twice is kept once.
pub async fn keys_are_kept_several_per_provider(store: impl KeyStore) {
    assert!(store.keys().await.expect("keys").is_empty());
    assert!(
        store
            .add(&key("groq", "gsk_second", 20))
            .await
            .expect("add")
    );
    assert!(store.add(&key("groq", "gsk_first", 10)).await.expect("add"));
    assert!(
        store
            .add(&key("cerebras", "csk_one", 30))
            .await
            .expect("add")
    );
    assert!(
        !store
            .add(&key("groq", "gsk_first", 99))
            .await
            .expect("again")
    );
    let keys = store.keys().await.expect("keys");
    assert_eq!(
        keys,
        [
            key("cerebras", "csk_one", 30),
            key("groq", "gsk_first", 10),
            key("groq", "gsk_second", 20),
        ]
    );
}

/// A key removed is gone, with what kept it aside; its import is still
/// remembered.
pub async fn a_key_removed_is_gone_but_its_import_remembered(store: impl KeyStore + Ledger) {
    let groq = key("groq", "gsk_first", 10);
    store.add(&groq).await.expect("add");
    store.mark_imported(&groq.id()).await.expect("imported");
    store
        .mark_imported(&groq.id())
        .await
        .expect("imported twice");
    store
        .cool(&Cooldown {
            provider: "groq".into(),
            model: None,
            key: groq.id(),
            until: at_ms(5_000),
            reason: "clé refusée".into(),
        })
        .await
        .expect("cool");
    assert!(store.remove("groq", &groq.id()).await.expect("remove"));
    assert!(
        !store
            .remove("groq", &groq.id())
            .await
            .expect("remove again")
    );
    assert!(store.keys().await.expect("keys").is_empty());
    assert!(store.cooldowns().await.expect("cooldowns").is_empty());
    assert!(store.imported(&groq.id()).await.expect("imported"));
    let other = Secret::new("other").expect("a key").id();
    assert!(!store.imported(&other).await.expect("not imported"));
}

/// Usage is counted by key, since an instant, on one model or all.
pub async fn usage_is_counted_by_key_model_and_window(store: impl Ledger) {
    let one = Secret::new("one").expect("a key").id();
    let two = Secret::new("two").expect("a key").id();
    store
        .book("groq", "m1", &one, at_ms(1_000), 10)
        .await
        .expect("book");
    store
        .book("groq", "m2", &one, at_ms(2_000), 20)
        .await
        .expect("book");
    store
        .book("groq", "m1", &one, at_ms(3_000), 30)
        .await
        .expect("book");
    store
        .book("groq", "m1", &two, at_ms(3_000), 99)
        .await
        .expect("book");
    let used = |model, since| {
        let store = &store;
        let one = &one;
        async move {
            store
                .used("groq", one, model, at_ms(since))
                .await
                .expect("used")
        }
    };
    assert_eq!(
        used(None, 0).await,
        Used {
            requests: 3,
            tokens: 60
        }
    );
    assert_eq!(
        used(Some("m1"), 0).await,
        Used {
            requests: 2,
            tokens: 40
        }
    );
    assert_eq!(
        used(Some("m1"), 1_000).await,
        Used {
            requests: 1,
            tokens: 30
        }
    );
    store.prune(at_ms(2_500), at_ms(0)).await.expect("prune");
    assert_eq!(
        used(None, 0).await,
        Used {
            requests: 1,
            tokens: 30
        }
    );
}

/// A cooldown replaces the one on the same route; warming lifts the key's;
/// pruning drops those over.
pub async fn cooldowns_are_kept_replaced_and_lifted(store: impl Ledger) {
    let one = Secret::new("one").expect("a key").id();
    let cooldown = |model: Option<&str>, until, reason: &str| Cooldown {
        provider: "groq".into(),
        model: model.map(str::to_owned),
        key: one.clone(),
        until: at_ms(until),
        reason: reason.into(),
    };
    store
        .cool(&cooldown(Some("m1"), 1_000, "quota atteint"))
        .await
        .expect("cool");
    store
        .cool(&cooldown(Some("m1"), 9_000, "quota atteint"))
        .await
        .expect("again");
    store
        .cool(&cooldown(None, 2_000, "clé refusée"))
        .await
        .expect("whole key");
    assert_eq!(
        store.cooldowns().await.expect("cooldowns"),
        [
            cooldown(None, 2_000, "clé refusée"),
            cooldown(Some("m1"), 9_000, "quota atteint"),
        ]
    );
    store.prune(at_ms(0), at_ms(5_000)).await.expect("prune");
    assert_eq!(
        store.cooldowns().await.expect("cooldowns"),
        [cooldown(Some("m1"), 9_000, "quota atteint")]
    );
    store.warm("groq", &one).await.expect("warm");
    assert!(store.cooldowns().await.expect("cooldowns").is_empty());
}

// The catalogue and the findings.

use tierswitch_core::application::{CatalogStore, FindingStore};
use tierswitch_core::domain::catalog::{
    Billing, Catalog, EmbeddingSpec, Kind, ModelSpec, ProviderSpec,
};
use tierswitch_core::domain::discovery::{Finding, Verdict};
use tierswitch_core::domain::quota::Limits;

fn provider(id: &str) -> ProviderSpec {
    ProviderSpec {
        id: id.into(),
        name: format!("{id} AI"),
        kind: Kind::OpenAi,
        base_url: format!("https://{id}.example/v1"),
        headers: [("X-Title".to_owned(), "tierswitch".to_owned())].into(),
        compound_key: true,
        account: Limits {
            rpm: Some(30),
            rpd: Some(1000),
            tpm: None,
            tpd: Some(500_000),
        },
        billing: Billing::Paid {
            credits_url: Some(format!("https://{id}.example/credits")),
        },
        tiers: [("medium".to_owned(), "big-one".to_owned())].into(),
        extra_body: serde_json::json!({"provider": {"data_collection": "deny"}}),
        ..ProviderSpec::default()
    }
}

fn model(provider: &str, id: &str) -> ModelSpec {
    ModelSpec {
        provider: provider.into(),
        id: id.into(),
        name: Some(format!("{id} model")),
        intelligence: 3,
        speed: 7,
        limits: Limits {
            rpm: Some(10),
            ..Limits::default()
        },
        context: Some(128_000),
        tools: true,
        vision: false,
        enabled: true,
    }
}

fn embedding(provider: &str, id: &str) -> EmbeddingSpec {
    EmbeddingSpec {
        provider: provider.into(),
        id: id.into(),
        family: "bge-m3".into(),
        dimensions: Some(1024),
        ..EmbeddingSpec::default()
    }
}

/// A store that kept nothing holds no entry and no finding.
pub async fn a_new_store_holds_no_entries_nor_findings(store: impl CatalogStore + FindingStore) {
    assert_eq!(store.entries().await.expect("entries"), Catalog::default());
    assert!(store.findings().await.expect("findings").is_empty());
}

/// Entries come back whole, providers by id, models by provider and id; a
/// second put replaces the first.
pub async fn entries_are_kept_whole_and_replaced(store: impl CatalogStore) {
    store.put_provider(&provider("zeta")).await.expect("put");
    store.put_provider(&provider("alpha")).await.expect("put");
    store.put_model(&model("zeta", "m2")).await.expect("put");
    store.put_model(&model("alpha", "m1")).await.expect("put");
    store.put_model(&model("zeta", "m1")).await.expect("put");
    store
        .put_embedding(&embedding("alpha", "bge"))
        .await
        .expect("put");
    let kept = store.entries().await.expect("entries");
    assert_eq!(kept.providers, [provider("alpha"), provider("zeta")]);
    assert_eq!(
        kept.models,
        [
            model("alpha", "m1"),
            model("zeta", "m1"),
            model("zeta", "m2")
        ]
    );
    assert_eq!(kept.embeddings, [embedding("alpha", "bge")]);

    let mut renamed = provider("alpha");
    renamed.name = "Alpha".into();
    renamed.billing = Billing::Free;
    store.put_provider(&renamed).await.expect("put again");
    let mut off = model("zeta", "m1");
    off.enabled = false;
    store.put_model(&off).await.expect("put again");
    let kept = store.entries().await.expect("entries");
    assert_eq!(kept.providers, [renamed, provider("zeta")]);
    assert_eq!(
        kept.models,
        [model("alpha", "m1"), off, model("zeta", "m2")]
    );
}

/// A provider entry removed takes its model and embedding entries with it;
/// removing says whether there was something.
pub async fn a_provider_removed_takes_its_entries_with_it(store: impl CatalogStore) {
    store.put_provider(&provider("alpha")).await.expect("put");
    store.put_model(&model("alpha", "m1")).await.expect("put");
    store.put_model(&model("beta", "m1")).await.expect("put");
    store
        .put_embedding(&embedding("alpha", "bge"))
        .await
        .expect("put");
    store
        .put_embedding(&embedding("beta", "bge"))
        .await
        .expect("put");
    assert!(store.remove_provider("alpha").await.expect("remove"));
    assert!(!store.remove_provider("alpha").await.expect("remove again"));
    let kept = store.entries().await.expect("entries");
    assert!(kept.providers.is_empty());
    assert_eq!(kept.models, [model("beta", "m1")]);
    assert_eq!(kept.embeddings, [embedding("beta", "bge")]);
    assert!(store.remove_model("beta", "m1").await.expect("remove"));
    assert!(
        !store
            .remove_model("beta", "m1")
            .await
            .expect("remove again")
    );
    assert!(store.remove_embedding("beta", "bge").await.expect("remove"));
    assert!(!store.remove_embedding("beta", "bge").await.expect("again"));
    assert_eq!(store.entries().await.expect("entries"), Catalog::default());
}

/// One finding per provider and model, the latest, by provider then model.
pub async fn findings_are_kept_one_per_model(store: impl FindingStore) {
    let found = |provider: &str, model: &str, verdict, second| Finding {
        provider: provider.into(),
        model: model.into(),
        verdict,
        checked_at: Timestamp::from_second(second).expect("instant"),
    };
    let works = Verdict::Works {
        tools: true,
        vision: false,
    };
    store
        .record_finding(&found("zeta", "m", Verdict::Gone, 10))
        .await
        .expect("record");
    store
        .record_finding(&found("alpha", "m", Verdict::Unfit, 11))
        .await
        .expect("record");
    store
        .record_finding(&found("alpha", "m", works, 12))
        .await
        .expect("record again");
    assert_eq!(
        store.findings().await.expect("findings"),
        [
            found("alpha", "m", works, 12),
            found("zeta", "m", Verdict::Gone, 10)
        ]
    );
}
