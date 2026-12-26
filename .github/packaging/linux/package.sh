#!/bin/sh
# Stage a single trusted, prebuilt executable without installing it or starting services.
set -eu
export LC_ALL=C
umask 022

fail() {
    echo "package.sh: $*" >&2
    exit 1
}

[ "$#" -le 2 ] || fail "usage: $0 [BIN_DIR] [OUT_DIR]"
base=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH='' cd -- "$base/../../.." && pwd)
bins=${1:-${CARGO_TARGET_DIR:-$root/target}/release}
out=${2:-$root/target/dist}
case "${FORMAT:=tar}" in
    tar|deb|both) ;;
    *) fail "FORMAT must be tar, deb or both" ;;
esac
version=$(awk -F '"' '/^\[package\]/ {package=1; next}
    /^\[/ {package=0}
    package && /^version[[:space:]]*=/ {print $2; exit}' "$root/Cargo.toml")
case "$version" in
    [0-9]*) ;;
    *) fail 'Cannot find package version in Cargo.toml' ;;
esac
case "$version" in *[!0-9A-Za-z.+-]*) fail 'Invalid package version' ;; esac
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}"
case "$SOURCE_DATE_EPOCH" in *[!0-9]*) fail 'SOURCE_DATE_EPOCH must be an integer' ;; esac
[ -x "$bins/owls" ] || fail "Missing executable $bins/owls"
readelf -h "$bins/owls" | grep -q 'Machine:.*X86-64' || fail 'Expected x86_64 ELF input'
mkdir -p "$out"
out=$(CDPATH='' cd -- "$out" && pwd)
work=$(mktemp -d "$out/.owls.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
mkdir -p "$work/artifacts"

tree=$work/debian/owls
share=$tree/usr/share
install -Dm755 "$bins/owls" "$tree/usr/bin/owls"
install -Dm644 "$root/LICENSE" "$share/doc/owls/copyright"
binary=$bins/owls
"$binary" --help > "$work/help"
grep -Eq '^[[:space:]]+daemon([[:space:]]|$)' "$work/help" || fail 'Missing daemon command'
mkdir -p "$share/bash-completion/completions" "$share/zsh/vendor-completions" "$share/fish/vendor_completions.d"
"$binary" completions bash > "$share/bash-completion/completions/owls"
"$binary" completions zsh > "$share/zsh/vendor-completions/_owls"
"$binary" completions fish > "$share/fish/vendor_completions.d/owls.fish"
install -Dm644 "$base/owlsd.service" "$tree/usr/lib/systemd/system/owlsd.service"
install -Dm644 "$base/org.owls.Daemon1.conf" "$share/dbus-1/system.d/org.owls.Daemon1.conf"
install -Dm644 "$base/org.owls.policy" "$share/polkit-1/actions/org.owls.policy"
extra='dbus, systemd, polkitd | policykit-1'
if grep -Eq '^[[:space:]]+ui([[:space:]]|$)' "$work/help"; then
    install -Dm644 "$base/owls.desktop" "$share/applications/owls.desktop"
    install -Dm644 "$root/src/ui/assets/branding/owls-crest.svg" "$share/icons/hicolor/scalable/apps/owls.svg"
    install -Dm644 "$root/src/ui/assets/icons/LICENSE" "$share/doc/owls/icons/LICENSE"
    install -Dm644 "$root/src/ui/assets/fonts/LICENSE" "$share/doc/owls/fonts/LICENSE"
    extra="$extra, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libx11-6, libx11-xcb1, libxcb1, libxrandr2, libxi6, libxcursor1"
fi

if [ "$FORMAT" != deb ]; then
    stem=owls-$version-linux-x86_64
    tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
        --transform="s,^owls,$stem," -C "$work/debian" -cf "$work/bundle.tar" owls
    gzip -n -c "$work/bundle.tar" > "$work/artifacts/$stem.tar.gz"
fi

if [ "$FORMAT" != tar ]; then
    mkdir "$tree/DEBIAN"
    # Resolve versioned library requirements from the executable in this package.
    printf 'Source: owls\nSection: utils\n' > "$work/debian/control"
    libs=$(cd "$work" && dpkg-shlibdeps -O -edebian/owls/usr/bin/owls)
    deps=${libs#shlibs:Depends=}
    [ -n "$deps" ] && [ "$deps" != "$libs" ] || fail 'Cannot determine dependencies for owls'
    cat > "$tree/DEBIAN/control" <<CONTROL
Package: owls
Version: $version
Architecture: amd64
Section: utils
Priority: optional
Maintainer: ${DEB_MAINTAINER:-Owls}
Depends: $deps, $extra
Description: hardware control and monitoring for laptops and desktops
 Owls monitors temperatures, fan speeds and battery health. On supported
 ASUS ROG and Lenovo ThinkPad laptops, it can also switch GPU modes and
 set battery charge limits. Selected ROG STRIX motherboards support fan
 and pump control.
CONTROL
    for hook in postinst prerm postrm; do
        install -m755 "$base/debian/$hook" "$tree/DEBIAN/$hook"
    done
    dpkg-deb --root-owner-group -Zgzip -z6 --build "$tree" "$work/artifacts/owls_${version}_amd64.deb"
fi
(cd "$work/artifacts" && sha256sum owls* > SHA256SUMS)
mv "$work/artifacts/"* "$out/"
echo "Created Owls $version packages and SHA256SUMS in $out"
