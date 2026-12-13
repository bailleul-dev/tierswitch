//! How to write your own adapter: here a store that counts what it saves,
//! over the in-memory one, and a transport that adds a header, over a fake.
//! Each runs the conformance suite of its port.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use jiff::Timestamp;
use tierswitch_core::application::{
    KeyStore, Ledger, Request, Response, RoutingStore, StoreError, Transport, TransportError,
};
use tierswitch_core::domain::Routing;
use tierswitch_core::domain::failure::Cooldown;
use tierswitch_core::domain::keys::{KeyId, ProviderKey};
use tierswitch_core::domain::quota::Used;
use tierswitch_memory::MemoryStore;

/// A store that counts the routings it saves.
#[derive(Clone, Default)]
struct CountingStore {
    inner: MemoryStore,
    saves: Arc<AtomicUsize>,
}

impl RoutingStore for CountingStore {
    async fn load(&self) -> Result<Option<Routing>, StoreError> {
        self.inner.load().await
    }
    async fn save(&self, routing: &Routing) -> Result<(), StoreError> {
        self.saves.fetch_add(1, Ordering::Relaxed);
        self.inner.save(routing).await
    }
}

impl KeyStore for CountingStore {
    async fn keys(&self) -> Result<Vec<ProviderKey>, StoreError> {
        self.inner.keys().await
    }
    async fn add(&self, key: &ProviderKey) -> Result<bool, StoreError> {
        self.inner.add(key).await
    }
    async fn remove(&self, provider: &str, id: &KeyId) -> Result<bool, StoreError> {
        self.inner.remove(provider, id).await
    }
    async fn imported(&self, id: &KeyId) -> Result<bool, StoreError> {
        self.inner.imported(id).await
    }
    async fn mark_imported(&self, id: &KeyId) -> Result<(), StoreError> {
        self.inner.mark_imported(id).await
    }
}

impl Ledger for CountingStore {
    async fn used(
        &self,
        provider: &str,
        key: &KeyId,
        model: Option<&str>,
        since: Timestamp,
    ) -> Result<Used, StoreError> {
        self.inner.used(provider, key, model, since).await
    }
    async fn book(
        &self,
        provider: &str,
        model: &str,
        key: &KeyId,
        at: Timestamp,
        tokens: u64,
    ) -> Result<(), StoreError> {
        self.inner.book(provider, model, key, at, tokens).await
    }
    async fn cooldowns(&self) -> Result<Vec<Cooldown>, StoreError> {
        self.inner.cooldowns().await
    }
    async fn cool(&self, cooldown: &Cooldown) -> Result<(), StoreError> {
        self.inner.cool(cooldown).await
    }
    async fn warm(&self, provider: &str, key: &KeyId) -> Result<(), StoreError> {
        self.inner.warm(provider, key).await
    }
    async fn prune(&self, before: Timestamp, now: Timestamp) -> Result<(), StoreError> {
        self.inner.prune(before, now).await
    }
}

mod store {
    tierswitch_testkit::conformance_tests!(super::CountingStore::default());
}

/// A transport that adds a header to every request, over reqwest.
struct Tagged(tierswitch_reqwest::ReqwestTransport);

impl Transport for Tagged {
    async fn send(&self, mut request: Request) -> Result<Response, TransportError> {
        request.headers.push(("X-Project".into(), "mine".into()));
        self.0.send(request).await
    }
}

mod transport {
    tierswitch_testkit::transport_conformance_tests!(super::Tagged(
        tierswitch_reqwest::ReqwestTransport::new("custom").expect("a client")
    ));
}
