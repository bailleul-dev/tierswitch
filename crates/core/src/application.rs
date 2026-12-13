//! What the routing needs from the outside: somewhere to keep it, the
//! providers' keys and what each key used ([`RoutingStore`], [`KeyStore`],
//! [`Ledger`]), a way to reach a provider ([`Transport`]), and the time
//! ([`Clock`]).
//!
//! Each port has a reference adapter (`tierswitch-sqlite`,
//! `tierswitch-memory`, `tierswitch-reqwest`, [`SystemClock`]) and a
//! conformance suite in `tierswitch-testkit` that any other adapter runs.

use std::pin::Pin;
use std::time::Duration;

use bytes::Bytes;
use futures_core::Stream;
use futures_util::StreamExt as _;
use jiff::Timestamp;

use crate::domain::Routing;
use crate::domain::catalog::{Catalog, EmbeddingSpec, ModelSpec, ProviderSpec};
use crate::domain::discovery::Finding;
use crate::domain::failure::Cooldown;
use crate::domain::keys::{KeyId, ProviderKey};
use crate::domain::quota::Used;

/// Any underlying error.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// A storage failure: transient or fatal.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Temporary (busy database, I/O): retry with backoff.
    #[error("transient storage failure: {0}")]
    Transient(#[source] BoxError),
    /// Anything else: do not retry.
    #[error("storage failure: {0}")]
    Fatal(#[source] BoxError),
}

/// Where the routing is kept between restarts.
pub trait RoutingStore: Send + Sync {
    /// The routing last saved, if any.
    fn load(&self) -> impl Future<Output = Result<Option<Routing>, StoreError>> + Send;
    /// Replaces the routing kept.
    fn save(&self, routing: &Routing) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// Where the providers' keys are kept, several per provider.
pub trait KeyStore: Send + Sync {
    /// Every key, by provider, oldest first.
    fn keys(&self) -> impl Future<Output = Result<Vec<ProviderKey>, StoreError>> + Send;
    /// Keeps `key`; `false` when it was already there.
    fn add(&self, key: &ProviderKey) -> impl Future<Output = Result<bool, StoreError>> + Send;
    /// Forgets the key `id` of `provider`; `false` when there was none.
    fn remove(
        &self,
        provider: &str,
        id: &KeyId,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;
    /// Whether the key `id` was once taken from the environment (§2).
    fn imported(&self, id: &KeyId) -> impl Future<Output = Result<bool, StoreError>> + Send;
    /// Notes that the key `id` was taken from the environment, so that it
    /// is not taken again once removed.
    fn mark_imported(&self, id: &KeyId) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// Seals a provider's key before a store keeps it, and opens it again: a
/// store given one keeps only what [`KeySealer::seal`] made. The key's id
/// is still its own (the start of its SHA-256), not the sealed text's.
pub trait KeySealer: Send + Sync {
    /// `raw`, sealed.
    fn seal(&self, raw: &str) -> Result<String, BoxError>;
    /// What [`KeySealer::seal`] made, opened.
    fn open(&self, sealed: &str) -> Result<String, BoxError>;
}

/// What each key used, and what is left aside (K2 and K3).
pub trait Ledger: Send + Sync {
    /// What `key` of `provider` used since `since`: on `model`, or on all
    /// its models when `None`.
    fn used(
        &self,
        provider: &str,
        key: &KeyId,
        model: Option<&str>,
        since: Timestamp,
    ) -> impl Future<Output = Result<Used, StoreError>> + Send;
    /// Books one request of `tokens` on `model` of `key`, at `at`.
    fn book(
        &self,
        provider: &str,
        model: &str,
        key: &KeyId,
        at: Timestamp,
        tokens: u64,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Every cooldown kept, over or not.
    fn cooldowns(&self) -> impl Future<Output = Result<Vec<Cooldown>, StoreError>> + Send;
    /// Keeps `cooldown`, replacing one on the same provider, model and key.
    fn cool(&self, cooldown: &Cooldown) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Lifts every cooldown of `key` of `provider`.
    fn warm(
        &self,
        provider: &str,
        key: &KeyId,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Forgets what was used before `before`, and the cooldowns over at `now`.
    fn prune(
        &self,
        before: Timestamp,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// Where a project keeps its own catalogue entries, laid over the
/// compiled-in catalogue with [`Catalog::overlaid`]: a provider of its own,
/// a model the catalogue lacks, one switched off, quotas corrected.
pub trait CatalogStore: Send + Sync {
    /// The entries kept: providers by id, models and embedding models by
    /// provider and id.
    fn entries(&self) -> impl Future<Output = Result<Catalog, StoreError>> + Send;
    /// Keeps `provider`, replacing the entry of the same id.
    fn put_provider(
        &self,
        provider: &ProviderSpec,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Forgets the provider entry `id`, and its model and embedding entries;
    /// whether there was one.
    fn remove_provider(&self, id: &str) -> impl Future<Output = Result<bool, StoreError>> + Send;
    /// Keeps `model`, replacing the entry of the same provider and id.
    fn put_model(&self, model: &ModelSpec) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Forgets the model entry `id` of `provider`; whether there was one.
    fn remove_model(
        &self,
        provider: &str,
        id: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;
    /// Keeps `embedding`, replacing the entry of the same provider and id.
    fn put_embedding(
        &self,
        embedding: &EmbeddingSpec,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
    /// Forgets the embedding entry `id` of `provider`; whether there was one.
    fn remove_embedding(
        &self,
        provider: &str,
        id: &str,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;
}

/// Where what a probe of the providers found is kept: one finding per
/// provider and model, the latest. See
/// [`effective`](crate::domain::discovery::effective).
pub trait FindingStore: Send + Sync {
    /// Every finding, by provider then model.
    fn findings(&self) -> impl Future<Output = Result<Vec<Finding>, StoreError>> + Send;
    /// Keeps `finding`, replacing the one of the same provider and model.
    fn record_finding(
        &self,
        finding: &Finding,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
}

/// How a request is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
}

/// A request to a provider.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    /// How.
    pub method: Method,
    /// Where, in full.
    pub url: String,
    /// Its headers, `Authorization` included.
    pub headers: Vec<(String, String)>,
    /// A JSON body, if any; sent with `Content-Type: application/json`.
    pub body: Option<Vec<u8>>,
    /// How long it may take until its answer starts; `None`: no limit.
    pub timeout: Option<Duration>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the headers: they hold the key.
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// A response's body, as it comes.
pub type Body = Pin<Box<dyn Stream<Item = Result<Bytes, TransportError>> + Send>>;

/// A provider's response: its status and headers, its body as a stream.
pub struct Response {
    /// The HTTP status.
    pub status: u16,
    /// Its headers, names in lower case.
    pub headers: Vec<(String, String)>,
    /// Its body.
    pub body: Body,
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}

impl Response {
    /// A response whose body is `body`, whole.
    pub fn whole(status: u16, headers: Vec<(String, String)>, body: impl Into<Bytes>) -> Self {
        let body: Bytes = body.into();
        Self {
            status,
            headers,
            body: Box::pin(futures_util::stream::once(async move { Ok(body) })),
        }
    }

    /// The first header `name`, case ignored.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Whether the status is a success.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The whole body, read to its end.
    pub async fn bytes(mut self) -> Result<Vec<u8>, TransportError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.body.next().await {
            out.extend_from_slice(&chunk?);
        }
        Ok(out)
    }

    /// The whole body as text; what is not UTF-8 is replaced.
    pub async fn text(self) -> Result<String, TransportError> {
        Ok(String::from_utf8_lossy(&self.bytes().await?).into_owned())
    }
}

/// Why a request got no response.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// The provider could not be reached, or the connection broke.
    #[error("unreachable: {0}")]
    Unreachable(String),
    /// It took longer than the request's timeout.
    #[error("timed out")]
    Timeout,
}

/// How a request reaches a provider.
pub trait Transport: Send + Sync {
    /// Sends `request`; the response as soon as its headers came. Any HTTP
    /// status is a response, not an error.
    fn send(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<Response, TransportError>> + Send;
}

/// What time it is.
pub trait Clock: Send + Sync {
    /// Now.
    fn now(&self) -> Timestamp;
}

/// The system's clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}
