.PHONY: check
## What CI runs: format, lints, every test (conformance suites included;
## Postgres's when TIERSWITCH_POSTGRES_URL names a database).
check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --features tierswitch-postgres/conformance -- -D warnings
	cargo test --workspace --all-targets
	@if [ -n "$$TIERSWITCH_POSTGRES_URL" ]; then \
		cargo test -p tierswitch-postgres --features conformance; \
	else \
		echo "TIERSWITCH_POSTGRES_URL is not set: the Postgres conformance suite did not run"; \
	fi
