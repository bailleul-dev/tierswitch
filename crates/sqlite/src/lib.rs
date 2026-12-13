//! # tierswitch-sqlite
//!
//! The reference [`RoutingStore`], [`KeyStore`], [`Ledger`],
//! [`CatalogStore`] and [`FindingStore`] adapter, on SQLite: the routing of
//! language model providers, kept as one JSON document, their keys, what
//! each key used and what is left aside, a project's own catalogue entries
//! and what a probe found.
//!
//! Keys are kept as they are: open a database encrypted at rest (SQLCipher,
//! through the options you pass) unless the file is otherwise protected.

use std::str::FromStr;
use std::time::Duration;

use jiff::Timestamp;
use sqlx::SqlitePool;
pub use sqlx::sqlite::SqliteConnectOptions;
use sqlx::sqlite::SqlitePoolOptions;
use tierswitch_core::application::{
    BoxError, CatalogStore, FindingStore, KeyStore, Ledger, RoutingStore, StoreError,
};
use tierswitch_core::domain::Routing;
use tierswitch_core::domain::catalog::{Catalog, EmbeddingSpec, ModelSpec, ProviderSpec};
use tierswitch_core::domain::discovery::{Finding, Verdict};
use tierswitch_core::domain::failure::Cooldown;
use tierswitch_core::domain::keys::{KeyId, ProviderKey, Secret};
use tierswitch_core::domain::quota::Used;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

/// The store, backed by a SQLite database.
#[derive(Debug, Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    /// Opens the database `options` name (creating it if they say so,
    /// with its key if they hold one), and brings its schema up to date.
    pub async fn open(options: SqliteConnectOptions) -> Result<Self, StoreError> {
        let options = options.busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .map_err(classify)?;
        Self::migrated(pool).await
    }

    /// A private in-memory database, for tests.
    pub async fn open_in_memory() -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:").map_err(classify)?;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await
            .map_err(classify)?;
        Self::migrated(pool).await
    }

    /// A store on `pool`, its schema brought up to date.
    pub async fn with_pool(pool: SqlitePool) -> Result<Self, StoreError> {
        Self::migrated(pool).await
    }

    async fn migrated(pool: SqlitePool) -> Result<Self, StoreError> {
        MIGRATOR
            .run(&pool)
            .await
            .map_err(|e| StoreError::Fatal(Box::new(e)))?;
        Ok(Self { pool })
    }
}

impl RoutingStore for SqliteStore {
    async fn load(&self) -> Result<Option<Routing>, StoreError> {
        let document: Option<String> =
            sqlx::query_scalar("SELECT document FROM routing WHERE id = 1")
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
            "INSERT INTO routing (id, document) VALUES (1, ?) \
             ON CONFLICT (id) DO UPDATE SET document = excluded.document",
        )
        .bind(document)
        .execute(&self.pool)
        .await
        .map_err(classify)?;
        Ok(())
    }
}

impl KeyStore for SqliteStore {
    async fn keys(&self) -> Result<Vec<ProviderKey>, StoreError> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT provider, secret, added_at FROM provider_keys \
             ORDER BY provider, added_at, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify)?;
        rows.into_iter()
            .map(|(provider, secret, added_at)| {
                Ok(ProviderKey {
                    provider,
                    secret: Secret::new(&secret).ok_or_else(|| fatal("an empty key is kept"))?,
                    added_at: added_at
                        .parse()
                        .map_err(|e| StoreError::Fatal(Box::new(e)))?,
                })
            })
            .collect()
    }

    async fn add(&self, key: &ProviderKey) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "INSERT INTO provider_keys (provider, id, secret, added_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT (provider, id) DO NOTHING",
        )
        .bind(&key.provider)
        .bind(key.id().as_str())
        .bind(key.secret.expose())
        .bind(key.added_at.to_string())
        .execute(&self.pool)
        .await
        .map_err(classify)?;
        Ok(done.rows_affected() == 1)
    }

    async fn remove(&self, provider: &str, id: &KeyId) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await.map_err(classify)?;
        let done = sqlx::query("DELETE FROM provider_keys WHERE provider = ? AND id = ?")
            .bind(provider)
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(classify)?;
        sqlx::query("DELETE FROM key_cooldowns WHERE provider = ? AND key_id = ?")
            .bind(provider)
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(classify)?;
        tx.commit().await.map_err(classify)?;
        Ok(done.rows_affected() == 1)
    }

    async fn imported(&self, id: &KeyId) -> Result<bool, StoreError> {
        let found: Option<String> = sqlx::query_scalar("SELECT id FROM imported_keys WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(classify)?;
        Ok(found.is_some())
    }

    async fn mark_imported(&self, id: &KeyId) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO imported_keys (id) VALUES (?) ON CONFLICT (id) DO NOTHING")
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        Ok(())
    }
}

