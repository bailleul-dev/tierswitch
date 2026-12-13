.PHONY: check
## What CI runs: format, lints, every test (conformance suites included).
check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace --all-targets
