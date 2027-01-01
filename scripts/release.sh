#!/bin/sh
# The mechanical part of a release, in one command, from a clean checkout of development:
#
#   scripts/release.sh X.Y.Z             version commit, release build, tests (scripts/test.sh: a failed test is rerun alone once)
#   scripts/release.sh X.Y.Z --no-test   only the edits, the lock check and the commit
#
# Refuses: a dirty tree, a branch other than development, a development behind origin/development, a version that is not greater than the
# last v*.*.* tag, a tree whose version is not the last tag's, an empty [Unreleased] in CHANGELOG.md.
# Makes the commit "Version X.Y.Z" the way the earlier ones were made (bb27e39, 649e7e0): the workspace version and the inter-crate versions
# in the Cargo.toml files, Cargo.lock, the version line of the snapshots that show it (one line each, a pure version change or the script stops),
# the V=vX.Y.Z line of the README install snippet, CHANGELOG [Unreleased] -> [X.Y.Z] - date with its link line and a fresh empty [Unreleased].
# The commit is made after the build and the tests pass: a red run leaves the edits in the tree (undo: git restore .).
# Never pushes, never tags: it prints the commands. It does not run ship-check; it prints scripts/ship-needed.sh's verdict.
#
# Env: CARGO_TARGET_DIR (default <repo>/target), RELEASE_DATE (default today, YYYY-MM-DD). Docs: docs/release/README.md
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
say() { printf 'release: %s\n' "$*"; }
die() { printf 'release: FAIL: %s\n' "$*" >&2; exit 1; }

NEW=""; RUN_TESTS=1
for a in "$@"; do
  case "$a" in
    --no-test) RUN_TESTS=0 ;;
    -*) die "unknown option $a (usage: scripts/release.sh X.Y.Z [--no-test])" ;;
    *) [ -z "$NEW" ] || die "one version only"; NEW=$a ;;
  esac
done
[ -n "$NEW" ] || die "usage: scripts/release.sh X.Y.Z [--no-test]"
printf '%s' "$NEW" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || die "'$NEW' is not X.Y.Z (a pre-release tag is made by hand)"

# --- refusals, before anything is touched ---
BRANCH=$(git rev-parse --abbrev-ref HEAD)
[ "$BRANCH" = development ] || die "on '$BRANCH': release from development"
[ -z "$(git status --porcelain)" ] || { git status --short >&2; die "the tree is not clean"; }
if git fetch --quiet origin development 2>/dev/null && git rev-parse -q --verify origin/development >/dev/null; then
  [ "$(git rev-list --count HEAD..origin/development)" = 0 ] || die "development is behind origin/development: pull first"
  AHEAD=$(git rev-list --count origin/development..HEAD)
  [ "$AHEAD" = 0 ] || say "note: $AHEAD commit(s) are not on origin/development yet; they ship in this release once it is pushed"
else
  say "note: could not fetch origin/development, so \"up to date\" was not checked"
fi

