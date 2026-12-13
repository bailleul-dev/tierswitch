//! The in-memory store against the store conformance suite.

tierswitch_testkit::conformance_tests!(tierswitch_memory::MemoryStore::new());
tierswitch_testkit::catalog_conformance_tests!(tierswitch_memory::MemoryStore::new());
