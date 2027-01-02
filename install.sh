#!/bin/sh
# Install pr-ython as `python` and `python3` for every shell and agent on this machine.
#
#   curl -fsSL https://raw.githubusercontent.com/Priyansh4444/pr-ython/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/Priyansh4444/pr-ython/main/install.sh | sh -s -- --try
#
# Options:
#   --try          install the binary and shims, print a PATH line for this shell, edit no files
#   --yes          do not ask for confirmation (for example on a CPython version mismatch)
#   --uninstall    remove everything this script added (same as running pr-ython-uninstall)
#
# Environment:
#   PR_YTHON_HOME    install directory (default: ~/.local/share/pr-ython)
#   PR_YTHON_REF     git branch or tag to build when no release binary fits (default: main)
#   PR_YTHON_BINARY  install this pr-ython binary instead of downloading or building one
#
# What it does: puts `python3` (and `python`, if you have one) symlinks to pr-ython in
# $PR_YTHON_HOME/shims, and adds that directory to the front of PATH in your shell startup
# files, between `# >>> pr-ython >>>` markers. pr-ython runs a script itself when it can and
# otherwise hands the exact command to the next CPython on PATH, so nothing else changes.
# Virtual environments, `python -m`, the REPL and any PYTHON* setting go straight to CPython.
# Per command: PR_YTHON_DISABLE=1 python3 ...  Everywhere: pr-ython-uninstall.
set -eu

REPO="Priyansh4444/pr-ython"
TARGET_PYTHON="3.15"
MIN_RUST_MINOR=97
HOME_DIR="${PR_YTHON_HOME:-$HOME/.local/share/pr-ython}"
SHIMS="$HOME_DIR/shims"
BIN="$HOME_DIR/bin"
BEGIN="# >>> pr-ython >>>"
END="# <<< pr-ython <<<"

say() { printf '\033[1;36mpr-ython\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33mpr-ython\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31mpr-ython\033[0m %s\n' "$*" >&2; exit 1; }

# Shared with the generated pr-ython-uninstall, so both agree on every file they touch.
COMMON=$(cat <<'COMMON_EOF'
# Startup files each shell reads, including the non-interactive and login ones agents use.
startup_files() {
    zdot="${ZDOTDIR:-$HOME}"
    if command -v bash > /dev/null 2>&1 || [ -f "$HOME/.bashrc" ]; then
        echo "$HOME/.bashrc"
        if [ -f "$HOME/.bash_profile" ]; then echo "$HOME/.bash_profile"
        elif [ -f "$HOME/.bash_login" ]; then echo "$HOME/.bash_login"
        else echo "$HOME/.profile"; fi
    fi
    [ -f "$HOME/.profile" ] && echo "$HOME/.profile"
    if command -v zsh > /dev/null 2>&1 || [ -f "$zdot/.zshrc" ]; then
        # .zshenv: every zsh, including `zsh -c`. .zprofile: after macOS path_helper reorders
        # PATH in /etc/zprofile. .zshrc: after plugins and version managers.
        echo "$zdot/.zshenv"
        echo "$zdot/.zprofile"
        echo "$zdot/.zshrc"
    fi
}

remove_block() {
    [ -f "$1" ] || return 0
    grep -qF "$BEGIN" "$1" || return 0
    tmp="$1.pr-ython.tmp"
    awk -v b="$BEGIN" -v e="$END" '$0 == b { skip = 1; next } $0 == e { skip = 0; next } !skip' "$1" > "$tmp"
    # Rewrite in place so permissions, ownership and symlinked dotfiles survive.
    cat "$tmp" > "$1"
    rm -f "$tmp"
}

uninstall() {
    created=$(cat "$HOME_DIR/created-files" 2> /dev/null || true)
    for file in $(startup_files | sort -u); do
        if [ -f "$file" ] && grep -qF "$BEGIN" "$file"; then
            remove_block "$file"
            if grep -qxF "$file" "$HOME_DIR/no-final-newline" 2> /dev/null; then
                # The file had no final newline before the installer added one; $(...) drops it.
                content=$(cat "$file")
                printf '%s' "$content" > "$file"
            fi
            say "removed the PATH lines from $file"
        fi
    done
    # Startup files the installer created go away again once they hold nothing else.
    for file in $created; do
        if [ -f "$file" ] && [ ! -s "$file" ]; then rm -f "$file"; fi
    done
    rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/pr-ython.fish"
    rm -rf "$HOME_DIR"
    say "uninstalled; open a new shell (or run: hash -r) to use CPython directly again"
}
COMMON_EOF
)
eval "$COMMON"

