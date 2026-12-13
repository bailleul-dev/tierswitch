//! The Postgres store with a [`KeySealer`]: the conformance suites again,
//! and what is kept in the table, on the database `TIERSWITCH_POSTGRES_URL`
//! names, each test in a schema of its own.

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use jiff::Timestamp;
use tierswitch_core::application::{BoxError, KeySealer, KeyStore};
use tierswitch_core::domain::keys::ProviderKey;
use tierswitch_postgres::{PgConnectOptions, PostgresStore};

/// Not a cipher: enough to tell sealed text from a key, and a wrong sealer
/// from the right one.
struct Shifting(u8);

impl KeySealer for Shifting {
    fn seal(&self, raw: &str) -> Result<String, BoxError> {
        let shifted: Vec<u8> = raw.bytes().map(|b| b.wrapping_add(self.0)).collect();
        Ok(format!("sealed:{}:{}", self.0, hex(&shifted)))
    }

    fn open(&self, sealed: &str) -> Result<String, BoxError> {
        let rest = sealed
            .strip_prefix(&format!("sealed:{}:", self.0))
            .ok_or("not sealed by this sealer")?;
        let bytes: Vec<u8> = (0..rest.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&rest[i..i + 2], 16).map(|b| b.wrapping_sub(self.0)))
            .collect::<Result<_, _>>()?;
        Ok(String::from_utf8(bytes)?)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn schema() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        "sealing_{}_{}_{}",
        std::process::id(),
        Timestamp::now().as_millisecond(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

async fn open(schema: &str) -> PostgresStore {
    let url = std::env::var("TIERSWITCH_POSTGRES_URL")
        .expect("TIERSWITCH_POSTGRES_URL names a database to test against");
    let options = PgConnectOptions::from_str(&url).expect("a Postgres URL");
    PostgresStore::open_in(options, schema)
        .await
        .expect("a store")
}

async fn sealed() -> PostgresStore {
    open(&schema())
        .await
        .sealing(Arc::new(Shifting(7)))
        .await
        .expect("a sealed store")
}

mod sealed_store {
    use super::*;

    tierswitch_testkit::conformance_tests!(sealed().await);
}

async fn kept(store: &PostgresStore) -> Vec<(String, String, bool)> {
    sqlx::query_as("SELECT id, secret, sealed FROM provider_keys ORDER BY id")
        .fetch_all(store.pool())
        .await
        .expect("the rows")
}

#[test]
fn keys_are_kept_sealed_and_known_by_their_own_id() {
    tierswitch_testkit::block_on(async {
        let schema = schema();
        let now = Timestamp::now();
        let before = ProviderKey::new("groq", "gsk_kept_before_sealing_0001", now).unwrap();
        let after = ProviderKey::new("groq", "gsk_added_once_sealed_00002", now).unwrap();

        let plain = open(&schema).await;
        assert!(plain.add(&before).await.unwrap());
        assert_eq!(kept(&plain).await[0].1, before.secret.expose());

        // The key kept as it was is sealed now; a new one is sealed too.
        let store = open(&schema)
            .await
            .sealing(Arc::new(Shifting(7)))
            .await
            .unwrap();
        assert!(store.add(&after).await.unwrap());
        assert!(!store.add(&after).await.unwrap(), "known by its own id");
        for (id, secret, sealed) in kept(&store).await {
            assert!(sealed);
            assert!(secret.starts_with("sealed:7:"));
            assert!(!secret.contains("gsk_"));
            assert!(id == before.id().as_str() || id == after.id().as_str());
        }
        let mut keys = store.keys().await.unwrap();
        keys.sort_by_key(|k| k.id());
        let mut expected = vec![before.clone(), after.clone()];
        expected.sort_by_key(|k| k.id());
        assert_eq!(keys, expected);
        assert!(store.remove("groq", &before.id()).await.unwrap());

        // Without its sealer, or with another, the keys are not read.
        assert!(open(&schema).await.keys().await.is_err());
        let wrong = open(&schema)
            .await
            .sealing(Arc::new(Shifting(9)))
            .await
            .unwrap();
        assert!(wrong.keys().await.is_err());
    });
}
