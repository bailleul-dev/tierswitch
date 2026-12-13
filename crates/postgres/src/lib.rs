//! # tierswitch-postgres
//!
//! The reference [`RoutingStore`], [`KeyStore`], [`Ledger`],
//! [`CatalogStore`] and [`FindingStore`] adapter, on Postgres: the routing
//! of language model providers, their keys, what each key used and what is
//! left aside, a project's own catalogue entries and what a probe found.
//!
//! Its tables live in a schema of their own (`tierswitch` unless told
//! otherwise), its migrations' record included, so that it can share a
//! database with a project's tables. Several switches may share one store.
//!
//! Keys are kept as they are, unless the store is given a [`KeySealer`]
//! ([`PostgresStore::sealing`]): it then keeps them sealed, and seals those
//! it kept as they were. Either way, give the store its own role, and
//! protect the database (TLS, encryption at rest, backups) accordingly.

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use sqlx::PgPool;
pub use sqlx::postgres::PgConnectOptions;
use sqlx::postgres::PgPoolOptions;
use tierswitch_core::application::{
    BoxError, CatalogStore, FindingStore, KeySealer, KeyStore, Ledger, RoutingStore, StoreError,
};
use tierswitch_core::domain::Routing;
use tierswitch_core::domain::catalog::{Catalog, EmbeddingSpec, ModelSpec, ProviderSpec};
use tierswitch_core::domain::discovery::{Finding, Verdict};
use tierswitch_core::domain::failure::Cooldown;
use tierswitch_core::domain::keys::{KeyId, ProviderKey, Secret};
use tierswitch_core::domain::quota::Used;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

/// The schema the store's tables live in, unless told otherwise.
pub const DEFAULT_SCHEMA: &str = "tierswitch";

/// The store, backed by a Postgres database.
#[derive(Clone)]
pub struct PostgresStore {
    pool: PgPool,
    sealer: Option<Arc<dyn KeySealer>>,
}

impl std::fmt::Debug for PostgresStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresStore")
            .field("pool", &self.pool)
            .field("sealed", &self.sealer.is_some())
            .finish()
    }
}

impl PostgresStore {
    /// Connects to the database `options` name, its tables in the
    /// [`DEFAULT_SCHEMA`], and brings them up to date.
    pub async fn open(options: PgConnectOptions) -> Result<Self, StoreError> {
        Self::open_in(options, DEFAULT_SCHEMA).await
    }

    /// Connects to the database `options` name, its tables in `schema`
    /// (created if missing; lowercase letters, digits and `_` only), and
    /// brings them up to date.
    pub async fn open_in(options: PgConnectOptions, schema: &str) -> Result<Self, StoreError> {
        if schema.is_empty()
            || !schema
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            || schema.starts_with(|c: char| c.is_ascii_digit())
        {
            return Err(fatal("a schema is lowercase letters, digits and _"));
        }
        let setup = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(10))
            .connect_with(options.clone())
            .await
            .map_err(classify)?;
        // The name is checked above: it can only be an identifier.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA IF NOT EXISTS {schema}"
        )))
        .execute(&setup)
        .await
        .map_err(classify)?;
        setup.close().await;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .acquire_timeout(Duration::from_secs(10))
            .connect_with(options.options([("search_path", schema)]))
            .await
            .map_err(classify)?;
        Self::migrated(pool).await
    }

    /// A store on `pool`, whose connections' `search_path` names the schema
    /// its tables live in; they are brought up to date.
    pub async fn with_pool(pool: PgPool) -> Result<Self, StoreError> {
        Self::migrated(pool).await
    }

    async fn migrated(pool: PgPool) -> Result<Self, StoreError> {
        MIGRATOR
            .run(&pool)
            .await
            .map_err(|e| StoreError::Fatal(Box::new(e)))?;
        Ok(Self { pool, sealer: None })
    }

    /// The store, keeping keys sealed by `sealer`: the keys it kept as they
    /// were are sealed now. Opening sealed keys needs the same sealer, or
    /// one that opens what it sealed.
    pub async fn sealing(mut self, sealer: Arc<dyn KeySealer>) -> Result<Self, StoreError> {
        let plain: Vec<(String, String, String)> =
            sqlx::query_as("SELECT provider, id, secret FROM provider_keys WHERE NOT sealed")
                .fetch_all(&self.pool)
                .await
                .map_err(classify)?;
        for (provider, id, secret) in plain {
            let sealed = sealer.seal(&secret).map_err(StoreError::Fatal)?;
            sqlx::query(
                "UPDATE provider_keys SET secret = $3, sealed = TRUE \
                 WHERE provider = $1 AND id = $2 AND NOT sealed",
            )
            .bind(&provider)
            .bind(&id)
            .bind(sealed)
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        }
        self.sealer = Some(sealer);
        Ok(self)
    }

    /// The pool, to close it.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

