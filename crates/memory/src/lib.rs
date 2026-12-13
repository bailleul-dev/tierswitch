//! # tierswitch-memory
//!
//! The reference in-memory [`RoutingStore`], [`KeyStore`], [`Ledger`],
//! [`CatalogStore`] and [`FindingStore`]:
//! for a project that keeps nothing between runs (its keys come from its
//! own configuration each time), and for tests. Clones share one store.

use std::sync::{Arc, Mutex, MutexGuard};

use jiff::Timestamp;
use tierswitch_core::application::{
    CatalogStore, FindingStore, KeyStore, Ledger, RoutingStore, StoreError,
};
use tierswitch_core::domain::Routing;
use tierswitch_core::domain::catalog::{Catalog, EmbeddingSpec, ModelSpec, ProviderSpec};
use tierswitch_core::domain::discovery::Finding;
use tierswitch_core::domain::failure::Cooldown;
use tierswitch_core::domain::keys::{KeyId, ProviderKey};
use tierswitch_core::domain::quota::Used;

#[derive(Debug, Default)]
struct State {
    routing: Option<Routing>,
    keys: Vec<ProviderKey>,
    imported: Vec<KeyId>,
    /// (at, provider, model, key, tokens)
    usage: Vec<(Timestamp, String, String, KeyId, u64)>,
    cooldowns: Vec<Cooldown>,
    entries: Catalog,
    findings: Vec<Finding>,
}

/// The store, in memory.
#[derive(Debug, Clone, Default)]
pub struct MemoryStore {
    state: Arc<Mutex<State>>,
}

impl MemoryStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl RoutingStore for MemoryStore {
    async fn load(&self) -> Result<Option<Routing>, StoreError> {
        Ok(self.state().routing.clone())
    }

    async fn save(&self, routing: &Routing) -> Result<(), StoreError> {
        self.state().routing = Some(routing.clone());
        Ok(())
    }
}

impl KeyStore for MemoryStore {
    async fn keys(&self) -> Result<Vec<ProviderKey>, StoreError> {
        let mut keys = self.state().keys.clone();
        keys.sort_by(|a, b| {
            (&a.provider, a.added_at, a.id().as_str().to_owned()).cmp(&(
                &b.provider,
                b.added_at,
                b.id().as_str().to_owned(),
            ))
        });
        Ok(keys)
    }

    async fn add(&self, key: &ProviderKey) -> Result<bool, StoreError> {
        let mut state = self.state();
        let id = key.id();
        if state
            .keys
            .iter()
            .any(|k| k.provider == key.provider && k.id() == id)
        {
            return Ok(false);
        }
        state.keys.push(key.clone());
        Ok(true)
    }

    async fn remove(&self, provider: &str, id: &KeyId) -> Result<bool, StoreError> {
        let mut state = self.state();
        let before = state.keys.len();
        state
            .keys
            .retain(|k| !(k.provider == provider && &k.id() == id));
        state
            .cooldowns
            .retain(|c| !(c.provider == provider && &c.key == id));
        Ok(state.keys.len() < before)
    }

    async fn imported(&self, id: &KeyId) -> Result<bool, StoreError> {
        Ok(self.state().imported.contains(id))
    }

    async fn mark_imported(&self, id: &KeyId) -> Result<(), StoreError> {
        let mut state = self.state();
        if !state.imported.contains(id) {
            state.imported.push(id.clone());
        }
        Ok(())
    }
}

impl Ledger for MemoryStore {
    async fn used(
        &self,
        provider: &str,
        key: &KeyId,
        model: Option<&str>,
        since: Timestamp,
    ) -> Result<Used, StoreError> {
        let state = self.state();
        let mut used = Used::default();
        for (at, p, m, k, tokens) in &state.usage {
            if p == provider && k == key && *at > since && model.is_none_or(|model| m == model) {
                used.requests += 1;
                used.tokens = used.tokens.saturating_add(*tokens);
            }
        }
        Ok(used)
    }

    async fn book(
        &self,
        provider: &str,
        model: &str,
        key: &KeyId,
        at: Timestamp,
        tokens: u64,
    ) -> Result<(), StoreError> {
        self.state().usage.push((
            at,
            provider.to_owned(),
            model.to_owned(),
            key.clone(),
            tokens,
        ));
        Ok(())
    }

