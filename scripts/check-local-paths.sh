#!/bin/sh
# Fails when something that ships names a folder of this Mac (home, cargo, the checkout, the build folder, the volume it is on):
#   scripts/check-local-paths.sh <file | folder | .aab | .apk | .ipa | .zip | .tar.gz>...
set -eu
root="$(cd "$(dirname "$0")/.." && pwd -P)"
canvas="$(cd "$root/mobile/vendor/rustcanvas" 2>/dev/null && pwd -P || true)"
tmp="$(mktemp -d /tmp/ma-paths.XXXXXX)"
trap 'rm -rf "$tmp"' EXIT

for p in "$HOME" "${CARGO_HOME:-}" "${RUSTUP_HOME:-}" "${CARGO_TARGET_DIR:-}" "$root" "$canvas"; do
  case "$p" in /?*) printf '%s/\n' "$p" ;; esac
done > "$tmp/needles"
case "$root" in /Volumes/*) printf '/Volumes/%s/\n' "$(printf '%s' "$root" | cut -d/ -f3)" >> "$tmp/needles" ;; esac

[ $# -gt 0 ] || { echo "usage: $0 <file or folder>..." >&2; exit 2; }
: > "$tmp/found"
n=0
for in in "$@"; do
  [ -e "$in" ] || { echo "error: $0: no such file: $in" >&2; exit 2; }
  n=$((n+1))
  dir="$in"
  case "$in" in
    *.aab|*.apk|*.ipa|*.zip) dir="$tmp/$n"; unzip -qq "$in" -d "$dir" ;;
    *.tar.gz) dir="$tmp/$n"; mkdir "$dir"; tar -xzf "$in" -C "$dir" ;;
  esac
  [ -n "$(find "$dir" -type f | head -1)" ] || { echo "error: $0: nothing to check in $in" >&2; exit 2; }
  rc=0; LC_ALL=C grep -r -a -H -o -F -f "$tmp/needles" "$dir" >> "$tmp/found" || rc=$?
  [ $rc -le 1 ] || { echo "error: $0: could not read $in" >&2; exit 2; }
done
[ -s "$tmp/found" ] || { echo "paths: none of this Mac in $*"; exit 0; }
echo "error: folders of this Mac are in what ships ($*):" >&2
sed "s|^$tmp/[0-9]*/||" "$tmp/found" | sort | uniq -c >&2
exit 1