impl RoutingStore for PostgresStore {
    async fn load(&self) -> Result<Option<Routing>, StoreError> {
        let document: Option<String> =
            sqlx::query_scalar("SELECT document::text FROM routing WHERE id = 1")
                .fetch_optional(&self.pool)
                .await
                .map_err(classify)?;
        document
            .map(|d| serde_json::from_str(&d).map_err(|e| StoreError::Fatal(Box::new(e))))
            .transpose()
    }

    async fn save(&self, routing: &Routing) -> Result<(), StoreError> {
        let document =
            serde_json::to_string(routing).map_err(|e| StoreError::Fatal(Box::new(e)))?;
        sqlx::query(
            "INSERT INTO routing (id, document) VALUES (1, $1::jsonb) \
             ON CONFLICT (id) DO UPDATE SET document = excluded.document",
        )
        .bind(document)
        .execute(&self.pool)
        .await
        .map_err(classify)?;
        Ok(())
    }
}

impl KeyStore for PostgresStore {
    async fn keys(&self) -> Result<Vec<ProviderKey>, StoreError> {
        let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
            "SELECT provider, secret, added_at, sealed FROM provider_keys \
             ORDER BY provider, added_at, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify)?;
        rows.into_iter()
            .map(|(provider, secret, added_at, sealed)| {
                let raw = match (sealed, &self.sealer) {
                    (false, _) => secret,
                    (true, Some(sealer)) => sealer.open(&secret).map_err(StoreError::Fatal)?,
                    (true, None) => {
                        return Err(fatal("the keys are sealed: give the store its sealer"));
                    }
                };
                Ok(ProviderKey {
                    provider,
                    secret: Secret::new(&raw).ok_or_else(|| fatal("an empty key is kept"))?,
                    added_at: added_at
                        .parse()
                        .map_err(|e| StoreError::Fatal(Box::new(e)))?,
                })
            })
            .collect()
    }

    async fn add(&self, key: &ProviderKey) -> Result<bool, StoreError> {
        let secret = match &self.sealer {
            Some(sealer) => sealer
                .seal(key.secret.expose())
                .map_err(StoreError::Fatal)?,
            None => key.secret.expose().to_owned(),
        };
        let done = sqlx::query(
            "INSERT INTO provider_keys (provider, id, secret, added_at, sealed) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (provider, id) DO NOTHING",
        )
        .bind(&key.provider)
        .bind(key.id().as_str())
        .bind(secret)
        .bind(key.added_at.to_string())
        .bind(self.sealer.is_some())
        .execute(&self.pool)
        .await
        .map_err(classify)?;
        Ok(done.rows_affected() == 1)
    }

    async fn remove(&self, provider: &str, id: &KeyId) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await.map_err(classify)?;
        let done = sqlx::query("DELETE FROM provider_keys WHERE provider = $1 AND id = $2")
            .bind(provider)
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(classify)?;
        sqlx::query("DELETE FROM key_cooldowns WHERE provider = $1 AND key_id = $2")
            .bind(provider)
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(classify)?;
        tx.commit().await.map_err(classify)?;
        Ok(done.rows_affected() == 1)
    }

    async fn imported(&self, id: &KeyId) -> Result<bool, StoreError> {
        let found: Option<String> =
            sqlx::query_scalar("SELECT id FROM imported_keys WHERE id = $1")
                .bind(id.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(classify)?;
        Ok(found.is_some())
    }

    async fn mark_imported(&self, id: &KeyId) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO imported_keys (id) VALUES ($1) ON CONFLICT (id) DO NOTHING")
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        Ok(())
    }
}

