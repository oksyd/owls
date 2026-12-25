#!/usr/bin/env bash
# Read the package version requirement before running any rustup proxy.
set -euo pipefail

version=$(awk -F '["\047]' '
    /^[[:space:]]*\[/ { package = $0 ~ /^[[:space:]]*\[package\][[:space:]]*(#.*)?$/ }
    package && /^[[:space:]]*rust-version[[:space:]]*=/ { print $2; exit }
' Cargo.toml)
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "::error::Expected rust-version = \"X.Y.Z\" in Cargo.toml [package]" >&2
    exit 1
fi

export RUSTUP_TOOLCHAIN="$version"
rustup toolchain install "$version" --profile minimal --no-self-update "$@"
echo "RUSTUP_TOOLCHAIN=$version" >> "$GITHUB_ENV"
echo "version=$version" >> "$GITHUB_OUTPUT"
