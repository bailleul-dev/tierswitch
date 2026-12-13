//! The Postgres store against the conformance suites, each test in a
//! schema of its own, on the database `TIERSWITCH_POSTGRES_URL` names.

use std::str::FromStr;
use std::sync::atomic::{AtomicU32, Ordering};

use tierswitch_postgres::{PgConnectOptions, PostgresStore};

async fn fresh() -> PostgresStore {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let url = std::env::var("TIERSWITCH_POSTGRES_URL")
        .expect("TIERSWITCH_POSTGRES_URL names a database to test against");
    let options = PgConnectOptions::from_str(&url).expect("a Postgres URL");
    let schema = format!(
        "conformance_{}_{}_{}",
        std::process::id(),
        jiff::Timestamp::now().as_millisecond(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    PostgresStore::open_in(options, &schema)
        .await
        .expect("a store")
}

tierswitch_testkit::conformance_tests!(fresh().await);
tierswitch_testkit::catalog_conformance_tests!(fresh().await);

#[test]
fn a_schema_is_an_identifier() {
    tierswitch_testkit::block_on(async {
        let options = PgConnectOptions::new();
        for wrong in ["", "Robine", "a-b", "x; DROP TABLE t", "1st"] {
            assert!(
                PostgresStore::open_in(options.clone(), wrong)
                    .await
                    .is_err(),
                "{wrong}"
            );
        }
    });
}