# Ask on the terminal even when this script arrives through a pipe.
confirm() {
    [ "$YES" = 1 ] && return 0
    # Opening /dev/tty fails without a controlling terminal (CI, agents): treat that as "no".
    if (: < /dev/tty) 2> /dev/null; then
        printf '%s [y/N] ' "$1" > /dev/tty
        read -r answer < /dev/tty || return 1
        case "$answer" in [yY]*) return 0 ;; esac
    fi
    return 1
}

target_triple() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$arch" in arm64 | aarch64) arch=aarch64 ;; x86_64 | amd64) arch=x86_64 ;; *) return 1 ;; esac
    case "$os" in
        Darwin) echo "$arch-apple-darwin" ;;
        # Release builds link glibc; musl systems such as Alpine build 0.5.0 from source.
        Linux) ldd --version 2>&1 | grep -qi musl && return 1; echo "$arch-unknown-linux-gnu" ;;
        *) return 1 ;;
    esac
}

fetch() {
    if command -v curl > /dev/null 2>&1; then curl -fsSL "$1" -o "$2"
    elif command -v wget > /dev/null 2>&1; then wget -q "$1" -O "$2"
    else return 1; fi
}

sha256() {
    if command -v sha256sum > /dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
    else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# The last release for machines that Blood can't build for: Intel Macs, macOS before 14.4 and
# musl systems such as Alpine. Later versions link Blood code, which has no x86_64-apple-darwin
# static library, needs macOS 14.4 or newer, and whose compiler needs glibc.
LEGACY_RELEASE=v0.5.0

# Why this machine stays on LEGACY_RELEASE, or nothing when newer versions fit it.
legacy_reason() {
    case "$(uname -s)" in
        Darwin)
            case "$(uname -m)" in x86_64 | amd64) echo "Intel Macs"; return 0 ;; esac
            macos=$(sw_vers -productVersion 2> /dev/null || echo 0)
            major=${macos%%.*}
            minor=$(echo "$macos" | cut -d. -f2 -s)
            [ -n "$minor" ] || minor=0
            if [ "$major" -lt 14 ] 2> /dev/null || { [ "$major" = 14 ] && [ "$minor" -lt 4 ]; }; then
                echo "macOS before 14.4"
            fi
            ;;
        Linux) ldd --version 2>&1 | grep -qi musl && echo "musl systems such as Alpine" ;;
    esac
    return 0
}

download_release() {
    triple=$(target_triple) || return 1
    work=$(mktemp -d)
    base="https://github.com/$REPO/releases/latest/download/pr-ython-$triple"
    reason=$(legacy_reason)
    if [ -n "$reason" ]; then
        say "$reason get pr-ython ${LEGACY_RELEASE#v}, the last release built for them"
        base="https://github.com/$REPO/releases/download/$LEGACY_RELEASE/pr-ython-$triple"
    fi
    if fetch "$base.tar.gz" "$work/pr-ython.tar.gz" 2> /dev/null && fetch "$base.tar.gz.sha256" "$work/sum" 2> /dev/null; then
        [ "$(sha256 "$work/pr-ython.tar.gz")" = "$(cut -d' ' -f1 < "$work/sum")" ] || die "checksum mismatch for $base.tar.gz"
        tar -xzf "$work/pr-ython.tar.gz" -C "$work"
        install -m 755 "$work/pr-ython" "$BIN/pr-ython"
        rm -rf "$work"
        say "installed the $triple release binary"
        return 0
    fi
    rm -rf "$work"
    return 1
}

