.PHONY: check test test-features coverage fmt clean

check:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --all-features -- -D warnings
	cargo deny check
	cargo audit

test:
	cargo nextest run --workspace --all-features

test-features:
	cargo build -p tenantkit --no-default-features --features postgres
	cargo build -p tenantkit --no-default-features --features mysql
	cargo build -p tenantkit --no-default-features --features sqlite

coverage:
	cargo llvm-cov nextest --workspace --all-features

fmt:
	cargo fmt --all

clean:
	cargo clean
