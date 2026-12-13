//! # tierswitch
//!
//! Switch among language model providers, free and paid. A request names a
//! tier (`small`, `medium`, `large`…); the [`Switch`] picks providers by the
//! user's order and mode, then each of their models and keys, books the
//! free quotas, sets aside a key or model that fails for as long as the
//! failure says, falls back before anything was returned, and hands the
//! answer back as a stream, as it came.
//!
//! Everything outside is a port of `tierswitch-core`, with a reference
//! adapter: the store (`tierswitch-sqlite`, `tierswitch-memory`), the
//! transport (`tierswitch-reqwest`) and the clock ([`SystemClock`]). Write
//! your own, and run `tierswitch-testkit`'s conformance suite on it.
//!
//! ```ignore
//! let switch = Switch::builder(MemoryStore::new(), ReqwestTransport::new("me")?)
//!     .catalog(tierswitch_catalog::builtin()?)
//!     .keys(vec![ProviderKey::new("mistral", "…", Timestamp::now()).unwrap()])
//!     .build()
//!     .await?;
//! let answer = switch.chat("medium", json!({"messages": […], "stream": true})).await?;
//! ```
//!
//! Invariants, each tested under its name: R1–R5 (the routing, in
//! `tierswitch-core`), and
//! - K1: a request tries the next key of a provider, then its next model,
//!   then the next provider;
//! - K2: a key at one of its quotas is passed over;
//! - K3: a key or model that fails is set aside for as long as the failure
//!   says, and not tried meanwhile;
//! - K4: a request refused for itself is returned as it was refused, and
//!   sets nothing aside.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tracing::{info, warn};

pub use tierswitch_core;
pub use tierswitch_core::application::{
    CatalogStore, Clock, FindingStore, KeySealer, KeyStore, Ledger, Method, Request, Response,
    RoutingStore, StoreError, SystemClock, Transport, TransportError,
};
pub use tierswitch_core::domain::catalog::{
    Billing, Catalog, EmbeddingSpec, KeyCheck, Kind, ModelSpec, ProviderSpec,
};
pub use tierswitch_core::domain::discovery::{Finding, Verdict};
pub use tierswitch_core::domain::failure::{Cooldown, Failure};
pub use tierswitch_core::domain::keys::{KeyId, ProviderKey, Secret};
pub use tierswitch_core::domain::{Health, Mode, ProviderState, Routing, RoutingError};

use tierswitch_core::domain::discovery::effective;
use tierswitch_core::domain::failure::{parse_retry_after, stated_retry};
use tierswitch_core::domain::plan::{
    BUDGET, Choice, MAX_ATTEMPTS, Needs, Order, Penalties, Strikes, attempts, chain,
};
use tierswitch_core::domain::quirks::adjust;
use tierswitch_core::domain::quota::{Limits, Scope, windows};

/// How often [`keep_checking`] checks every provider with a key.
pub const CHECK_EVERY: Duration = Duration::from_secs(15 * 60);

/// How often [`keep_checking`] reads the keys and cooldowns again, so that
/// a key added by another process serves without a restart.
pub const RELOAD_EVERY: Duration = Duration::from_secs(30);

/// How long what a key used is kept to count its quotas.
const USAGE_KEPT: SignedDuration = SignedDuration::from_hours(48);

/// How long a check may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// The model a [`KeyCheck::Post`] check names.
const CHECK_MODEL: &str = "tierswitch-key-check";

/// What a store must be: the routing, the keys and the ledger.
pub trait Store: RoutingStore + KeyStore + Ledger {}

impl<S: RoutingStore + KeyStore + Ledger> Store for S {}

/// Why a request got no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SwitchError {
    /// No provider that is on, has a key and fills the tier.
    #[error("no provider is on, with a key, for the tier {0}")]
    NoProvider(String),
    /// Every key that could serve is at its quota or set aside.
    #[error("every key is at its quota or set aside")]
    Exhausted,
    /// K4: the request itself was refused, by every model that could take
    /// it; the last refusal, as it was said.
    #[error("the request was refused: HTTP {status}")]
    Rejected {
        /// The provider's status.
        status: u16,
        /// What it said.
        body: String,
    },
    /// Every attempt failed; the last failure, as it was said (502 when the
    /// provider was unreachable, 504 when too slow).
    #[error("every attempt failed, the last with HTTP {status}")]
    Upstream {
        /// The status.
        status: u16,
        /// What was said.
        body: String,
    },
}

