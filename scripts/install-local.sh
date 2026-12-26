#!/bin/sh
# Build the release binary and symlink it into ~/.local/bin (override with BIN_DIR=...).
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
bin_dir=${BIN_DIR:-"$HOME/.local/bin"}

# C compiler (needed by the `ring` crate). Apple's installer opens a dialog, so rerun this script once it finishes.
if ! xcode-select -p >/dev/null 2>&1; then
    xcode-select --install
    echo "Rerun this script after the Command Line Tools are installed." >&2
    exit 1
fi

# Rust: install with rustup if missing.
PATH="$PATH:$HOME/.cargo/bin"
if ! command -v cargo >/dev/null 2>&1; then
    echo "cargo not found, installing Rust with rustup..."
    installer=$(mktemp)
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs -o "$installer"
    sh "$installer" -y
    rm -f "$installer"
fi

cargo build --release --locked --manifest-path "$repo/Cargo.toml"

mkdir -p "$bin_dir"
ln -sfn "${CARGO_TARGET_DIR:-"$repo/target"}/release/master-agent" "$bin_dir/master-agent"

echo "OK: $bin_dir/master-agent -> $(readlink "$bin_dir/master-agent")"
"$bin_dir/master-agent" --version
