#!/bin/sh
# The two release archives, from the source tree this script is in, into dist/:
#
#   scripts/package-release.sh vX.Y.Z
#
# Used by the Release workflow (as the gate and dry run) and by scripts/sign-release.sh (what is published), so they cannot differ.
# The asset names and the MA_RELEASE_TARGET marker are a contract with the updater of every installed copy (crates/ma-update):
#   master-agent-<tag>-<target>.tar.gz   holding  master-agent-<tag>-<target>/{master-agent,LICENSE,README.md,CHANGELOG.md}
#   master-agent-<tag>-<target>.tar.gz.sha256    (shasum -a 256 output)
#   master-agent-<tag>-<target>.tar.gz.minisig   (the maintainer's signature, added by sign-release.sh)
# Add targets, never rename. A binary built without MA_RELEASE_TARGET never updates itself.
#
# Env: CARGO_TARGET_DIR (default <repo>/target),
#      MA_CODESIGN_IDENTITY (sign-release.sh sets it: the Developer ID in the Mac's keychain). Unset, as on CI: ad hoc.
# With a Developer ID, macOS knows every version as the same program (identifier + team), so a permission given to it (Accessibility for
# `hub install`) stays across updates. No hardened runtime and no notarization: install.sh and the updater fetch with curl, which sets no
# quarantine flag, so Gatekeeper asks for neither.
set -eu
cd "$(dirname "$0")/.."

VERSION_TAG=${1:?usage: scripts/package-release.sh vX.Y.Z}
IDENTITY=${MA_CODESIGN_IDENTITY:--}
# never change either: what a permission the user gave is tied to
IDENTIFIER=io.github.trmquang93.master-agent
TEAM=WVYA86B7LC
TARGET_DIR=${CARGO_TARGET_DIR:-target}
crate="$(cargo pkgid -p master-agent | sed 's/.*[#@]//')"
[ "v$crate" = "$VERSION_TAG" ] || { echo "$VERSION_TAG does not match the crate version $crate" >&2; exit 1; }

mkdir dist
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  CARGO_TARGET_DIR="$TARGET_DIR" MA_RELEASE_TARGET="$target" scripts/remap-paths.sh cargo build --release --locked --target "$target" -p master-agent
  bin="$TARGET_DIR/$target/release/master-agent"
  CARGO_TARGET_DIR="$TARGET_DIR" scripts/check-local-paths.sh "$bin"
  # the linker signs arm64 output; a cross-built x86_64 binary is unsigned until here. The updater refuses a binary whose signature does not verify.
  if [ "$IDENTITY" = - ]; then
    codesign --force --sign - --identifier "$IDENTIFIER" "$bin"
    codesign --verify --strict "$bin"
  else
    codesign --force --timestamp --sign "$IDENTITY" --identifier "$IDENTIFIER" "$bin"
    codesign --verify --strict -R="identifier \"$IDENTIFIER\" and anchor apple generic and certificate leaf[subject.OU] = $TEAM" "$bin"
  fi
  # the binary is the architecture of its name
  case "$target" in aarch64-*) arch=arm64 ;; *) arch=x86_64 ;; esac
  test "$(lipo -archs "$bin")" = "$arch"
  name="master-agent-$VERSION_TAG-$target"
  mkdir "$name"
  cp "$bin" LICENSE README.md CHANGELOG.md "$name/"
  tar -czf "dist/$name.tar.gz" "$name"
  (cd dist && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256" && cat "$name.tar.gz.sha256")
  # exactly the members the updater accepts
  test "$(tar -tzf "dist/$name.tar.gz" | LC_ALL=C sort | tr '\n' ' ')" = "$name/ $name/CHANGELOG.md $name/LICENSE $name/README.md $name/master-agent "
  # a binary that says the version it is released as, when this machine can run it: natively, or x86_64 under Rosetta
  run=""
  if [ "$(uname -m)" = "$arch" ]; then run="exec"; elif [ "$arch" = x86_64 ] && arch -x86_64 /usr/bin/true 2>/dev/null; then run="arch -x86_64"; fi
  if [ -n "$run" ]; then
    test "$($run "$name/master-agent" --version)" = "master-agent ${VERSION_TAG#v}"
  else
    echo "::notice::$target binary not run: this machine ($(uname -m)) cannot run it"
  fi
done
ls -l dist
