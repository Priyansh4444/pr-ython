#!/bin/sh
# Installs the Blood compiler that blood/workspace.blood pins and prints the
# directory that holds it. The archive is checked against the digest recorded
# here, never against one it ships with.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
version=$(sed -n 's/^ *toolchain: "\([0-9.]*\)"$/\1/p' "$ROOT/blood/workspace.blood")
if [ "$version" != 0.0.30 ]; then
    echo "blood/workspace.blood pins '$version'; update the digests and this version together" >&2
    exit 1
fi
case "$(uname -sm)" in
    "Linux x86_64") platform=linux-x86_64 sha=634709a5df3dcea0b6922ad6d48c426cfe92987f1457c4a13e678ab4915cf1ab ;;
    "Linux aarch64") platform=linux-arm64 sha=db755c912a1de54152ba1cb7bebcc0cf7266356416df4f29e650df3bae96a387 ;;
    "Darwin arm64") platform=macos-arm64 sha=302e8fa1c7cdf15822870f8c4577eb7fd1f4796f06beedba6f545f2ac55007ed ;;
    *) echo "Blood has no compiler for $(uname -sm); pr-ython builds on x86-64 or arm64 Linux with glibc, or an Apple Silicon Mac" >&2; exit 1 ;;
esac
if [ -f /etc/alpine-release ] || { command -v ldd > /dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; }; then
    echo "the Blood compiler needs glibc; on a musl system, install a pr-ython release binary instead" >&2
    exit 1
fi
target="${BLOOD_INSTALL_DIR:-$HOME/.blood/toolchains}/v$version"
if [ ! -x "$target/blood" ]; then
    archive="${TMPDIR:-/tmp}/blood-$version-$platform.tar.gz"
    verified() {
        if command -v sha256sum > /dev/null 2>&1; then actual=$(sha256sum "$archive" | cut -d' ' -f1)
        else actual=$(shasum -a 256 "$archive" | cut -d' ' -f1); fi
        [ "$actual" = "$sha" ]
    }
    if [ ! -f "$archive" ] || ! verified; then
        curl -fsSL --retry 3 -o "$archive" \
            "https://github.com/anomalyco/blood/releases/download/v$version/blood-$version-$platform.tar.gz"
        verified || { echo "$archive does not match its recorded digest" >&2; exit 1; }
    fi
    rm -rf "$target.new"
    mkdir -p "$target.new"
    tar -xzf "$archive" -C "$target.new"
    mv "$target.new" "$target"
fi
"$target/blood" --version >&2
printf '%s\n' "$target"
