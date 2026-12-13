//! The reqwest transport against the transport conformance suite.

tierswitch_testkit::transport_conformance_tests!(
    tierswitch_reqwest::ReqwestTransport::new("tierswitch-test").expect("a client")
);
