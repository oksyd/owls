#!/bin/sh
# Check declared dependency license changes separately from project licensing.
set -eu
export LC_ALL=C
report=$(mktemp)
trap 'rm -f "$report"' EXIT
for target in x86_64-unknown-linux-gnu x86_64-pc-windows-msvc; do
    cargo tree --color never --locked --target "$target" --prefix none --format '{p}|{l}' >> "$report"
done
# Ignore only the application. Preserve missing license declarations.
sed -E '/^$/d; /^owls v[0-9]/d; s/ \(\*\)$//; s/^.*\|//' "$report" | sort -u
