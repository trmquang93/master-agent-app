#!/bin/sh
# Build the release binary and symlink it into ~/.local/bin (override with BIN_DIR=...).
# FORCE=1 replaces a master-agent there that is not a symlink, such as an installed release.
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
bin_dir=${BIN_DIR:-"$HOME/.local/bin"}
# Absolute, because the build runs from the repo.
case $bin_dir in
    /*) ;;
    *) bin_dir=$PWD/$bin_dir ;;
esac
link=$bin_dir/master-agent

# A release binary updates itself and a link to a source build does not, so never replace one unasked.
if [ -e "$link" ] && [ ! -L "$link" ] && [ "${FORCE:-}" != 1 ]; then
    echo "Stopped: $link is not a symlink. It may be an installed release, which updates itself; a link to a source build does not." >&2
    echo "To replace it, rerun with FORCE=1. To link somewhere else, set BIN_DIR." >&2
    exit 1
fi

# C compiler (needed by the `ring` crate). Apple's installer opens a dialog, so rerun this script once it finishes.
if ! xcode-select -p >/dev/null 2>&1; then
    xcode-select --install
    echo "Rerun this script after the Command Line Tools are installed." >&2
    exit 1
fi

# Rust: not installed from here, because rustup also edits the shell profile.
PATH="$PATH:$HOME/.cargo/bin"
if ! command -v cargo >/dev/null 2>&1; then
    echo "cargo not found. Install Rust with rustup (https://rustup.rs), then rerun this script:" >&2
    echo "    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
    exit 1
fi

# Build from the repo, so that a .cargo/config in the caller's folder does not apply.
cd "$repo"
# Link the binary cargo reports: a target dir or target triple set in the environment or in cargo config moves it.
messages=$(cargo build --release --locked --message-format=json-render-diagnostics)
exe=$(printf '%s\n' "$messages" | sed -n 's/.*"executable":"\([^"]*\/master-agent\)".*/\1/p' | tail -n 1)
if [ -z "$exe" ]; then
    echo "cargo did not report a master-agent binary." >&2
    exit 1
fi
# A binary that does not run here (a foreign target triple) is never linked.
"$exe" --version >/dev/null

mkdir -p "$bin_dir"
ln -sfn "$exe" "$link"

echo "OK: $link -> $(readlink "$link")"
"$link" --version
