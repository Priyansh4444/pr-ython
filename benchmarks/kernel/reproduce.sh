#!/usr/bin/env bash
set -euo pipefail
here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
python="$(command -v python)"
cd "$work"
printf 'int main(void) { return 0; }\n' > empty.c
cat > write.c <<'C'
#include <unistd.h>
int main(void) { return write(1, "ok\n", 3) != 3; }
C
gcc -nostdlib -static -s "$here/empty.S" -o asm_empty
gcc -nostdlib -static -s "$here/write.S" -o asm_write
gcc -O2 empty.c -o dynamic_c_empty
gcc -O2 write.c -o dynamic_c_write
gcc -O2 -static empty.c -o static_c_empty
gcc -O2 -static write.c -o static_c_write
build_launcher() {
  local output="$1"
  shift
  env CARGO_TARGET_DIR="$work/targets/$output" "$@" cargo build --release --locked --manifest-path "$root/Cargo.toml"
  cp "$work/targets/$output/release/pr-ython" "$work/$output"
}
profile=(CARGO_PROFILE_RELEASE_PANIC=abort CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 CARGO_PROFILE_RELEASE_STRIP=symbols)
build_launcher fastpython-baseline
build_launcher fastpython-static RUSTFLAGS='-C target-feature=+crt-static'
build_launcher fastpython-lto "${profile[@]}"
build_launcher fastpython-static-lto "${profile[@]}" RUSTFLAGS='-C target-feature=+crt-static'
rustc --edition=2024 -O -C panic=abort -C relocation-model=static -C link-arg=-nostdlib -C link-arg=-static -C strip=symbols "$here/minimal.rs" -o rust-no-std
gcc -O2 -Wall -Wextra "$here/matched.c" -o matched
taskset -c "${1:-2}" ./matched "$work/fastpython-baseline" "$python" "${2:-160}"
