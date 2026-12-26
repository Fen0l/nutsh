.PHONY: ci fmt clippy test drift catalog release

export PATH := $(HOME)/.cargo/bin:$(PATH)

# The same commands as .github/workflows/ci.yml, flags included; xtask/tests/ci_parity.rs
# holds the two together. --locked makes a stale Cargo.lock fail here as it does there.
ci: fmt clippy test drift

fmt:
	cargo fmt --all --check

clippy:
	cargo clippy --workspace --all-targets --locked -- -D warnings

test:
	cargo test --workspace --locked

# The committed catalog must match specs/, and the coverage tables the catalog; CI fails on
# drift. gen-coverage reads the catalog, so it runs second.
drift:
	cargo xtask gen-catalog >/dev/null 2>&1
	git diff --exit-code -- crates/catalog/src/generated.rs
	cargo xtask gen-coverage >/dev/null 2>&1
	git diff --exit-code -- README.md docs/coverage.md

catalog:
	cargo xtask gen-catalog

# The release artefact. The target prints a receipt - the absolute path and the byte
# count of the stripped binary - so "it built" is something you can check rather than
# take on trust.
release:
	cargo build --release
	strip target/release/nutsh
	@printf 'path  %s\n' "$$(cd target/release && pwd)/nutsh"
	@printf 'bytes %s\n' "$$(wc -c < target/release/nutsh)"
