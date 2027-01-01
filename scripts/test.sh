#!/bin/sh
# The suite the way every gate runs it: scripts/release.sh (the gate of a release) and the CI workflow (by hand):
#
#   scripts/test.sh [LOGDIR]
#
# MA_TEST_SKIP=FILE leaves out the tests the file names (the CI workflow sets it to scripts/ci-skip.txt; unset runs everything).
#
# One full run (cargo test --workspace --locked --no-fail-fast), then each test that failed in it is rerun alone, once. A test that passes alone is
# FLAKY: it is listed (on GitHub Actions also as a warning and in the job summary) and does not fail the run; it still needs a fix. A test that fails
# twice, or a cargo failure with no failing test (a build error, a crash), exits 1. The logs go to LOGDIR (default: a new temporary folder):
# test.log (the full run), failed.txt, flaky.txt, broken.txt, rerun-<n>.log.
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
say() { printf 'test: %s\n' "$*"; }
LOG=${1:-$(mktemp -d /tmp/ma-test.XXXXXX)}
mkdir -p "$LOG"
gh_note() { [ -z "${GITHUB_ACTIONS:-}" ] || printf '%s\n' "$1"; }
summary() { [ -z "${GITHUB_STEP_SUMMARY:-}" ] || printf '%s\n' "$1" >> "$GITHUB_STEP_SUMMARY"; }
passed() { awk '/^test result:/ { n += $4 } END { print n + 0 }' "$1"; }

# the test harness's own arguments: nothing, or --exact with one --skip for each name in $MA_TEST_SKIP
set --
if [ -n "${MA_TEST_SKIP:-}" ]; then
  [ -r "$MA_TEST_SKIP" ] || { say "FAIL: cannot read MA_TEST_SKIP=$MA_TEST_SKIP"; exit 1; }
  set -- --exact
  summary "Left out here (they run locally, see $MA_TEST_SKIP):"
  for t in $(sed 's/#.*//' "$MA_TEST_SKIP"); do
    set -- "$@" --skip "$t"
    say "left out: $t"
    summary "- \`$t\`"
  done
fi

say "cargo test --workspace --locked --no-fail-fast (log $LOG/test.log) ..."
if cargo test --workspace --locked --no-fail-fast -- "$@" </dev/null >"$LOG/test.log" 2>&1; then
  say "$(passed "$LOG/test.log") passed, none needed a rerun"
  summary "Tests: $(passed "$LOG/test.log") passed, none needed a rerun."
  exit 0
fi

sed -n 's/^test \(.*\) \.\.\. FAILED$/\1/p' "$LOG/test.log" | sort -u > "$LOG/failed.txt"
if [ ! -s "$LOG/failed.txt" ]; then
  tail -40 "$LOG/test.log"
  say "FAIL: cargo test failed without a failing test (a build error or a crash): see $LOG/test.log"
  exit 1
fi
# what each failed test printed, for the record (the run's own "failures:" blocks)
sed -n '/^failures:$/,/^test result:/p' "$LOG/test.log" | head -400
say "failed in the full run: $(wc -l < "$LOG/failed.txt" | tr -d ' '); each is rerun alone once"
: > "$LOG/flaky.txt"; : > "$LOG/broken.txt"
n=0
while IFS= read -r t; do
  n=$((n + 1))
  if cargo test --workspace --locked --no-fail-fast -- --exact "$t" </dev/null >"$LOG/rerun-$n.log" 2>&1 && grep -qF "test $t ... ok" "$LOG/rerun-$n.log"; then
    echo "$t" >> "$LOG/flaky.txt"
  else
    echo "$t" >> "$LOG/broken.txt"
    tail -30 "$LOG/rerun-$n.log"
  fi
done < "$LOG/failed.txt"

if [ -s "$LOG/flaky.txt" ]; then
  say "FLAKY (failed in the full run, passed alone; fix it, see docs/release):"
  sed 's/^/    /' "$LOG/flaky.txt"
  summary "FLAKY (failed in the full run, passed alone):"
  while IFS= read -r t; do
    gh_note "::warning title=FLAKY test::$t failed in the full run and passed alone (scripts/test.sh); it needs a fix, see docs/release"
    summary "- \`$t\`"
  done < "$LOG/flaky.txt"
fi
if [ -s "$LOG/broken.txt" ]; then
  say "FAILED TWICE:"
  sed 's/^/    /' "$LOG/broken.txt"
  summary "FAILED TWICE (the suite is red):"
  while IFS= read -r t; do
    gh_note "::error title=Test failed twice::$t failed in the full run and again alone"
    summary "- \`$t\`"
  done < "$LOG/broken.txt"
  say "FAIL: the suite is red ($LOG)"
  exit 1
fi
say "$(passed "$LOG/test.log") passed in the full run; every failure passed on its rerun"
exit 0