/// Why a change was refused or not kept.
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    /// The change does not fit the routing (R5…).
    #[error(transparent)]
    Refused(#[from] RoutingError),
    /// It could not be kept.
    #[error("routing not kept: {0}")]
    Store(#[from] StoreError),
}

/// Why a key was not added or removed.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    /// The switch was built without persistent keys.
    #[error("keys are not kept by this switch")]
    NotPersistent,
    /// No such provider.
    #[error("no provider {0}")]
    UnknownProvider(String),
    /// Empty.
    #[error("not a key")]
    NotAKey,
    /// This provider's keys are written `account:token`.
    #[error("{0}'s key is written account:token")]
    NotCompound(String),
    /// It could not be kept.
    #[error("key not kept: {0}")]
    Store(#[from] StoreError),
}

/// What the user changes: the mode, the order, providers on or off.
#[derive(Debug, Clone, Default)]
pub struct RoutingChange {
    /// The new mode.
    pub mode: Option<Mode>,
    /// The new order: every provider, once.
    pub order: Option<Vec<String>>,
    /// Providers turned on (`true`) or off.
    pub enabled: Vec<(String, bool)>,
}

/// One attempt of a request: a provider, one of its models, one of its keys.
#[derive(Debug, Clone)]
pub struct Try<'a> {
    /// The provider.
    pub provider: &'a ProviderSpec,
    /// Its model.
    pub model: String,
    /// Its key.
    pub key: ProviderKey,
}

/// A key as settings show it: never the key itself.
#[derive(Debug, Clone)]
pub struct KeyView {
    /// Its id.
    pub id: KeyId,
    /// Its last characters.
    pub hint: String,
    /// When it was added.
    pub added_at: Timestamp,
    /// What keeps it aside now, the longest first.
    pub cooldown: Option<Cooldown>,
}

/// An answer: who gave it, and the provider's response, its body streamed.
#[derive(Debug)]
pub struct Answer {
    /// The provider that answered.
    pub provider: String,
    /// Its model.
    pub model: String,
    /// Its response, a success.
    pub response: Response,
}

/// The catalogue as a project keeps it: `base` (the compiled-in one,
/// usually) with the store's own entries laid over it, as the store's
/// findings correct it at `now`. Hand it to [`Builder::catalog`].
pub async fn stored_catalog<C: CatalogStore + FindingStore>(
    base: Catalog,
    store: &C,
    now: Timestamp,
) -> Result<Catalog, StoreError> {
    let entries = store.entries().await?;
    let findings = store.findings().await?;
    Ok(effective(base.overlaid(entries), &findings, now))
}

/// Builds a [`Switch`].
pub struct Builder<S, T> {
    store: S,
    transport: T,
    catalog: Catalog,
    own: Vec<ProviderSpec>,
    keys: Vec<ProviderKey>,
    persistent: bool,
    clock: Arc<dyn Clock>,
}

impl<S: Store, T: Transport> Builder<S, T> {
    /// The providers and models to route among: only those it can route
    /// are kept ([`Catalog::routable`]). Default: none.
    pub fn catalog(mut self, catalog: Catalog) -> Self {
        self.catalog = catalog;
        self
    }

    /// A provider of your own, or one of the catalogue set your way: it
    /// replaces the catalogue's of the same id, comes before the
    /// catalogue's in a new order, and is on in it. A catalogue provider
    /// comes in off.
    pub fn provider(mut self, spec: ProviderSpec) -> Self {
        self.own.retain(|p| p.id != spec.id);
        self.own.push(spec);
        self
    }

    /// Keys from your configuration. With persistent keys, each is taken in
    /// the store once: removed later, it is not taken again. Without, they
    /// serve from memory.
    pub fn keys(mut self, keys: Vec<ProviderKey>) -> Self {
        self.keys = keys;
        self
    }

    /// Whether keys are kept in the store and may be added and removed.
    /// Default: yes. Say no when the store is not protected enough to
    /// hold secrets.
    pub fn persistent_keys(mut self, persistent: bool) -> Self {
        self.persistent = persistent;
        self
    }