command -v cargo >/dev/null || die "no cargo on PATH (rustup's bin dir?)"
LAST=$(git tag --list 'v[0-9]*.[0-9]*.[0-9]*' --sort=-v:refname | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | head -1) || true
[ -n "$LAST" ] || die "no v*.*.* tag: nothing to be greater than"
git merge-base --is-ancestor "$LAST" HEAD || die "$LAST is not an ancestor of HEAD"
OLD=${LAST#v}
if ! awk -v a="$NEW" -v b="$OLD" 'BEGIN { split(a, x, "."); split(b, y, "."); for (i = 1; i <= 3; i++) { if (x[i] + 0 > y[i] + 0) exit 0; if (x[i] + 0 < y[i] + 0) exit 1 } exit 1 }'; then
  die "$NEW is not greater than the last tag $LAST"
fi
CUR=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
[ "$CUR" = "$OLD" ] || die "Cargo.toml says $CUR but the last tag is $LAST: an earlier release was left half done; settle it first"

grep -q '^## \[Unreleased\]' CHANGELOG.md || die "CHANGELOG.md has no '## [Unreleased]'"
BODY=$(awk '/^## \[Unreleased\]/ { f = 1; next } /^## \[/ { f = 0 } f' CHANGELOG.md | grep -c '[^[:space:]]' || true)
[ "$BODY" -gt 0 ] || die "[Unreleased] in CHANGELOG.md is empty: nothing to release"
grep -q "^\[$OLD\]: " CHANGELOG.md || die "CHANGELOG.md has no '[$OLD]: <url>' link line to copy"
grep -q "^V=v$OLD; " README.md || die "README.md has no 'V=v$OLD; ' install line"

say "$LAST -> v$NEW, $BODY line(s) in [Unreleased]"

# --- the edits ---
OLDRE=$(printf '%s' "$OLD" | sed 's/\./\\./g')
DATE=${RELEASE_DATE:-$(date +%Y-%m-%d)}
rewrite() { f=$1; shift; "$@" < "$f" > "$f.new" && cat "$f.new" > "$f" && rm -f "$f.new"; }

rewrite Cargo.toml sed "s/^version = \"$OLDRE\"\$/version = \"$NEW\"/"
for f in crates/*/Cargo.toml; do
  rewrite "$f" sed "s/^\(ma-[a-z]* = { version = \"\)$OLDRE\(\", path = \)/\1$NEW\2/"
done
rewrite Cargo.lock awk -v old="$OLD" -v new="$NEW" '
  /^name = "(ma-[a-z]+|master-agent)"$/ { fix = 1; print; next }
  fix && $0 == "version = \"" old "\"" { print "version = \"" new "\""; fix = 0; next }
  { fix = 0; print }'
rewrite README.md sed "s/^\(V=v\)$OLDRE; /\1$NEW; /"
rewrite CHANGELOG.md awk -v old="$OLD" -v new="$NEW" -v date="$DATE" '
  function rep(s, a, b,   out, i) { out = ""; while ((i = index(s, a)) > 0) { out = out substr(s, 1, i - 1) b; s = substr(s, i + length(a)) } return out s }
  /^## \[Unreleased\]/ && !h { print; print ""; print "## [" new "] - " date; h = 1; next }
  index($0, "[" old "]: ") == 1 && !l { print rep($0, old, new); l = 1 }
  { print }'
# the snapshots that print the version: only that, and the padding to the box border that its length moves
SNAPS=$(grep -rlE "master-agent +$OLDRE( |\$)" crates/master-agent/tests/snapshots || true)
[ -n "$SNAPS" ] || die "no snapshot shows the version $OLD: the script no longer matches the tests"
for f in $SNAPS; do
  OLD=$OLD NEW=$NEW rewrite "$f" perl -pe '
    BEGIN { $o = $ENV{OLD}; $n = $ENV{NEW}; $d = length($n) - length($o) }
    if (s/(master-agent +)\Q$o\E(?= |$)/$1$n/ && $d) {
      s/( +)(\xe2\x94\x82\s*)$/ length($1) - $d < 1 ? die("no room for the longer version") : (" " x (length($1) - $d)) . $2 /e or die "no closing border to pad against";
    }'
done

# --- the edits are what a version commit is made of, nothing else ---
OTHER=$(git status --porcelain | awk '{ print $2 }' | grep -Ev '^(CHANGELOG\.md|Cargo\.lock|Cargo\.toml|README\.md|crates/[^/]+/Cargo\.toml|crates/master-agent/tests/snapshots/[^/]+\.snap)$' || true)
[ -z "$OTHER" ] || die "unexpected changes (left in the tree): $OTHER"
for f in $SNAPS; do
  [ "$(git diff --numstat -- "$f" | cut -f1,2)" = "$(printf '1\t1')" ] || die "$f changed by more than one line: not a pure version change (left in the tree)"
  git diff -U0 -- "$f" | grep -E '^[-+][^-+]' | tr -s ' ' | OLD=$OLD NEW=$NEW awk '
    function del(s, v,   i) { i = index(s, v); return substr(s, 1, i - 1) substr(s, i + length(v)) }
    NR == 1 { a = del(substr($0, 2), ENVIRON["OLD"]) } NR == 2 { b = del(substr($0, 2), ENVIRON["NEW"]) } END { exit a != b }' \
    || die "$f: the line changed by more than the version (left in the tree)"
done
git grep -nE "^(version = |ma-[a-z]* = \{ version = )\"$OLDRE\"" -- 'Cargo.toml' 'crates/*/Cargo.toml' && die "the old version is still in a Cargo.toml (left in the tree)"
cargo metadata --locked --format-version 1 >/dev/null || die "Cargo.lock does not match the Cargo.toml files after the bump (left in the tree)"

# --- build and test ---
if [ "$RUN_TESTS" = 1 ]; then
  TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
  export CARGO_TARGET_DIR="$TARGET"
  LOG=$(mktemp -d /tmp/ma-release.XXXXXX)
  say "building the release binary (log $LOG/build.log)"
  cargo build --release --locked -p master-agent >"$LOG/build.log" 2>&1 || { tail -30 "$LOG/build.log"; die "the release build failed (edits left in the tree)"; }
  GOT=$("$TARGET/release/master-agent" --version) || die "the release binary does not run"
  [ "$GOT" = "master-agent $NEW" ] || die "the release binary says '$GOT', not 'master-agent $NEW'"
  say "release binary says: $GOT"

  # the gate of the release (the Release workflow runs no tests): one full run, each failed test rerun alone once, FLAKY ones listed
  MA_TEST_SKIP= scripts/test.sh "$LOG" || die "the suite is red (edits left in the tree; $LOG/test.log). If the machine is busy, rerun on a quiet one before suspecting the code"
else
  say "--no-test: the release build and the tests were skipped"
fi

# --- the commit ---
git add -u
git commit -q -m "Version $NEW"
SHA=$(git rev-parse --short HEAD)
say "committed $SHA \"Version $NEW\""
git show --stat --format= HEAD

say "ship-check verdict (never run by this script):"
scripts/ship-needed.sh "$LAST" HEAD | sed 's/^/    /'
VERIFIED=$(sed -n 's/^Ship-check last passed with claude: *\([0-9][0-9.]*\).*/\1/p' docs/release/README.md 2>/dev/null | head -1) || true
say "last claude the ship check passed with: ${VERIFIED:-not recorded}"

MAIN_NOTE=""
PUB=$(sed -n 's/^pub const RELEASE_PUBLIC_KEY: &str = "\(.*\)";$/\1/p' crates/ma-update/src/verify.rs)
git rev-parse -q --verify origin/main >/dev/null && ! git merge-base --is-ancestor origin/main HEAD && MAIN_NOTE="; NOTE: origin/main is not an ancestor of the release commit: this is not a fast-forward, stop and look"
cat <<EOF

release: nothing was pushed or tagged. When you are ready:
    git push origin development
    git tag -a v$NEW -m "Version $NEW"
    git push origin v$NEW        # the Release workflow builds and leaves a draft

AFTER the Release workflow succeeded (it leaves a draft release), sign and publish from this Mac:
    scripts/sign-release.sh v$NEW

AFTER it is published (main does not move before):
    git push origin v$NEW^{commit}:refs/heads/main        # fast-forward main to the released commit$MAIN_NOTE
    V=v$NEW; A=\$(uname -m | sed s/arm64/aarch64/); N=master-agent-\$V-\$A-apple-darwin
    gh release download \$V -p "\$N.tar.gz*" -D /tmp/ma-\$V && (cd /tmp/ma-\$V && shasum -a 256 -c \$N.tar.gz.sha256 && minisign -Vm \$N.tar.gz -P $PUB && tar xz -f \$N.tar.gz)
    install -m 755 /tmp/ma-\$V/\$N/master-agent ~/.local/bin/        # install, never cp
EOF