    async fn cooldowns(&self) -> Result<Vec<Cooldown>, StoreError> {
        let mut cooldowns = self.state().cooldowns.clone();
        cooldowns.sort_by(|a, b| {
            (&a.provider, a.key.as_str(), &a.model).cmp(&(&b.provider, b.key.as_str(), &b.model))
        });
        Ok(cooldowns)
    }

    async fn cool(&self, cooldown: &Cooldown) -> Result<(), StoreError> {
        let mut state = self.state();
        state.cooldowns.retain(|c| {
            !(c.provider == cooldown.provider && c.key == cooldown.key && c.model == cooldown.model)
        });
        state.cooldowns.push(cooldown.clone());
        Ok(())
    }

    async fn warm(&self, provider: &str, key: &KeyId) -> Result<(), StoreError> {
        self.state()
            .cooldowns
            .retain(|c| !(c.provider == provider && &c.key == key));
        Ok(())
    }

    async fn prune(&self, before: Timestamp, now: Timestamp) -> Result<(), StoreError> {
        let mut state = self.state();
        state.usage.retain(|(at, ..)| *at >= before);
        state.cooldowns.retain(|c| c.until > now);
        Ok(())
    }
}

impl CatalogStore for MemoryStore {
    async fn entries(&self) -> Result<Catalog, StoreError> {
        let mut entries = self.state().entries.clone();
        entries.providers.sort_by(|a, b| a.id.cmp(&b.id));
        entries
            .models
            .sort_by(|a, b| (&a.provider, &a.id).cmp(&(&b.provider, &b.id)));
        entries
            .embeddings
            .sort_by(|a, b| (&a.provider, &a.id).cmp(&(&b.provider, &b.id)));
        Ok(entries)
    }

    async fn put_provider(&self, provider: &ProviderSpec) -> Result<(), StoreError> {
        let mut state = self.state();
        state.entries.providers.retain(|p| p.id != provider.id);
        state.entries.providers.push(provider.clone());
        Ok(())
    }

    async fn remove_provider(&self, id: &str) -> Result<bool, StoreError> {
        let mut state = self.state();
        let before = state.entries.providers.len();
        state.entries.providers.retain(|p| p.id != id);
        state.entries.models.retain(|m| m.provider != id);
        state.entries.embeddings.retain(|m| m.provider != id);
        Ok(state.entries.providers.len() != before)
    }

    async fn put_model(&self, model: &ModelSpec) -> Result<(), StoreError> {
        let mut state = self.state();
        state
            .entries
            .models
            .retain(|m| !(m.provider == model.provider && m.id == model.id));
        state.entries.models.push(model.clone());
        Ok(())
    }

    async fn remove_model(&self, provider: &str, id: &str) -> Result<bool, StoreError> {
        let mut state = self.state();
        let before = state.entries.models.len();
        state
            .entries
            .models
            .retain(|m| !(m.provider == provider && m.id == id));
        Ok(state.entries.models.len() != before)
    }

    async fn put_embedding(&self, embedding: &EmbeddingSpec) -> Result<(), StoreError> {
        let mut state = self.state();
        state
            .entries
            .embeddings
            .retain(|m| !(m.provider == embedding.provider && m.id == embedding.id));
        state.entries.embeddings.push(embedding.clone());
        Ok(())
    }

    async fn remove_embedding(&self, provider: &str, id: &str) -> Result<bool, StoreError> {
        let mut state = self.state();
        let before = state.entries.embeddings.len();
        state
            .entries
            .embeddings
            .retain(|m| !(m.provider == provider && m.id == id));
        Ok(state.entries.embeddings.len() != before)
    }
}

impl FindingStore for MemoryStore {
    async fn findings(&self) -> Result<Vec<Finding>, StoreError> {
        let mut findings = self.state().findings.clone();
        findings.sort_by(|a, b| (&a.provider, &a.model).cmp(&(&b.provider, &b.model)));
        Ok(findings)
    }

    async fn record_finding(&self, finding: &Finding) -> Result<(), StoreError> {
        let mut state = self.state();
        state
            .findings
            .retain(|f| !(f.provider == finding.provider && f.model == finding.model));
        state.findings.push(finding.clone());
        Ok(())
    }
}
