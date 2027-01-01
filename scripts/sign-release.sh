#!/bin/sh
# Publish a release, signed. Run on the maintainer's Mac after the Release workflow went green on the tag:
#
#   scripts/sign-release.sh vX.Y.Z                    build the tag here, sign, upload to the draft release, publish
#   scripts/sign-release.sh --build-only REF DIR      a rehearsal: build and sign REF into DIR; asks and changes nothing on GitHub
#
# What is published is built on this Mac from the local tag, never taken from GitHub: CI checks that the tag builds and its draft archives are
# overwritten. The updater installs only what this key signed, so a taken-over GitHub account cannot ship a binary.
# Refuses: a tag that differs on origin, a Release run that did not succeed for that commit, a release that is not a draft, a key whose
# public half is not the one compiled into the updater.
#
# Env: MA_SIGNING_KEY (the minisign secret key, default in the maintainer's iCloud DevelopmentCertificates folder; never in the repository),
#      MA_SIGNING_PASSWORD (the key's password, fed to minisign on stdin; without it minisign asks, if the key has one),
#      MA_CODESIGN_IDENTITY (the code signing identity, default the maintainer's Developer ID in the login keychain),
#      MA_RELAY_URL (the push relay's address built into the binaries, default the line in ~/.config/master-agent/hub/relay.url; never in the repository),
#      CARGO_TARGET_DIR (default <repo>/target/sign). Needs minisign, gh, and both apple-darwin rustup targets. Docs: docs/release/README.md
set -eu

# Taken out of the environment before anything runs: the build (dependencies' build scripts), git and gh must never see it.
unset SIGNING_PASSWORD
SIGNING_PASSWORD=${MA_SIGNING_PASSWORD:-}
unset MA_SIGNING_PASSWORD

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
REPO=trmquang93/master-agent-app
KEY=${MA_SIGNING_KEY:-"$HOME/Library/Mobile Documents/com~apple~CloudDocs/DevelopmentCertificates/master-agent-release.minisign.key"}
CODESIGN_IDENTITY=${MA_CODESIGN_IDENTITY:-"Developer ID Application: Quang Tran Minh (WVYA86B7LC)"}
say() { printf 'sign-release: %s\n' "$*"; }
die() { printf 'sign-release: FAIL: %s\n' "$*" >&2; exit 1; }
usage="usage: scripts/sign-release.sh vX.Y.Z | --build-only REF DIR"

ONLY=""
if [ "${1:-}" = --build-only ]; then
  [ $# = 3 ] || die "$usage"
  REF=$2; ONLY=$3
  [ ! -e "$ONLY" ] || die "$ONLY exists"
else
  [ $# = 1 ] || die "$usage"
  TAG=$1
  printf '%s' "$TAG" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' || die "'$TAG' is not a version tag. $usage"
  REF="refs/tags/$TAG"
fi

for t in cargo minisign; do command -v $t >/dev/null || die "no $t on PATH"; done
[ -f "$KEY" ] || die "no signing key at $KEY (set MA_SIGNING_KEY)"
security find-identity -v -p codesigning | grep -qF "\"$CODESIGN_IDENTITY\"" || die "no valid code signing identity '$CODESIGN_IDENTITY' in the keychain"
COMMIT=$(git rev-parse -q --verify "$REF^{commit}") || die "no such tag or ref here: $REF"
# Only the build is given the address (hub/push.rs takes it at compile time); git and gh never see it, and nothing prints it.
RELAY=${MA_RELAY_URL:-$(cat "$HOME/.config/master-agent/hub/relay.url" 2>/dev/null | tr -d '[:space:]')}
unset MA_RELAY_URL
[ -n "$RELAY" ] || die "no relay address in ~/.config/master-agent/hub/relay.url (or MA_RELAY_URL): the release would send no notifications"

if [ -z "$ONLY" ]; then
  command -v gh >/dev/null || die "no gh on PATH"
  # the peeled line (annotated tag) comes last, so it wins
  THERE=$(git ls-remote origin "refs/tags/$TAG" "refs/tags/$TAG^{}" | tail -1 | cut -f1)
  [ "$THERE" = "$COMMIT" ] || die "$TAG on origin is ${THERE:-missing}, here it is $COMMIT"
  GREEN=$(gh run list --repo "$REPO" --workflow release.yml --commit "$COMMIT" --event push --limit 20 --json headBranch,conclusion \
    --jq "[.[] | select(.headBranch == \"$TAG\" and .conclusion == \"success\")] | length")
  [ "$GREEN" != 0 ] || die "the Release workflow has not succeeded for $TAG ($COMMIT)"
  DRAFT=$(gh release view "$TAG" --repo "$REPO" --json isDraft --jq .isDraft) || die "no release for $TAG"
  [ "$DRAFT" = true ] || die "the release $TAG is already published: release the next version instead"
fi

WORK=$(mktemp -d /tmp/ma-sign.XXXXXX)
trap 'rm -rf "$WORK"' EXIT
mkdir "$WORK/src"
git archive "$COMMIT" | tar -x -C "$WORK/src"
[ -n "$ONLY" ] && TAG="v$(sed -n 's/^version = "\(.*\)"$/\1/p' "$WORK/src/Cargo.toml" | head -1)"
PUB=$(sed -n 's/^pub const RELEASE_PUBLIC_KEY: &str = "\(.*\)";$/\1/p' "$WORK/src/crates/ma-update/src/verify.rs")
[ -n "$PUB" ] || die "no RELEASE_PUBLIC_KEY in $REF: its updater does not check signatures"

say "building $TAG ($COMMIT) for both targets"
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$ROOT/target/sign"} MA_RELAY_URL="$RELAY" MA_CODESIGN_IDENTITY="$CODESIGN_IDENTITY" "$WORK/src/scripts/package-release.sh" "$TAG"

# printf is a shell builtin: the password is never in a process's arguments
sign() {
  if [ -n "$SIGNING_PASSWORD" ]; then
    printf '%s\n' "$SIGNING_PASSWORD" | minisign -S -s "$KEY" -m "$1" -x "$1.minisig" -t "$(basename "$1")"
  else
    minisign -S -s "$KEY" -m "$1" -x "$1.minisig" -t "$(basename "$1")"
  fi
}

DIST="$WORK/src/dist"
for f in "$DIST"/*.tar.gz; do
  sign "$f" >/dev/null || die "signing $(basename "$f") failed"
  minisign -V -q -P "$PUB" -m "$f" -x "$f.minisig" || die "$KEY is not the key compiled into the updater"
  say "signed $(basename "$f")"
done

if [ -n "$ONLY" ]; then
  mkdir -p "$ONLY" && cp "$DIST"/* "$ONLY/"
  say "rehearsal: $ONLY"
  exit 0
fi

# only these six files may be on the release
for name in $(gh release view "$TAG" --repo "$REPO" --json assets --jq '.assets[].name'); do
  [ -f "$DIST/$name" ] || gh release delete-asset "$TAG" "$name" --repo "$REPO" --yes
done
gh release upload "$TAG" "$DIST"/* --clobber --repo "$REPO"
mkdir "$WORK/check"
gh release download "$TAG" --dir "$WORK/check" --repo "$REPO"
diff -r "$DIST" "$WORK/check" >/dev/null || die "what is on the draft release is not what was signed: not published"
gh release edit "$TAG" --draft=false --repo "$REPO"
say "published https://github.com/$REPO/releases/tag/$TAG"