    /// The clock. Default: the system's.
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The switch, its routing read from the store (fitted to the providers
    /// known now), the configured keys taken, the keys and cooldowns read.
    pub async fn build(self) -> Result<Switch<S, T>, StoreError> {
        let own: Vec<String> = self.own.iter().map(|p| p.id.clone()).collect();
        let mut catalog = self
            .catalog
            .merged(Catalog {
                providers: self.own,
                ..Catalog::default()
            })
            .routable();
        // Own providers first, in the order given (the sort is stable).
        catalog
            .providers
            .sort_by_key(|p| own.iter().position(|o| o == &p.id).unwrap_or(usize::MAX));
        let known: Vec<&str> = catalog.providers.iter().map(|p| p.id.as_str()).collect();
        let on = |name: &str| own.iter().any(|o| o == name);
        let routing = match self.store.load().await? {
            Some(kept) => kept.reconcile_with(&known, on),
            None => Routing::new_with(&known, on),
        };
        let switch = Switch {
            routing: Mutex::new(routing),
            store: self.store,
            transport: self.transport,
            clock: self.clock,
            catalog,
            persistent: self.persistent,
            keys: RwLock::new(Arc::new(group(self.keys.clone()))),
            cooldowns: RwLock::new(Arc::new(Vec::new())),
            booking: Mutex::new(()),
            penalties: std::sync::Mutex::new(Penalties::default()),
            strikes: std::sync::Mutex::new(Strikes::default()),
            pacific: TimeZone::get("America/Los_Angeles").unwrap_or(TimeZone::UTC),
            turn: AtomicU64::new(0),
        };
        if switch.persistent {
            switch.adopt_once(&self.keys).await?;
        }
        switch.reload().await?;
        Ok(switch)
    }
}

/// Routes requests among providers, keeps their health, keys and quotas.
pub struct Switch<S, T> {
    routing: Mutex<Routing>,
    store: S,
    transport: T,
    clock: Arc<dyn Clock>,
    /// Every provider, in the order a new routing takes, and their models.
    catalog: Catalog,
    persistent: bool,
    keys: RwLock<Arc<BTreeMap<String, Vec<ProviderKey>>>>,
    cooldowns: RwLock<Arc<Vec<Cooldown>>>,
    /// Checking quotas and booking happen one request at a time (K2).
    booking: Mutex<()>,
    penalties: std::sync::Mutex<Penalties>,
    strikes: std::sync::Mutex<Strikes>,
    pacific: TimeZone,
    turn: AtomicU64,
}

impl<S, T> std::fmt::Debug for Switch<S, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Switch").finish_non_exhaustive()
    }
}

impl<S: Store, T: Transport> Switch<S, T> {
    /// A switch over `store` and `transport`, to set up.
    pub fn builder(store: S, transport: T) -> Builder<S, T> {
        Builder {
            store,
            transport,
            catalog: Catalog::default(),
            own: Vec::new(),
            keys: Vec::new(),
            persistent: true,
            clock: Arc::new(SystemClock),
        }
    }

    /// The store.
    pub fn store(&self) -> &S {
        &self.store
    }

    fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// Takes each of `keys` in the store, once.
    async fn adopt_once(&self, keys: &[ProviderKey]) -> Result<(), StoreError> {
        for key in keys {
            if self.store.imported(&key.id()).await? {
                continue;
            }
            if self.store.add(key).await? {
                info!(provider = %key.provider, key = %key.id(), "model key taken from the configuration");
            }
            self.store.mark_imported(&key.id()).await?;
        }
        Ok(())
    }

    /// Reads the keys and cooldowns again, and forgets what is too old to
    /// count. Without persistent keys, nothing to read.
    pub async fn reload(&self) -> Result<(), StoreError> {
        if !self.persistent {
            return Ok(());
        }
        let now = self.now();
        if let Err(error) = self.store.prune(now - USAGE_KEPT, now).await {
            warn!(%error, "model key usage not pruned");
        }
        let keys = group(self.store.keys().await?);
        let cooldowns = self.store.cooldowns().await?;
        *self.keys.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(keys);
        *self.cooldowns.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(cooldowns);
        Ok(())
    }

