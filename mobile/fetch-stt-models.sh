#!/usr/bin/env bash
# Downloads the dictation models (tinyasr, Apache-2.0) into assets/stt; not committed to git.
# Usage: ./fetch-stt-models.sh [dir]   (default: assets/stt)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
out="${1:-$ROOT/assets/stt}"
. "$ROOT/stt-address.sh"
base="$MA_STT_BASE"
[ -n "$base" ] || { echo "error: MA_STT_BASE is not set (or ~/.config/master-agent/hub/stt.url is missing): no models to fetch" >&2; exit 1; }
mkdir -p "$out"
fetch() { # name sha256
  local name="$1" want="$2" f="$out/$1"
  if [ -f "$f" ] && [ "$(shasum -a 256 "$f" | cut -d' ' -f1)" = "$want" ]; then
    echo "ok: $name (already there)"
    return
  fi
  echo "getting $name ..."
  curl -fL --retry 3 --retry-delay 2 -o "$f.part" "$base/$name"
  local got
  got="$(shasum -a 256 "$f.part" | cut -d' ' -f1)"
  [ "$got" = "$want" ] || { rm -f "$f.part"; echo "error: $name: sha256 $got, expected $want" >&2; exit 1; }
  mv "$f.part" "$f"
  echo "ok: $name"
}
fetch vi.tzf.gz 57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe
fetch en-es-it-pt.tzf.gz 7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20
fetch silero_vad.onnx.gz 4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13
fetch tinylid.bin.gz 40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876
echo "done: $out"
