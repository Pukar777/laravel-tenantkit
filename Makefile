.PHONY: check test test-features test-doc doc coverage fmt clean

# `cargo fmt` does not reach modules declared inside a macro (the `cfg_db!` gate), so every
# source file is also passed to rustfmt directly.
RUST_SOURCES := $(shell find crates -name '*.rs' -not -path '*/target/*')

check:
	cargo fmt --all --check
	rustfmt --edition 2024 --check $(RUST_SOURCES)
	cargo clippy --workspace --all-targets --all-features -- -D warnings
	cargo deny check
	cargo audit
	$(MAKE) --no-print-directory doc

test:
	cargo nextest run --workspace --all-features

test-features:
	cargo build -p laravel-tenantkit --no-default-features --features postgres
	cargo build -p laravel-tenantkit --no-default-features --features mysql
	cargo build -p laravel-tenantkit --no-default-features --features sqlite

test-doc:
	cargo test -p laravel-tenantkit --doc --all-features

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc -p laravel-tenantkit --no-deps --all-features

coverage:
	cargo llvm-cov nextest --workspace --all-features

fmt:
	cargo fmt --all
	rustfmt --edition 2024 $(RUST_SOURCES)

clean:
	cargo clean