impl Ledger for PostgresStore {
    async fn used(
        &self,
        provider: &str,
        key: &KeyId,
        model: Option<&str>,
        since: Timestamp,
    ) -> Result<Used, StoreError> {
        let (requests, tokens): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(tokens), 0)::bigint FROM key_usage \
             WHERE provider = $1 AND key_id = $2 AND at > $3 AND ($4::text IS NULL OR model = $5)",
        )
        .bind(provider)
        .bind(key.as_str())
        .bind(since.as_millisecond())
        .bind(model)
        .bind(model)
        .fetch_one(&self.pool)
        .await
        .map_err(classify)?;
        Ok(Used {
            requests: u64::try_from(requests).unwrap_or(0),
            tokens: u64::try_from(tokens).unwrap_or(0),
        })
    }

    async fn book(
        &self,
        provider: &str,
        model: &str,
        key: &KeyId,
        at: Timestamp,
        tokens: u64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO key_usage (at, provider, model, key_id, tokens) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(at.as_millisecond())
        .bind(provider)
        .bind(model)
        .bind(key.as_str())
        .bind(i64::try_from(tokens).unwrap_or(i64::MAX))
        .execute(&self.pool)
        .await
        .map_err(classify)?;
        Ok(())
    }

    async fn cooldowns(&self) -> Result<Vec<Cooldown>, StoreError> {
        let rows: Vec<(String, String, String, i64, String)> = sqlx::query_as(
            "SELECT provider, model, key_id, until, reason FROM key_cooldowns \
             ORDER BY provider, key_id, model",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify)?;
        rows.into_iter()
            .map(|(provider, model, key, until, reason)| {
                Ok(Cooldown {
                    provider,
                    model: (!model.is_empty()).then_some(model),
                    key: KeyId::parse(&key).ok_or_else(|| fatal("a key id is malformed"))?,
                    until: Timestamp::from_millisecond(until)
                        .map_err(|e| StoreError::Fatal(Box::new(e)))?,
                    reason,
                })
            })
            .collect()
    }

    async fn cool(&self, cooldown: &Cooldown) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO key_cooldowns (provider, model, key_id, until, reason) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (provider, model, key_id) \
             DO UPDATE SET until = excluded.until, reason = excluded.reason",
        )
        .bind(&cooldown.provider)
        .bind(cooldown.model.as_deref().unwrap_or(""))
        .bind(cooldown.key.as_str())
        .bind(cooldown.until.as_millisecond())
        .bind(&cooldown.reason)
        .execute(&self.pool)
        .await
        .map_err(classify)?;
        Ok(())
    }

    async fn warm(&self, provider: &str, key: &KeyId) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM key_cooldowns WHERE provider = $1 AND key_id = $2")
            .bind(provider)
            .bind(key.as_str())
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        Ok(())
    }

    async fn prune(&self, before: Timestamp, now: Timestamp) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM key_usage WHERE at < $1")
            .bind(before.as_millisecond())
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        sqlx::query("DELETE FROM key_cooldowns WHERE until <= $1")
            .bind(now.as_millisecond())
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        Ok(())
    }
}

impl CatalogStore for PostgresStore {
    async fn entries(&self) -> Result<Catalog, StoreError> {
        let providers: Vec<String> =
            sqlx::query_scalar("SELECT document::text FROM catalog_providers ORDER BY id")
                .fetch_all(&self.pool)
                .await
                .map_err(classify)?;
        let models: Vec<String> =
            sqlx::query_scalar("SELECT document::text FROM catalog_models ORDER BY provider, id")
                .fetch_all(&self.pool)
                .await
                .map_err(classify)?;
        let embeddings: Vec<String> = sqlx::query_scalar(
            "SELECT document::text FROM catalog_embeddings ORDER BY provider, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify)?;
        Ok(Catalog {
            providers: read_all(&providers)?,
            models: read_all(&models)?,
            embeddings: read_all(&embeddings)?,
        })
    }

    async fn put_provider(&self, provider: &ProviderSpec) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO catalog_providers (id, document) VALUES ($1, $2::jsonb) \
             ON CONFLICT (id) DO UPDATE SET document = excluded.document",
        )
        .bind(&provider.id)
        .bind(written(provider)?)
        .execute(&self.pool)
        .await
        .map_err(classify)?;
        Ok(())
    }

    async fn remove_provider(&self, id: &str) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await.map_err(classify)?;
        let done = sqlx::query("DELETE FROM catalog_providers WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(classify)?;
        for table in [Entries::Models, Entries::Embeddings] {
            sqlx::query(table.remove_all())
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(classify)?;
        }
        tx.commit().await.map_err(classify)?;
        Ok(done.rows_affected() == 1)
    }

    async fn put_model(&self, model: &ModelSpec) -> Result<(), StoreError> {
        self.put_entry(Entries::Models, &model.provider, &model.id, written(model)?)
            .await
    }

    async fn remove_model(&self, provider: &str, id: &str) -> Result<bool, StoreError> {
        self.remove_entry(Entries::Models, provider, id).await
    }

    async fn put_embedding(&self, embedding: &EmbeddingSpec) -> Result<(), StoreError> {
        self.put_entry(
            Entries::Embeddings,
            &embedding.provider,
            &embedding.id,
            written(embedding)?,
        )
        .await
    }

    async fn remove_embedding(&self, provider: &str, id: &str) -> Result<bool, StoreError> {
        self.remove_entry(Entries::Embeddings, provider, id).await
    }
}

