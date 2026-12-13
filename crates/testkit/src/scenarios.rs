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