impl Ledger for SqliteStore {
    async fn used(
        &self,
        provider: &str,
        key: &KeyId,
        model: Option<&str>,
        since: Timestamp,
    ) -> Result<Used, StoreError> {
        let (requests, tokens): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(tokens), 0) FROM key_usage \
             WHERE provider = ? AND key_id = ? AND at > ? AND (? IS NULL OR model = ?)",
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
            "INSERT INTO key_usage (at, provider, model, key_id, tokens) VALUES (?, ?, ?, ?, ?)",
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
             VALUES (?, ?, ?, ?, ?) ON CONFLICT (provider, model, key_id) \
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
        sqlx::query("DELETE FROM key_cooldowns WHERE provider = ? AND key_id = ?")
            .bind(provider)
            .bind(key.as_str())
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        Ok(())
    }

    async fn prune(&self, before: Timestamp, now: Timestamp) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM key_usage WHERE at < ?")
            .bind(before.as_millisecond())
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        sqlx::query("DELETE FROM key_cooldowns WHERE until <= ?")
            .bind(now.as_millisecond())
            .execute(&self.pool)
            .await
            .map_err(classify)?;
        Ok(())
    }
}

impl CatalogStore for SqliteStore {
    async fn entries(&self) -> Result<Catalog, StoreError> {
        let providers: Vec<String> =
            sqlx::query_scalar("SELECT document FROM catalog_providers ORDER BY id")
                .fetch_all(&self.pool)
                .await
                .map_err(classify)?;
        let models: Vec<String> =
            sqlx::query_scalar("SELECT document FROM catalog_models ORDER BY provider, id")
                .fetch_all(&self.pool)
                .await
                .map_err(classify)?;
        let embeddings: Vec<String> =
            sqlx::query_scalar("SELECT document FROM catalog_embeddings ORDER BY provider, id")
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
            "INSERT INTO catalog_providers (id, document) VALUES (?, ?) \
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
        let done = sqlx::query("DELETE FROM catalog_providers WHERE id = ?")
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
                "INSERT INTO catalog_models (provider, id, document) VALUES (?, ?, ?) \
                 ON CONFLICT (provider, id) DO UPDATE SET document = excluded.document"
            }
            Self::Embeddings => {
                "INSERT INTO catalog_embeddings (provider, id, document) VALUES (?, ?, ?) \
                 ON CONFLICT (provider, id) DO UPDATE SET document = excluded.document"
            }
        }
    }

    fn remove(self) -> &'static str {
        match self {
            Self::Models => "DELETE FROM catalog_models WHERE provider = ? AND id = ?",
            Self::Embeddings => "DELETE FROM catalog_embeddings WHERE provider = ? AND id = ?",
        }
    }

    fn remove_all(self) -> &'static str {
        match self {
            Self::Models => "DELETE FROM catalog_models WHERE provider = ?",
            Self::Embeddings => "DELETE FROM catalog_embeddings WHERE provider = ?",
        }
    }
}

impl SqliteStore {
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

impl FindingStore for SqliteStore {
    async fn findings(&self) -> Result<Vec<Finding>, StoreError> {
        let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT provider, model, verdict, checked_at FROM model_findings \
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
             VALUES (?, ?, ?, ?) ON CONFLICT (provider, model) \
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
        sqlx::Error::Database(db) => db
            .code()
            .and_then(|code| code.parse::<i32>().ok())
            // SQLITE_BUSY, SQLITE_LOCKED.
            .is_some_and(|code| matches!(code & 0xff, 5 | 6)),
        _ => false,
    };
    let error: BoxError = Box::new(error);
    if transient {
        StoreError::Transient(error)
    } else {
        StoreError::Fatal(error)
    }
}
