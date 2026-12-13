//! # tierswitch-testkit
//!
//! The conformance suites of tierswitch's ports, which every adapter runs,
//! the reference ones and yours:
//!
//! - [`conformance_tests!`]: [`RoutingStore`], [`KeyStore`] and [`Ledger`];
//! - [`catalog_conformance_tests!`]: [`CatalogStore`] and [`FindingStore`],
//!   for a store that keeps a catalogue;
//! - [`transport_conformance_tests!`]: [`Transport`], against a local
//!   server it starts.
//!
//! ```ignore
//! tierswitch_testkit::conformance_tests!(MyStore::open().await.unwrap());
//! tierswitch_testkit::catalog_conformance_tests!(MyStore::open().await.unwrap());
//! tierswitch_testkit::transport_conformance_tests!(MyTransport::new());
//! ```
//!
//! And fakes to test a runtime with: [`FakeTransport`], [`FakeClock`].
//!
//! [`RoutingStore`]: tierswitch_core::application::RoutingStore
//! [`KeyStore`]: tierswitch_core::application::KeyStore
//! [`Ledger`]: tierswitch_core::application::Ledger
//! [`CatalogStore`]: tierswitch_core::application::CatalogStore
//! [`FindingStore`]: tierswitch_core::application::FindingStore
//! [`Transport`]: tierswitch_core::application::Transport

mod fakes;
pub mod scenarios;
pub mod transport;

pub use fakes::{FakeClock, FakeTransport};

/// Runs a scenario on a single-threaded Tokio runtime.
#[doc(hidden)]
pub fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("invariant: a current-thread runtime can always be built")
        .block_on(future)
}

/// Expands to one `#[test]` per store scenario, each on a fresh store built
/// by `$make` (which may `.await`).
#[macro_export]
macro_rules! conformance_tests {
    ($make:expr) => {
        $crate::conformance_tests!(@each $make;
            a_new_store_holds_no_routing,
            the_routing_saved_is_the_routing_loaded,
            saving_again_replaces,
            keys_are_kept_several_per_provider,
            a_key_removed_is_gone_but_its_import_remembered,
            usage_is_counted_by_key_model_and_window,
            cooldowns_are_kept_replaced_and_lifted
        );
    };
    (@each $make:expr; $($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                $crate::block_on(async { $crate::scenarios::$name($make).await });
            }
        )*
    };
}

/// Expands to one `#[test]` per catalogue and findings scenario, each on a
/// fresh store built by `$make` (which may `.await`).
#[macro_export]
macro_rules! catalog_conformance_tests {
    ($make:expr) => {
        $crate::conformance_tests!(@each $make;
            a_new_store_holds_no_entries_nor_findings,
            entries_are_kept_whole_and_replaced,
            a_provider_removed_takes_its_entries_with_it,
            findings_are_kept_one_per_model
        );
    };
}

/// Expands to one `#[test]` per transport scenario, each with a transport
/// built by `$make` (which may `.await`).
#[macro_export]
macro_rules! transport_conformance_tests {
    ($make:expr) => {
        $crate::transport_conformance_tests!(@each $make;
            a_response_comes_with_its_status_headers_and_body,
            the_request_reaches_the_provider_as_sent,
            an_http_error_is_a_response_not_an_error,
            a_body_comes_as_it_is_streamed,
            a_closed_port_is_unreachable,
            a_slow_provider_times_out
        );
    };
    (@each $make:expr; $($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                $crate::block_on(async { $crate::transport::$name($make).await });
            }
        )*
    };
}