/// The tables of model and embedding entries.
#[derive(Clone, Copy)]
enum Entries {
    Models,
    Embeddings,
}

impl Entries {
    fn put(self) -> &'static str {
        match self {
            Self::Models => {
                "INSERT INTO catalog_models (provider, id, document) VALUES ($1, $2, $3::jsonb) \
                 ON CONFLICT (provider, id) DO UPDATE SET document = excluded.document"
            }
            Self::Embeddings => {
                "INSERT INTO catalog_embeddings (provider, id, document) VALUES ($1, $2, $3::jsonb) \
                 ON CONFLICT (provider, id) DO UPDATE SET document = excluded.document"
            }
        }
    }

    fn remove(self) -> &'static str {
        match self {
            Self::Models => "DELETE FROM catalog_models WHERE provider = $1 AND id = $2",
            Self::Embeddings => "DELETE FROM catalog_embeddings WHERE provider = $1 AND id = $2",
        }
    }

    fn remove_all(self) -> &'static str {
        match self {
            Self::Models => "DELETE FROM catalog_models WHERE provider = $1",
            Self::Embeddings => "DELETE FROM catalog_embeddings WHERE provider = $1",
        }
    }
}

impl PostgresStore {
    async fn put_entry(
        &self,
        table: Entries,
        provider: &str,
        id: &str,
        document: String,
    ) -> Result<(), StoreError> {
        sqlx::query(table.put())
            .bind(provider)
            .bind(id)
            .bind(document)
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        Ok(())
    }

    async fn remove_entry(
        &self,
        table: Entries,
        provider: &str,
        id: &str,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(table.remove())
            .bind(provider)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        Ok(done.rows_affected() == 1)
    }
}

impl FindingStore for PostgresStore {
    async fn findings(&self) -> Result<Vec<Finding>, StoreError> {
        let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT provider, model, verdict::text, checked_at FROM model_findings \
             ORDER BY provider, model",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify)?;
        rows.into_iter()
            .map(|(provider, model, verdict, checked_at)| {
                Ok(Finding {
                    provider,
                    model,
                    verdict: read::<Verdict>(&verdict)?,
                    checked_at: Timestamp::from_millisecond(checked_at)
                        .map_err(|e| StoreError::Fatal(Box::new(e)))?,
                })
            })
            .collect()
    }

    async fn record_finding(&self, finding: &Finding) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO model_findings (provider, model, verdict, checked_at) \
             VALUES ($1, $2, $3::jsonb, $4) ON CONFLICT (provider, model) \
             DO UPDATE SET verdict = excluded.verdict, checked_at = excluded.checked_at",
        )
        .bind(&finding.provider)
        .bind(&finding.model)
        .bind(written(&finding.verdict)?)
        .bind(finding.checked_at.as_millisecond())
        .execute(&self.pool)
        .await
        .map_err(classify)?;
        Ok(())
    }
}

fn written(value: &impl serde::Serialize) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|e| StoreError::Fatal(Box::new(e)))
}

fn read<T: serde::de::DeserializeOwned>(document: &str) -> Result<T, StoreError> {
    serde_json::from_str(document).map_err(|e| StoreError::Fatal(Box::new(e)))
}

fn read_all<T: serde::de::DeserializeOwned>(documents: &[String]) -> Result<Vec<T>, StoreError> {
    documents.iter().map(|d| read(d)).collect()
}

fn fatal(message: &str) -> StoreError {
    StoreError::Fatal(message.to_owned().into())
}

fn classify(error: sqlx::Error) -> StoreError {
    let transient = match &error {
        sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) => true,
        // A serialization failure, a deadlock, a connection lost, too many
        // connections, the server shutting down.
        sqlx::Error::Database(db) => db.code().is_some_and(|code| {
            matches!(&*code, "40001" | "40P01" | "53300" | "57P01" | "57P03")
                || code.starts_with("08")
        }),
        _ => false,
    };
    let error: BoxError = Box::new(error);
    if transient {
        StoreError::Transient(error)
    } else {
        StoreError::Fatal(error)
    }
}
