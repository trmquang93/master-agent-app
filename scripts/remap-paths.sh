#!/bin/sh
# Runs a release build command with this Mac's folders rewritten, so that the panic locations and debug info of what ships do not name them
# (the Rust compiler, and the C compiler of dependencies' build scripts): scripts/remap-paths.sh cargo build --release ...
set -eu
root="$(cd "$(dirname "$0")/.." && pwd -P)"
canvas="$(cd "$root/mobile/vendor/rustcanvas" 2>/dev/null && pwd -P || true)"
sep="$(printf '\037')"
flags="${CARGO_ENCODED_RUSTFLAGS:-$(printf '%s' "${RUSTFLAGS:-}" | tr ' ' '\037')}"
cflags="${CFLAGS:-}"
# of the mappings that match, the last one wins: the widest first
for m in "$HOME=/home" "${RUSTUP_HOME:-$HOME/.rustup}=/rustup" "${CARGO_HOME:-$HOME/.cargo}=/cargo" "$root=/src" "$canvas=/rustcanvas" "${CARGO_TARGET_DIR:-}=/target"; do
  case "$m" in /*) ;; *) continue ;; esac
  flags="${flags:+$flags$sep}--remap-path-prefix=$m"
  cflags="${cflags:+$cflags }'-ffile-prefix-map=$m'"
done
export CARGO_ENCODED_RUSTFLAGS="$flags" CFLAGS="$cflags" CC_SHELL_ESCAPED_FLAGS=1
exec "$@"
