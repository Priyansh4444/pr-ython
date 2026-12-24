#!/bin/sh
# Checks the specifications: spec/check.sh PATH/TO/tla2tools.jar
# Those that describe how things were before must fail, or the invariants say nothing.
set -eu
jar=$(realpath "$1")
cd "$(dirname "$0")"
states=$(mktemp -d)
trap 'rm -rf "$states"' EXIT
check() {
    java -XX:+UseParallelGC -cp "$jar" tlc2.TLC -metadir "$states" -config "$2.cfg" "$1.tla" > "$states/$2.log" 2>&1
}
for name in Handoff Standing; do
    check "$name" "$name" || { cat "$states/$name.log"; exit 1; }
    grep 'distinct states found' "$states/$name.log" | tail -1 | sed "s/^/$name: /"
    if check "$name" "${name}Before"; then
        echo "${name}Before should violate an invariant" && exit 1
    fi
    grep 'is violated' "$states/${name}Before.log" | sed "s/^/${name}Before: /"
done
