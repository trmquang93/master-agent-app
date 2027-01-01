#!/usr/bin/env bash
# Usage: build-android.sh [dev|release]   (default: release)
#   dev      debug profile, arm64-v8a (the emulator on Apple silicon, most phones)
#   release  optimized + LTO, arm64-v8a, armeabi-v7a, x86_64
# Writes the .so into android/app/src/main/jniLibs, the Kotlin bindings and the plugin list. Gradle runs it before each build.
# First: ./setup.sh <path to a rustcanvas checkout>
set -euo pipefail
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
CRATE=ma_mobile
MODE="${1:-release}"
ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"
[ -d vendor/rustcanvas/rustcanvas ] || { echo "error: no vendor/rustcanvas: run ./setup.sh <rustcanvas checkout>" >&2; exit 1; }
. ./relay-address.sh
. ./firebase-config.sh
. ./stt-address.sh
[ "$MODE" != release ] || ./check-rustcanvas.sh vendor/rustcanvas

SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
NDK="$(ls -d "$SDK"/ndk/* | sort -V | tail -1)"
TC="$(ls -d "$NDK"/toolchains/llvm/prebuilt/*)"
API=28
# what ships names no folder of the builder's (scripts/remap-paths.sh), and is checked for it
WRAP=env; [ "$MODE" != release ] || WRAP="$ROOT/../scripts/remap-paths.sh"

case "$MODE" in
  release) PROFILE_FLAG="--release"; PROFILE_DIR=release
           TARGETS=(aarch64-linux-android armv7-linux-androideabi x86_64-linux-android) ;;
  dev)     PROFILE_FLAG=""; PROFILE_DIR=debug; TARGETS=(aarch64-linux-android) ;;
  *) echo "usage: $0 [dev|release]" >&2; exit 2 ;;
esac

JNI="$ROOT/android/app/src/main/jniLibs"
rm -rf "$JNI"   # a release must not carry what an earlier dev build left, nor the reverse
for t in "${TARGETS[@]}"; do
  TF=""
  case "$t" in
    aarch64-linux-android) ABI=arm64-v8a; CLANG="aarch64-linux-android$API-clang" ;;
    # armeabi-v7a needs NEON (Android requires it; tinyasr's ARMv7 kernels are NEON assembly); rustc leaves it off unless asked.
    # RUSTFLAGS, not CARGO_TARGET_..._RUSTFLAGS: remap-paths.sh (release) sets CARGO_ENCODED_RUSTFLAGS, which drops the target-specific ones.
    armv7-linux-androideabi) ABI=armeabi-v7a; CLANG="armv7a-linux-androideabi$API-clang"; TF="RUSTFLAGS=${RUSTFLAGS:+$RUSTFLAGS }-C target-feature=+neon" ;;
    x86_64-linux-android) ABI=x86_64; CLANG="x86_64-linux-android$API-clang" ;;
  esac
  upper="$(echo "$t" | tr 'a-z-' 'A-Z_')"
  # --no-default-features: the headless renderer (the `render` feature, for reflex) stays out of the app.
  env "CARGO_TARGET_${upper}_LINKER=$TC/bin/$CLANG" "CC_${t//-/_}=$TC/bin/$CLANG" "AR_${t//-/_}=$TC/bin/llvm-ar" ${TF:+"$TF"} \
    "$WRAP" cargo build --lib --no-default-features --features android $PROFILE_FLAG --target "$t"
  mkdir -p "$JNI/$ABI"
  cp "target/$t/$PROFILE_DIR/lib$CRATE.so" "$JNI/$ABI/"
done
[ "$MODE" != release ] || ../scripts/check-local-paths.sh "$JNI"

GEN="$ROOT/build/gen-kt"; OUT="$ROOT/android/app/src/main/java/uniffi"
cargo build --lib --no-default-features --features android   # the host library: bindgen reads its metadata
rm -rf "$GEN"; mkdir -p "$GEN" "$(dirname "$OUT")"
cargo run --no-default-features --features android --bin uniffi-bindgen -- generate --no-format \
  --library "target/debug/lib$CRATE.dylib" --language kotlin --out-dir "$GEN"
diff -rq "$GEN/uniffi" "$OUT" >/dev/null 2>&1 || { rm -rf "$OUT"; cp -R "$GEN/uniffi" "$OUT"; }

PY=""
for p in python3 /opt/homebrew/bin/python3 /usr/local/bin/python3; do
  if "$p" -I -c 'import tomllib' >/dev/null 2>&1; then PY="$p"; break; fi
done
[ -n "$PY" ] || { echo "error: Python 3.11 or later is needed" >&2; exit 1; }
PLUGINS="$ROOT/android/app/src/main/kotlin/com/quangtran/masteragent/RustCanvasPlugins.kt"
"$PY" -I vendor/rustcanvas/skills/rustcanvas/scripts/gen-plugins.py --toml rustcanvas-plugins.toml \
  --crate "$CRATE" --bundle com.quangtran.masteragent --kotlin build/RustCanvasPlugins.kt
cmp -s build/RustCanvasPlugins.kt "$PLUGINS" || cp build/RustCanvasPlugins.kt "$PLUGINS"
echo "OK ($MODE): ${TARGETS[*]}"