ensure_rust() {
    if ! command -v cargo > /dev/null 2>&1; then
        [ -x "$HOME/.cargo/bin/cargo" ] && PATH="$HOME/.cargo/bin:$PATH"
    fi
    if ! command -v cargo > /dev/null 2>&1; then
        confirm "No release binary fits this machine and Rust is not installed. Install Rust with rustup (https://rustup.rs)?" \
            || die "install Rust from https://rustup.rs, then run this script again"
        fetch https://sh.rustup.rs "$HOME_DIR/rustup-init.sh" || die "could not download rustup"
        sh "$HOME_DIR/rustup-init.sh" -y --profile minimal --no-modify-path
        rm -f "$HOME_DIR/rustup-init.sh"
        PATH="$HOME/.cargo/bin:$PATH"
    fi
    minor=$(rustc --version | sed -n 's/^rustc 1\.\([0-9]*\).*/\1/p')
    if [ -z "$minor" ] || [ "$minor" -lt "$MIN_RUST_MINOR" ]; then
        command -v rustup > /dev/null 2>&1 || die "pr-ython needs Rust 1.$MIN_RUST_MINOR or newer (found $(rustc --version))"
        say "updating the stable Rust toolchain (pr-ython needs 1.$MIN_RUST_MINOR or newer)"
        rustup toolchain install stable --profile minimal > /dev/null
        CARGO="rustup run stable cargo"
    fi
}

# Rust flags for this machine, as .cargo/config.toml explains: on Linux, link glibc statically (it starts about twice as fast)
# when the C library ships its static archive; some distributions package it separately.
link_flags() {
    [ "$(uname -s)" = Linux ] || return 0
    cpu=
    [ "$(uname -m)" != x86_64 ] || cpu=" -C target-cpu=nocona -C llvm-args=-max-store-memcpy=16"
    archive=$(cc -print-file-name=libc.a 2> /dev/null || true)
    if [ -n "$archive" ] && [ "$archive" != libc.a ] && [ -f "$archive" ]; then
        echo "-C target-feature=+crt-static -C relocation-model=static$cpu"
    else
        warn "no static C library (libc.a) found; building a dynamically linked pr-ython, which starts slower"
        echo "-C target-feature=-crt-static$cpu"
    fi
}

build_from_source() {
    ensure_rust
    flags=$(link_flags)
    here=$(cd "$(dirname "$0")" 2> /dev/null && pwd || true)
    # Musl systems build the last release that builds there, not this checkout.
    if [ -n "$(legacy_reason)" ]; then
        here=
        PR_YTHON_REF=$LEGACY_RELEASE
        REF_KIND=tag
    fi
    if [ -n "$here" ] && [ -f "$here/Cargo.toml" ] && grep -q '^name = "pr-ython"' "$here/Cargo.toml"; then
        say "building from $here (a minute or two)"
        (cd "$here" && RUSTFLAGS="${RUSTFLAGS:-$flags}" $CARGO build --release --locked --quiet)
        install -m 755 "$here/target/release/pr-ython" "$BIN/pr-ython"
    else
        ref="${PR_YTHON_REF:-main}"
        say "building $REPO@$ref from source (a minute or two)"
        RUSTFLAGS="${RUSTFLAGS:-$flags}" $CARGO install --locked --quiet --git "https://github.com/$REPO" "--${REF_KIND:-branch}" "$ref" --root "$HOME_DIR/build" pr-ython
        install -m 755 "$HOME_DIR/build/bin/pr-ython" "$BIN/pr-ython"
        rm -rf "$HOME_DIR/build"
    fi
}

# The first `name` on PATH that is not one of our shims, or nothing.
real_python() {
    old_ifs=$IFS
    IFS=:
    for dir in $PATH; do
        [ "$dir" = "$SHIMS" ] && continue
        if [ -x "$dir/$1" ] && [ ! -d "$dir/$1" ]; then
            IFS=$old_ifs
            echo "$dir/$1"
            return 0
        fi
    done
    IFS=$old_ifs
    return 1
}

