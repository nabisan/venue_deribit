check:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo clippy --all-targets --all-features -- -D warnings
	cargo test --all-features
	RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps

testnet:
	cargo run --example testnet

probe:
	cargo run --example probe

.PHONY: check testnet probe
