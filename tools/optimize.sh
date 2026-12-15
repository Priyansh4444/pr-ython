#!/bin/sh
# Builds the release binary the way CPython's own releases are built: compile it to count what
# runs, train it on the programs in tools/training and tests/fixtures, and compile it again with
# the counts. Then order the machine code so that what nearly every script runs is in one place,
# which spares a launch a third of its page faults.
#
#     tools/optimize.sh TARGET OUT      # for example x86_64-unknown-linux-gnu ./pr-ython
#
# Needs `rustup component add llvm-tools`, and on Linux a C compiler for tools/layout.c. Run it
# on the architecture it builds for. CARGO_FLAGS adds flags to each build.
set -eu

target=$1
out=$2
cd "$(dirname "$0")/.."
root=$PWD
work=${CARGO_TARGET_DIR:-$root/target}/optimize
mkdir -p "$work"
llvm=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin

# build NAME RUSTFLAGS, the flags quoted and separated by commas
build() {
    # shellcheck disable=SC2086
    CARGO_TARGET_DIR="$work/$1" LLVM_PROFILE_FILE="$work/build-scripts/%p.profraw" \
        cargo build --release --locked ${CARGO_FLAGS:-} --target "$target" \
        --config "target.$target.rustflags=[$2]"
}

# train PROGRAM-PREFIX...: runs each training program. They are synthetic and take milliseconds.
train() {
    scratch=$(mktemp -d)
    for program in "$root"/tools/training/*.py "$root"/tests/fixtures/*/*.py; do
        (cd "$scratch" && "$@" "$program" < /dev/null > /dev/null 2>&1) || true
    done
    (cd "$scratch" && "$@" -c 'import json, sys
print(json.dumps({"a": [1, 2.5, None], "b": "x"}), len(sys.argv))' > /dev/null 2>&1) || true
    (cd "$scratch" && "$@" - < "$root/tools/training/report.py" > /dev/null 2>&1) || true
    rm -rf "$scratch"
}

rm -rf "$work/raw"
unset PR_YTHON_LAYOUT || true
build count "'-Cprofile-generate=$work/raw'"
LLVM_PROFILE_FILE="$work/raw/%4m.profraw"
export LLVM_PROFILE_FILE
# The programs a script most resembles count the most.
for _ in 1 2 3 4 5 6 7 8; do
    for program in "$root"/tools/training/*.py; do
        (cd "$work" && "$work/count/$target/release/pr-ython" --native "$program" > /dev/null 2>&1) || true
    done
done
train "$work/count/$target/release/pr-ython" --native
unset LLVM_PROFILE_FILE
"$llvm/llvm-profdata" merge -o "$work/merged.profdata" "$work"/raw/*.profraw
# Blocks that ran less often than the typical programs did are ones that only the tests need.
# They move out of their functions, to the end of the code.
flags="'-Cprofile-use=$work/merged.profdata','-Cllvm-args=-enable-split-machine-functions -mfs-psi-cutoff=0 -mfs-count-threshold=9'"
build use "$flags"
binary=$work/use/$target/release/pr-ython

case $target in
    *-linux-*)
        cc -O2 -o "$work/layout" tools/layout.c
        nm "$binary" | awk 'NF == 3 && tolower($2) ~ /[tiw]/' | sort -u -k1,1 > "$work/symbols"
        rm -rf "$work/order" "$work/shims"
        mkdir "$work/order" "$work/shims"
        # Launch as an installed pr-ython is: through a link named python3, ahead of CPython.
        ln -s "$binary" "$work/shims/python3"
        trace() {
            index=$((index + 1))
            (cd "$work" && PATH="$work/shims:$PATH" timeout 120 ./layout symbols "order/$1-$(printf %03d $index)" \
                "$work/shims/python3" "$2" ${3+"$3"} < /dev/null > /dev/null 2>&1) &
            [ $((index % 8)) -ne 0 ] || wait
        }
        index=0
        trace 1 -c 'print(sum(i * i for i in range(10)))'
        trace 1 -c 'import json; print(json.dumps({"a": [1, 2.5, None], "b": "x"}))'
        trace 1 -c 'import sys; print(sys.argv[1:], "a b".split())'
        for program in "$root"/tools/training/*.py; do trace 1 "$program"; done
        for program in "$root"/tests/fixtures/*/*.py; do trace 2 "$program"; done
        wait
        # Functions that more of the programs need come first, and the typical programs count ten
        # times as much as the tests. Among equals, the one needed sooner comes first.
        (cd "$work/order" && awk '
            FNR == 1 { file++; weight = FILENAME ~ /^1/ ? 10 : 1 }
            { if (!($0 in first)) first[$0] = file * 1000000 + FNR; uses[$0] += weight }
            END { for (name in first) printf "%d %d %s\n", uses[name], first[name], name }' *) \
            | sort -k1,1nr -k2,2n | cut -d" " -f3- > "$work/layout.txt"
        PR_YTHON_LAYOUT=$work/layout.txt
        export PR_YTHON_LAYOUT
        build use "$flags"
        ;;
esac
cp "$binary" "$out"