write_uninstaller() {
    {
        echo '#!/bin/sh'
        echo '# Remove pr-ython: the python/python3 shims, its directory and the PATH lines.'
        echo 'set -eu'
        echo "HOME_DIR='$HOME_DIR'"
        echo "BEGIN='$BEGIN'"
        echo "END='$END'"
        echo "say() { printf '\\033[1;36mpr-ython\\033[0m %s\\n' \"\$*\"; }"
        printf '%s\n' "$COMMON"
        echo 'uninstall'
    } > "$BIN/pr-ython-uninstall"
    chmod 755 "$BIN/pr-ython-uninstall"
}

# The PATH lines for one startup file. Version managers such as mise rewrite PATH at each prompt
# (and zsh on cd), which can put their python back in front, so bash and zsh also get a hook
# that runs after theirs and moves the shims first again. The hook forks nothing and returns at
# once while the shims are already first.
path_lines() {
    echo "# python and python3 run through pr-ython. Undo everywhere with: pr-ython-uninstall"
    case "$1" in
        */.bashrc | */.bash_profile | */.bash_login) cat <<HOOK_EOF
__pr_ython_first() {
    case ":\$PATH:" in ":$SHIMS:"*) return ;; esac
    local rest=":\$PATH:"
    rest=\${rest//":$SHIMS:"/:}; rest=\${rest#:}; rest=\${rest%:}
    PATH="$SHIMS\${rest:+:\$rest}"; export PATH
}
__pr_ython_first
if [[ "\$(declare -p PROMPT_COMMAND 2> /dev/null)" == "declare -a"* ]]; then
    [[ " \${PROMPT_COMMAND[*]} " == *" __pr_ython_first "* ]] || PROMPT_COMMAND+=(__pr_ython_first)
else
    case "\${PROMPT_COMMAND-}" in *__pr_ython_first*) ;; *) PROMPT_COMMAND="\${PROMPT_COMMAND:+\$PROMPT_COMMAND
}__pr_ython_first" ;; esac
fi
HOOK_EOF
        ;;
        */.zshenv | */.zprofile | */.zshrc) cat <<HOOK_EOF
__pr_ython_first() {
    [[ \$path[1] == "$SHIMS" ]] && return
    path=("$SHIMS" \${path:#"$SHIMS"})
}
__pr_ython_first
autoload -Uz add-zsh-hook
add-zsh-hook precmd __pr_ython_first
add-zsh-hook chpwd __pr_ython_first
HOOK_EOF
        ;;
        *) cat <<HOOK_EOF
case ":\${PATH}:" in
    ":$SHIMS:"*) ;;
    *) PATH="$SHIMS:\${PATH}"; export PATH ;;
esac
HOOK_EOF
        ;;
    esac
}

add_to_startup_files() {
    for file in $(startup_files | sort -u); do
        mkdir -p "$(dirname "$file")"
        if [ ! -e "$file" ]; then echo "$file" >> "$HOME_DIR/created-files"; fi
        remove_block "$file"
        # Keep the file ending in exactly one newline before the block, so reruns add nothing.
        if [ -s "$file" ] && [ -n "$(tail -c 1 "$file")" ]; then
            # Remembered so uninstalling takes the newline away again.
            echo "$file" >> "$HOME_DIR/no-final-newline"
            echo >> "$file"
        fi
        { echo "$BEGIN"; path_lines "$file"; echo "$END"; } >> "$file"
        say "added the shims to PATH in $file"
    done
    if command -v fish > /dev/null 2>&1; then
        fish_dir="${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d"
        mkdir -p "$fish_dir"
        cat > "$fish_dir/pr-ython.fish" <<FISH_EOF
$BEGIN
# python and python3 run through pr-ython; this keeps the shims first on PATH even when a
# version manager reorders PATH later. Undo everywhere with: pr-ython-uninstall
function __pr_ython_first --on-variable PATH
    test "\$PATH[1]" = "$SHIMS"; and return
    set -l rest \$PATH
    if set -l i (contains -i -- "$SHIMS" \$rest)
        set -e rest[\$i]
    end
    set -gx PATH "$SHIMS" \$rest
end
__pr_ython_first
$END
FISH_EOF
        say "added the shims to PATH in $fish_dir/pr-ython.fish"
    fi
}

