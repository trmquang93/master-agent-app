#!/usr/bin/env bash
# The store archive of the iPhone app, with no folder of this Mac in it, checked:
#   archive-ios.sh <out dir> [xcodebuild arguments, e.g. -allowProvisioningUpdates -authenticationKeyPath ...]
# MA_EXPORT_OPTIONS=<ExportOptions.plist> also exports the IPA, to <out dir>/export. Nothing is uploaded here.
# It builds in a temporary folder: an export writes where the archive is into the IPA's Symbols.
set -euo pipefail
out="${1:?usage: archive-ios.sh <out dir> [xcodebuild arguments]}"; shift
ROOT="$(cd "$(dirname "$0")" && pwd -P)"
repo="$(dirname "$ROOT")"
mkdir -p "$out"; out="$(cd "$out" && pwd)"
[ ! -e "$out/MasterAgent.xcarchive" ] && [ ! -e "$out/export" ] || { echo "error: $out holds an archive already" >&2; exit 1; }
options="${MA_EXPORT_OPTIONS:-}"
[ -z "$options" ] || options="$(cd "$(dirname "$options")" && pwd)/$(basename "$options")"
canvas="$(cd "$ROOT/vendor/rustcanvas" && pwd -P)"
work="$(mktemp -d /tmp/ma-ios.XXXXXX)"
trap 'rm -rf "$work"' EXIT

# on the command line, so the Swift packages get it too (project settings do not reach them); the last mapping that matches wins
swift=""; c=""
for m in "$HOME=/home" "$repo=/src" "$canvas=/rustcanvas"; do
  swift="$swift -file-prefix-map \"$m\""; c="$c \"-ffile-prefix-map=$m\""
done
printf '%s\n' "MA_PATHS_REMAPPED = YES" "OTHER_SWIFT_FLAGS = \$(inherited)$swift" "OTHER_CFLAGS = \$(inherited)$c" > "$work/remap.xcconfig"

cd "$ROOT/ios"
xcodegen generate
xcodebuild archive -project MasterAgent.xcodeproj -scheme MasterAgent -configuration Release -destination 'generic/platform=iOS' \
  -xcconfig "$work/remap.xcconfig" -derivedDataPath "$work/dd" -archivePath "$work/MasterAgent.xcarchive" "$@"

if [ -n "$options" ]; then
  xcodebuild -exportArchive -archivePath "$work/MasterAgent.xcarchive" -exportPath "$work/export" -exportOptionsPlist "$options" "$@"
  ipa=("$work"/export/*.ipa)
  "$repo/scripts/check-local-paths.sh" "${ipa[0]}"
else
  # what an export would put in the IPA: the app, and the symbols made from the dSYMs
  mkdir "$work/Symbols"
  for d in "$work"/MasterAgent.xcarchive/dSYMs/*.dSYM/Contents/Resources/DWARF/*; do
    xcrun symbols -noTextInSOD -noDaemon -arch all -symbolsPackageDir "$work/Symbols" "$d" >/dev/null
  done
  "$repo/scripts/check-local-paths.sh" "$work/MasterAgent.xcarchive/Products" "$work/Symbols"
fi

ditto "$work/MasterAgent.xcarchive" "$out/MasterAgent.xcarchive"
[ -z "$options" ] || ditto "$work/export" "$out/export"
echo "OK: $out"