    fn keys(&self) -> Arc<BTreeMap<String, Vec<ProviderKey>>> {
        self.keys.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn cooldowns(&self) -> Arc<Vec<Cooldown>> {
        self.cooldowns
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The keys of `name`.
    pub fn keys_of(&self, name: &str) -> Vec<ProviderKey> {
        self.keys().get(name).cloned().unwrap_or_default()
    }

    /// Whether `name` has a key, so it can be tested and chosen.
    pub fn has_keys(&self, name: &str) -> bool {
        self.keys().get(name).is_some_and(|k| !k.is_empty())
    }

    /// Whether keys are kept, and may be added and removed.
    pub fn persistent(&self) -> bool {
        self.persistent
    }

    /// The routing as it stands.
    pub async fn snapshot(&self) -> Routing {
        self.routing.lock().await.clone()
    }

    /// Every provider routed among, own first, then the catalogue's.
    pub fn providers(&self) -> &[ProviderSpec] {
        &self.catalog.providers
    }

    /// The provider `name`.
    pub fn provider(&self, name: &str) -> Option<&ProviderSpec> {
        self.catalog.provider(name)
    }

    /// The providers and models routed among.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The models of `provider` for `tier` and a request with `needs`, in
    /// the order to try them: the one it names for the tier, or else its
    /// catalogue models (none for `embed`, the fastest first for `small`,
    /// the smartest first otherwise).
    fn models_for(&self, provider: &ProviderSpec, tier: &str, needs: &Needs) -> Vec<String> {
        if !provider.tiers.is_empty() {
            return provider
                .model(tier)
                .map(str::to_owned)
                .into_iter()
                .collect();
        }
        let order = match tier {
            "embed" => return Vec::new(),
            "small" => Order::Fast,
            _ => Order::Smart,
        };
        let now = self.now();
        let penalties = self.penalties.lock().unwrap_or_else(|e| e.into_inner());
        chain(self.catalog.models_of(&provider.id), order, needs, |m| {
            penalties.of(&m.provider, &m.id, now)
        })
        .into_iter()
        .map(|m| m.id.clone())
        .collect()
    }

    /// Whether `provider` can fill `tier` at all.
    fn serves(&self, provider: &ProviderSpec, tier: &str) -> bool {
        !self
            .models_for(provider, tier, &Needs::default())
            .is_empty()
    }

    /// The model `provider` would try first for `tier`, for settings.
    pub fn first_model(&self, provider: &ProviderSpec, tier: &str) -> Option<String> {
        let needs = Needs {
            tools: true,
            ..Needs::default()
        };
        self.models_for(provider, tier, &needs).into_iter().next()
    }

    /// K1: every attempt for a request of `tier` with `needs`, in order.
    pub async fn plan(&self, tier: &str, needs: &Needs) -> Vec<Try<'_>> {
        let turn = self.turn.fetch_add(1, Ordering::Relaxed);
        let keys = self.keys();
        let names = self.routing.lock().await.candidates(
            |name| {
                keys.get(name).is_some_and(|k| !k.is_empty())
                    && self.provider(name).is_some_and(|p| self.serves(p, tier))
            },
            turn,
        );
        let chosen: Vec<(&ProviderSpec, Vec<String>, &[ProviderKey])> = names
            .iter()
            .filter_map(|name| {
                let provider = self.provider(name)?;
                let provider_keys = keys.get(name)?;
                Some((
                    provider,
                    self.models_for(provider, tier, needs),
                    provider_keys.as_slice(),
                ))
            })
            .collect();
        let choices: Vec<Choice> = chosen
            .iter()
            .map(|(_, models, keys)| Choice {
                models: models.clone(),
                keys: keys.len(),
            })
            .collect();
        attempts(&choices, turn)
            .into_iter()
            .map(|a| {
                let (provider, models, keys) = &chosen[a.provider];
                Try {
                    provider,
                    model: models[a.model].clone(),
                    key: keys[a.key].clone(),
                }
            })
            .collect()
    }

    /// K2: books `tokens` on the attempt's key, if it is not set aside and
    /// its quotas leave room; `false` otherwise.
    pub async fn reserve(&self, attempt: &Try<'_>, tokens: u64) -> bool {
        let now = self.now();
        let name = &attempt.provider.id;
        let id = attempt.key.id();
        if self
            .cooldowns()
            .iter()
            .any(|c| &c.provider == name && c.key == id && c.holds(&attempt.model, now))
        {
            return false;
        }
        let limits = self
            .catalog
            .model(name, &attempt.model)
            .map_or(Limits::default(), |m| m.limits);
        let account = attempt.provider.account;
        let _booking = self.booking.lock().await;
        for window in windows(name, limits, account, now, &self.pacific) {
            let model = (window.scope == Scope::Model).then_some(attempt.model.as_str());
            match self.store.used(name, &id, model, window.since).await {
                Ok(used) if !window.has_room(used, tokens) => return false,
                Ok(_) => {}
                Err(error) => warn!(%error, "model key usage unread"),
            }
        }
        if let Err(error) = self
            .store
            .book(name, &attempt.model, &id, now, tokens)
            .await
        {
            warn!(%error, "model key usage not booked");
        }
        true
    }

    /// The attempt was answered: its model and route come back (K3).
    pub fn answered(&self, attempt: &Try<'_>) {
        let now = self.now();
        self.penalties
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .answered(&attempt.provider.id, &attempt.model, now);
        self.strikes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear(&attempt.provider.id, &attempt.model, &attempt.key.id());
    }

    /// K3: the attempt failed with `failure`; its key, or its model on that
    /// key, is set aside for as long as the failure says.
    pub async fn failed(&self, attempt: &Try<'_>, failure: Failure, retry_after: Option<Duration>) {
        let now = self.now();
        let name = &attempt.provider.id;
        let id = attempt.key.id();
        if !failure.rejects_request() {
            self.penalties
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .failed(name, &attempt.model, now);
        }
        let strikes = if failure == Failure::RateLimited {
            self.strikes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .hit(name, &attempt.model, &id)
        } else {
            1
        };
        let Some(lasting) = failure.cooldown(strikes, retry_after) else {
            return;
        };
        let cooldown = Cooldown {
            provider: name.clone(),
            model: (!failure.key_wide()).then(|| attempt.model.clone()),
            key: id.clone(),
            until: now + SignedDuration::try_from(lasting).unwrap_or(SignedDuration::MAX),
            reason: failure.code().to_owned(),
        };
        warn!(
            provider = %name,
            model = %attempt.model,
            key = %id,
            reason = failure.code(),
            until = %cooldown.until,
            "model key set aside"
        );
        if self.persistent
            && let Err(error) = self.store.cool(&cooldown).await
        {
            warn!(%error, "model key cooldown not kept");
        }
        let mut cooldowns = self.cooldowns().as_ref().clone();
        cooldowns.retain(|c| {
            !(c.provider == cooldown.provider && c.key == cooldown.key && c.model == cooldown.model)
        });
        cooldowns.push(cooldown);
        *self.cooldowns.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(cooldowns);
    }

    /// Lifts what keeps `id` of `name` aside: it passed a check.
    async fn warm(&self, name: &str, id: &KeyId) {
        if self.persistent
            && let Err(error) = self.store.warm(name, id).await
        {
            warn!(%error, "model key cooldown not lifted");
        }
        let mut cooldowns = self.cooldowns().as_ref().clone();
        cooldowns.retain(|c| !(c.provider == name && &c.key == id));
        *self.cooldowns.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(cooldowns);
    }

    /// The keys of `name` as settings show them.
    pub fn key_views(&self, name: &str) -> Vec<KeyView> {
        let now = self.now();
        let cooldowns = self.cooldowns();
        self.keys_of(name)
            .into_iter()
            .map(|key| {
                let id = key.id();
                let cooldown = cooldowns
                    .iter()
                    .filter(|c| c.provider == name && c.key == id && now < c.until)
                    .max_by_key(|c| (c.model.is_none(), c.until))
                    .cloned();
                KeyView {
                    hint: key.secret.hint(),
                    added_at: key.added_at,
                    id,
                    cooldown,
                }
            })
            .collect()
    }

    /// Adds `raw` as a key of `name`.
    pub async fn add_key(&self, name: &str, raw: &str) -> Result<KeyId, KeyError> {
        if !self.persistent {
            return Err(KeyError::NotPersistent);
        }
        let provider = self
            .provider(name)
            .ok_or_else(|| KeyError::UnknownProvider(name.to_owned()))?;
        let secret = Secret::new(raw).ok_or(KeyError::NotAKey)?;
        if provider.credentials(secret.expose()).is_none() {
            return Err(KeyError::NotCompound(name.to_owned()));
        }
        let key = ProviderKey {
            provider: name.to_owned(),
            secret,
            added_at: self.now(),
        };
        if self.store.add(&key).await? {
            info!(provider = name, key = %key.id(), "model key added");
        }
        self.reload().await?;
        Ok(key.id())
    }

    /// Removes the key `id` of `name`; `false` when there was none.
    pub async fn remove_key(&self, name: &str, id: &KeyId) -> Result<bool, KeyError> {
        if !self.persistent {
            return Err(KeyError::NotPersistent);
        }
        let removed = self.store.remove(name, id).await?;
        if removed {
            info!(provider = name, key = %id, "model key removed");
        }
        self.reload().await?;
        Ok(removed)
    }

    /// Applies what the user changed, and keeps it.
    pub async fn change(&self, change: RoutingChange) -> Result<Routing, ChangeError> {
        let mut routing = self.routing.lock().await;
        let mut changed = routing.clone();
        if let Some(mode) = change.mode {
            changed.set_mode(mode);
        }
        if let Some(order) = &change.order {
            changed.set_order(order)?;
        }
        for (name, enabled) in &change.enabled {
            changed.set_enabled(name, *enabled)?;
        }
        self.store.save(&changed).await?;
        *routing = changed.clone();
        info!(mode = changed.mode().as_str(), "model routing changed");
        Ok(changed)
    }

    async fn up(&self, name: &str, latency_ms: u64) {
        let now = self.now();
        self.record(|r| r.record_up(name, now, latency_ms)).await;
    }

    async fn down(&self, name: &str, reason: &str) {
        warn!(provider = name, reason, "model provider down");
        let now = self.now();
        self.record(|r| r.record_down(name, now, reason)).await;
    }

    async fn record(&self, change: impl FnOnce(&mut Routing)) {
        let mut routing = self.routing.lock().await;
        change(&mut routing);
        if let Err(error) = self.store.save(&routing).await {
            warn!(%error, "model routing health not kept");
        }
    }

    /// Checks every key of `name` now. It is up when one passes, down when
    /// all fail; a key that passes is no longer set aside. Its latency, or
    /// why it failed; `None` when it has no key.
    pub async fn check(&self, name: &str) -> Option<Result<u64, String>> {
        let provider = self.provider(name)?;
        let keys = self.keys_of(name);
        if keys.is_empty() {
            return None;
        }
        let mut best: Option<u64> = None;
        let mut last = String::new();
        for key in &keys {
            match self.probe(provider, key).await {
                Ok(latency) => {
                    self.warm(name, &key.id()).await;
                    best = Some(best.map_or(latency, |b| b.min(latency)));
                }
                Err(reason) => last = reason,
            }
        }
        let outcome = best.ok_or(last);
        match &outcome {
            Ok(latency) => self.up(name, *latency).await,
            Err(reason) => self.down(name, reason).await,
        }
        Some(outcome)
    }

    /// Checks the key `id` of `name` alone; `None` when there is no such key.
    pub async fn check_key(&self, name: &str, id: &KeyId) -> Option<Result<u64, String>> {
        let provider = self.provider(name)?;
        let key = self.keys_of(name).into_iter().find(|k| &k.id() == id)?;
        let outcome = self.probe(provider, &key).await;
        if let Ok(latency) = outcome {
            self.warm(name, id).await;
            self.up(name, latency).await;
        }
        Some(outcome)
    }

    /// Checks every provider that has a key.
    pub async fn check_all(&self) {
        for provider in &self.catalog.providers {
            self.check(&provider.id).await;
        }
    }

    /// A request to `url` of `provider` with `key`: its account put in the
    /// address and headers, its token as bearer.
    pub fn request(
        &self,
        provider: &ProviderSpec,
        key: &ProviderKey,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<Request, String> {
        let (account, token) = provider
            .credentials(key.secret.expose())
            .ok_or_else(|| "the key must be written account:token".to_owned())?;
        let mut headers = vec![("Authorization".to_owned(), format!("Bearer {token}"))];
        for (header, value) in &provider.headers {
            headers.push((header.clone(), value.replace("{account}", account)));
        }
        Ok(Request {
            method,
            url: url.replace("{account}", account),
            headers,
            body: body.map(|b| b.to_string().into_bytes()),
            timeout: None,
        })
    }

    /// The body of a chat request to `provider`, for `model`, with `key`:
    /// the provider's quirks applied, its extra fields added.
    pub fn body(
        &self,
        provider: &ProviderSpec,
        model: &str,
        key: &ProviderKey,
        request: &Value,
    ) -> Value {
        let token = provider
            .credentials(key.secret.expose())
            .map_or("", |(_, token)| token);
        merged(
            adjust(&provider.quirks, request.clone(), model, token),
            &provider.extra_body,
        )
    }

    /// Sends a Chat Completions `request` (OpenAI's shape; its `model` is
    /// ignored) to a model of `tier`, falling back until one answers.
    pub async fn chat(&self, tier: &str, request: Value) -> Result<Answer, SwitchError> {
        let needs = Needs::of(&request);
        let tries = self.plan(tier, &needs).await;
        if tries.is_empty() {
            return Err(SwitchError::NoProvider(tier.to_owned()));
        }
        let deadline = Instant::now() + BUDGET;
        let mut attempts = 0;
        // K4: the request refused by every model: the last refusal, as is.
        let mut rejected: Option<(u16, String)> = None;
        let mut rejected_models: Vec<(String, String)> = Vec::new();
        let mut last: Option<(u16, String)> = None;
        for attempt in &tries {
            let route = (attempt.provider.id.clone(), attempt.model.clone());
            if rejected_models.contains(&route) {
                continue;
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if attempts >= MAX_ATTEMPTS {
                break;
            }
            if !self.reserve(attempt, needs.reserve).await {
                continue;
            }
            attempts += 1;
            let body = self.body(attempt.provider, &attempt.model, &attempt.key, &request);
            let url = format!("{}/chat/completions", attempt.provider.base_url);
            let mut sent = match self.request(
                attempt.provider,
                &attempt.key,
                Method::Post,
                &url,
                Some(&body),
            ) {
                Ok(sent) => sent,
                Err(why) => {
                    warn!(provider = %attempt.provider.id, %why, "model key unusable");
                    self.failed(attempt, Failure::Auth, None).await;
                    continue;
                }
            };
            sent.timeout = Some(left);
            let response = match self.transport.send(sent).await {
                Ok(response) => response,
                Err(TransportError::Unreachable(error)) => {
                    warn!(provider = %attempt.provider.id, model = %attempt.model, %error, "model provider unreachable, next");
                    self.failed(attempt, Failure::Transient, None).await;
                    last = Some((502, format!("{}: {error}", attempt.provider.id)));
                    continue;
                }
                Err(TransportError::Timeout) => {
                    warn!(provider = %attempt.provider.id, model = %attempt.model, "model provider too slow, next");
                    self.failed(attempt, Failure::Transient, None).await;
                    last = Some((504, format!("{}: too slow", attempt.provider.id)));
                    break;
                }
            };
            let status = response.status;
            if response.is_success() {
                self.answered(attempt);
                return Ok(Answer {
                    provider: attempt.provider.id.clone(),
                    model: attempt.model.clone(),
                    response,
                });
            }
            let retry_after = response.header("retry-after").and_then(parse_retry_after);
            let text = response.text().await.unwrap_or_default();
            let why = Failure::classify(Some(status), &text);
            if why.rejects_request() {
                warn!(provider = %attempt.provider.id, model = %attempt.model, status, "model refused the request, next model");
                rejected_models.push(route);
                rejected = Some((status, text));
                continue;
            }
            let retry_after = retry_after.or_else(|| stated_retry(&text));
            self.failed(attempt, why, retry_after).await;
            info!(
                provider = %attempt.provider.id,
                model = %attempt.model,
                reason = %failure(status, &text),
                "model attempt failed, next"
            );
            last = Some((status, text));
        }
        if let Some((status, body)) = rejected {
            return Err(SwitchError::Rejected { status, body });
        }
        if let Some((status, body)) = last {
            return Err(SwitchError::Upstream { status, body });
        }
        Err(SwitchError::Exhausted)
    }

    /// A check of `key`: how long it took, or why it failed.
    async fn probe(&self, provider: &ProviderSpec, key: &ProviderKey) -> Result<u64, String> {
        let started = Instant::now();
        let elapsed = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let (method, url, good): (Method, String, fn(u16) -> bool) = match provider.key_check {
            KeyCheck::Skip => return Ok(0),
            KeyCheck::Ping => return self.ping(provider, key).await.map(|()| elapsed()),
            KeyCheck::List => (Method::Get, list_url(provider), |s| (200..300).contains(&s)),
            KeyCheck::Unauthorized => (Method::Get, list_url(provider), |s| s != 401 && s < 500),
            KeyCheck::Post => (
                Method::Post,
                format!("{}/chat/completions", provider.base_url),
                |s| !matches!(s, 401 | 403) && s < 500,
            ),
        };
        let mut urls = vec![url];
        if provider.key_check != KeyCheck::Post
            && let Some(fallback) = &provider.validate_fallback_url
        {
            urls.push(fallback.clone());
        }
        let body = (method == Method::Post).then(|| json!({"model": CHECK_MODEL, "messages": []}));
        let mut last = String::new();
        for url in urls {
            let mut request = self.request(provider, key, method, &url, body.as_ref())?;
            request.timeout = Some(CHECK_TIMEOUT);
            let response = self
                .transport
                .send(request)
                .await
                .map_err(|e| e.to_string())?;
            let status = response.status;
            if good(status) {
                return Ok(elapsed());
            }
            last = failure(status, &response.text().await.unwrap_or_default());
        }
        Err(last)
    }

    /// One token of the model of its smallest text tier.
    async fn ping(&self, provider: &ProviderSpec, key: &ProviderKey) -> Result<(), String> {
        let model = provider
            .model("small")
            .or_else(|| provider.model("medium"))
            .or_else(|| provider.model("large"))
            .ok_or_else(|| "no model to test".to_owned())?;
        let body = self.body(
            provider,
            model,
            key,
            &json!({
                "messages": [{ "role": "user", "content": "ping" }],
                "max_tokens": 1,
            }),
        );
        let url = format!("{}/chat/completions", provider.base_url);
        let mut request = self.request(provider, key, Method::Post, &url, Some(&body))?;
        request.timeout = Some(CHECK_TIMEOUT);
        let response = self
            .transport
            .send(request)
            .await
            .map_err(|e| e.to_string())?;
        if response.is_success() {
            return Ok(());
        }
        let status = response.status;
        Err(failure(status, &response.text().await.unwrap_or_default()))
    }
}

/// Checks every provider with a key now, then every [`CHECK_EVERY`]; reads
/// the keys again every [`RELOAD_EVERY`]. On the current Tokio runtime.
pub fn keep_checking<S, T>(switch: Arc<Switch<S, T>>)
where
    S: Store + 'static,
    T: Transport + 'static,
{
    let checks = switch.clone();
    tokio::spawn(async move {
        loop {
            checks.check_all().await;
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(RELOAD_EVERY).await;
            if let Err(error) = switch.reload().await {
                warn!(%error, "model keys not read again");
            }
        }
    });
}

fn list_url(spec: &ProviderSpec) -> String {
    spec.validate_url
        .clone()
        .unwrap_or_else(|| format!("{}/models", spec.base_url))
}

fn group(keys: Vec<ProviderKey>) -> BTreeMap<String, Vec<ProviderKey>> {
    let mut grouped: BTreeMap<String, Vec<ProviderKey>> = BTreeMap::new();
    for key in keys {
        let same = grouped.entry(key.provider.clone()).or_default();
        if !same.iter().any(|k| k.id() == key.id()) {
            same.push(key);
        }
    }
    grouped
}

/// A refusal, in a line: the status and the start of what was said.
pub fn failure(status: u16, body: &str) -> String {
    let said: String = body.trim().chars().take(200).collect();
    if said.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {said}")
    }
}

/// `body` with `extra`'s fields added (OpenRouter's `provider`…).
pub fn merged(mut body: Value, extra: &Value) -> Value {
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            body.insert(key.clone(), value.clone());
        }
    }
    body
}

#[cfg(test)]
mod tests;
