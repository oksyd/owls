#!/usr/bin/env bash
# Copy only source and fixtures into an ephemeral container, excluding .git and user caches.
set -euo pipefail
cd "$(dirname "$0")/.."
tar -cf - Cargo.toml Cargo.lock LICENSE \
    build.rs src examples .github/packaging .github/setup-linux.sh tests |
    docker run --rm -i -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_BUILD_JOBS=4 \
    "${OWLS_TEST_IMAGE:-rust:1-trixie}" bash -euc '
        mkdir /work
        cd /work
        tar -xf -
        bash .github/setup-linux.sh --tray dbus-bin fonts-noto-cjk
        rustup component add clippy rustfmt
        cargo fmt --all -- --check
        cargo clippy --locked --all-targets -- -D warnings
        cargo test --locked --no-default-features
        cargo test --locked
        cargo build --locked
        sh tests/integration/snapshot.sh
        dbus-uuidgen --ensure
        sh tests/integration/standalone.sh
        sh tests/integration/mock.sh
        bash tests/integration/tray.sh
        FORMAT=both sh .github/packaging/linux/package.sh target/debug target/dist
        cd target/dist && sha256sum -c SHA256SUMS
    '
