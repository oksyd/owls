set shell := ["bash", "-euo", "pipefail", "-c"]

patch:
  cargo release patch --no-publish --execute

publish:
  cargo publish

ci:
    cargo fmt --all -- --check
    cargo clippy --locked --all-targets --all-features -- -D warnings
    cargo nextest run --locked --no-default-features
    cargo nextest run --locked --no-default-features --features snapshot --example snapshot
    cargo nextest run --locked