MODE=install
YES=0
CARGO=cargo
for arg in "$@"; do
    case "$arg" in
        --try) MODE=try ;;
        --yes | -y) YES=1 ;;
        --uninstall) MODE=uninstall ;;
        -h | --help) sed -n '2,25p' "$0" 2> /dev/null || echo "see https://github.com/$REPO"; exit 0 ;;
        *) die "unknown option $arg (try --help)" ;;
    esac
done

if [ "$MODE" = uninstall ]; then
    uninstall
    exit 0
fi

case "$(uname -s)" in Linux | Darwin) ;; *) die "pr-ython supports Linux and macOS" ;; esac

cpython=$(real_python python3) || die "no python3 on PATH; pr-ython hands everything it cannot run to CPython, so install Python 3 first"
version=$("$cpython" -c 'import sys; print("%d.%d" % sys.version_info[:2])')
if [ "$version" != "$TARGET_PYTHON" ]; then
    warn "your python3 is $version ($cpython); pr-ython reproduces CPython $TARGET_PYTHON."
    warn "Scripts it runs itself print what $TARGET_PYTHON prints, so error messages and tracebacks can differ from $version."
    confirm "Install anyway?" || die "stopped; install Python $TARGET_PYTHON first, or rerun with --yes"
fi

mkdir -p "$BIN" "$SHIMS"
if [ -n "${PR_YTHON_BINARY:-}" ]; then
    install -m 755 "$PR_YTHON_BINARY" "$BIN/pr-ython"
elif ! download_release; then
    if [ "$(uname -s)" = Darwin ] && [ -n "$(legacy_reason)" ]; then
        die "could not download pr-ython ${LEGACY_RELEASE#v} for this Mac, and newer versions do not build on $(legacy_reason)"
    fi
    build_from_source
fi

ln -sf "$BIN/pr-ython" "$SHIMS/python3"
ln -sf "$BIN/pr-ython" "$SHIMS/pr-ython"
ln -sf "$BIN/pr-ython-uninstall" "$SHIMS/pr-ython-uninstall"
# A `python` / `uv` shim only where each already exists, so a missing one stays missing.
if real_python python > /dev/null; then ln -sf "$BIN/pr-ython" "$SHIMS/python"; else rm -f "$SHIMS/python"; fi
if real_python uv > /dev/null; then ln -sf "$BIN/pr-ython" "$SHIMS/uv"; else rm -f "$SHIMS/uv"; fi
write_uninstaller

# Prove the shims work before touching any startup file.
out=$(PATH="$SHIMS:$PATH" python3 -c 'import json; print(json.dumps({"ok": [1, 2.5, "π"]}))') \
    || die "the python3 shim failed; nothing was changed in your shell files (run: $BIN/pr-ython-uninstall)"
[ "$out" = '{"ok": [1, 2.5, "\u03c0"]}' ] || die "the python3 shim printed '$out'; nothing was changed in your shell files"
handoff=$(PATH="$SHIMS:$PATH" python3 -c 'import sys, sysconfig; print(sys.version_info[0])') \
    || die "pr-ython could not hand a script to CPython; nothing was changed in your shell files"
[ "$handoff" = 3 ] || die "CPython hand-off printed '$handoff'"
say "smoke test passed: native run and CPython hand-off both work"

if [ "$MODE" = try ]; then
    say "installed without editing any file. To use it in this shell only:"
    echo "    export PATH=\"$SHIMS:\$PATH\"; hash -r"
    exit 0
fi

add_to_startup_files
say "done. Open a new terminal (or run: export PATH=\"$SHIMS:\$PATH\"; hash -r), then check: command -v python3"
say "skip it once: PR_YTHON_DISABLE=1 python3 ...   remove it: pr-ython-uninstall"
