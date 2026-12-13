//! The SQLite store against the store conformance suite.

tierswitch_testkit::conformance_tests!(
    tierswitch_sqlite::SqliteStore::open_in_memory()
        .await
        .expect("in-memory database")
);
tierswitch_testkit::catalog_conformance_tests!(
    tierswitch_sqlite::SqliteStore::open_in_memory()
        .await
        .expect("in-memory database")
);
