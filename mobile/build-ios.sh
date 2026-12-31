#!/usr/bin/env bash
# Usage: build-ios.sh [dev|release]   (default: release)
#   dev      debug profile, one slice (simulator; device if PLATFORM_NAME=iphoneos)
#   release  optimized + LTO, device and simulator
# Writes build/lib/<sdk>/libma_mobile.a + build/headers (linked by the app), the Swift bindings and the plugin list.
# First: ./setup.sh <path to a rustcanvas checkout>
set -euo pipefail
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
CRATE=ma_mobile
MODE="${1:-release}"
ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"
[ -d vendor/rustcanvas/rustcanvas ] || { echo "error: no vendor/rustcanvas: run ./setup.sh <rustcanvas checkout>" >&2; exit 1; }
. ./relay-address.sh
# a release ships dictation: its model packs must be there (not in git; ./fetch-stt-models.sh)
if [ "$MODE" = release ]; then
  for f in vi.tzf.gz en-es-it-pt.tzf.gz silero_vad.onnx.gz tinylid.bin.gz; do
    [ -f "assets/stt/$f" ] || { echo "error: assets/stt/$f is missing: run ./fetch-stt-models.sh" >&2; exit 1; }
  done
fi
# a release is built from the reviewed commit, whatever the checkout was switched to since setup
[ "$MODE" != release ] || ./check-rustcanvas.sh vendor/rustcanvas

case "$MODE" in
  release) PROFILE_FLAG="--release"; PROFILE_DIR=release
           TARGETS=(aarch64-apple-ios aarch64-apple-ios-sim) ;;
  dev)     PROFILE_FLAG=""; PROFILE_DIR=debug
           if [ "${PLATFORM_NAME:-}" = iphoneos ]; then TARGETS=(aarch64-apple-ios)
           else TARGETS=(aarch64-apple-ios-sim); fi ;;
  *) echo "usage: $0 [dev|release]" >&2; exit 2 ;;
esac

# Host builds must not inherit Xcode's iOS SDKROOT.
host() { env -u SDKROOT -u IPHONEOS_DEPLOYMENT_TARGET -u LIBRARY_PATH cargo "$@"; }
export IPHONEOS_DEPLOYMENT_TARGET=17.0

# --no-default-features: the headless renderer (the `render` feature, for reflex) stays out of the app.
# what ships names no folder of the builder's (scripts/remap-paths.sh), and is checked for it
WRAP=env; [ "$MODE" != release ] || WRAP="$ROOT/../scripts/remap-paths.sh"
for t in "${TARGETS[@]}"; do "$WRAP" cargo build --lib --no-default-features $PROFILE_FLAG --target "$t"; done

GEN="$ROOT/build/gen"; TMP="$ROOT/build/gen.new"
host build --lib --no-default-features   # the host library: bindgen reads its metadata
rm -rf "$TMP"; mkdir -p "$TMP"
host run --no-default-features --bin uniffi-bindgen -- generate \
  --library "target/debug/lib$CRATE.dylib" --language swift --out-dir "$TMP"

# Copy a file only when its content differs, so Xcode does not rebuild needlessly.
sync_file() { mkdir -p "$(dirname "$2")"; cmp -s "$1" "$2" || cp "$1" "$2"; }
for f in "$TMP"/*; do sync_file "$f" "$GEN/$(basename "$f")"; done
rm -rf "$TMP"
sync_file "$GEN/$CRATE.swift" "$ROOT/ios/App/Generated/$CRATE.swift"
sync_file "$GEN/${CRATE}FFI.h" "$ROOT/build/headers/${CRATE}FFI.h"
sync_file "$GEN/${CRATE}FFI.modulemap" "$ROOT/build/headers/module.modulemap"
# the generator needs Python 3.11 (tomllib); Xcode's PATH finds the system's older one first
PY=""
for p in python3 /opt/homebrew/bin/python3 /usr/local/bin/python3; do
  if "$p" -I -c 'import tomllib' >/dev/null 2>&1; then PY="$p"; break; fi
done
[ -n "$PY" ] || { echo "error: Python 3.11 or later is needed" >&2; exit 1; }
"$PY" -I vendor/rustcanvas/skills/rustcanvas/scripts/gen-plugins.py --toml rustcanvas-plugins.toml \
  --crate "$CRATE" --bundle com.quangtran.masteragent --swift build/RustCanvasPlugins.swift
sync_file build/RustCanvasPlugins.swift ios/App/RustCanvasPlugins.swift

for t in "${TARGETS[@]}"; do
  case "$t" in aarch64-apple-ios-sim) SDK=iphonesimulator ;; *) SDK=iphoneos ;; esac
  sync_file "target/$t/$PROFILE_DIR/lib$CRATE.a" "$ROOT/build/lib/$SDK/lib$CRATE.a"
done
[ "$MODE" != release ] || ../scripts/check-local-paths.sh build/lib/iphoneos build/lib/iphonesimulator
echo "OK ($MODE): ${TARGETS[*]}"
