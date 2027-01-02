#!/bin/sh
# Puts a Clang new enough for the pinned Blood compiler on PATH and prints the
# directory that holds it. Blood 0.0.30 needs Clang 16 or newer on x86-64 and
# Clang 18 or newer on aarch64. A system Clang that already meets that floor is
# used as-is. Otherwise this downloads the pinned LLVM 20.1.8 archive and checks
# it against the digest recorded here, never against one it ships with.
set -eu

need=18
have=0
if command -v clang > /dev/null 2>&1; then
    have=$(clang --version 2> /dev/null | sed -n 's/.*clang version \([0-9][0-9]*\).*/\1/p' | head -n 1)
    have=${have:-0}
fi
if [ "$have" -ge "$need" ]; then
    clang=$(command -v clang)
    dir=$(dirname "$clang")
    clang --version >&2
    printf '%s\n' "$dir"
    exit 0
fi

version=20.1.8
case "$(uname -sm)" in
    "Linux x86_64")
        archive_name="LLVM-$version-Linux-X64.tar.xz"
        sha=1ead36b3dfcb774b57be530df42bec70ab2d239fbce9889447c7a29a4ddc1ae6
        ;;
    "Linux aarch64")
        archive_name="LLVM-$version-Linux-ARM64.tar.xz"
        sha=b855cc17d935fdd83da82206b7a7cfc680095efd1e9e8182c4a05e761958bef8
        ;;
    *)
        echo "no pinned Clang archive for $(uname -sm); install Clang $need or newer" >&2
        exit 1
        ;;
esac

root="${CLANG_INSTALL_DIR:-$HOME/.local/llvm}"
target="$root/$version"
bindir="$target/bin"
if [ ! -x "$bindir/clang" ]; then
    archive="${TMPDIR:-/tmp}/$archive_name"
    verified() {
        if command -v sha256sum > /dev/null 2>&1; then actual=$(sha256sum "$archive" | cut -d' ' -f1)
        else actual=$(shasum -a 256 "$archive" | cut -d' ' -f1); fi
        [ "$actual" = "$sha" ]
    }
    if [ ! -f "$archive" ] || ! verified; then
        curl -fsSL --retry 3 -o "$archive" \
            "https://github.com/llvm/llvm-project/releases/download/llvmorg-$version/$archive_name"
        verified || { echo "$archive does not match its recorded digest" >&2; exit 1; }
    fi
    rm -rf "$target.new"
    mkdir -p "$target.new"
    tar -xJf "$archive" -C "$target.new" --strip-components=1
    rm -rf "$target"
    mkdir -p "$root"
    mv "$target.new" "$target"
fi
"$bindir/clang" --version >&2
printf '%s\n' "$bindir"
