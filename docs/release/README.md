# Releasing

One command makes the version commit and proves it; a person pushes, tags and watches the Release workflow, then one command on the maintainer's Mac signs and publishes.

| Step | Who | What |
| --- | --- | --- |
| 1 | `scripts/release.sh X.Y.Z` | from a clean `development`: the "Version X.Y.Z" edits, release build, `--version` check, the suite (`scripts/test.sh`), then the commit |
| 2 | you | run the three commands it prints: push `development`, tag `vX.Y.Z`, push the tag; nothing is pushed or tagged by the script |
| 3 | Release workflow (`.github/workflows/release.yml`) | tag = crate version, the suite again on a runner with the same command (`scripts/test.sh`, less `scripts/ci-skip.txt`), then the arm64 and x86_64 archives (`scripts/package-release.sh`) in one macOS job, and a **draft** release, on `macos-26-intel` (one runner to wait for, started in seconds where `macos-latest` queued for minutes to hours; `gh workflow run Release --ref <branch>` is a dry run that publishes nothing); no `gh run rerun`: a flaky test is already rerun inside the job |
| 4 | you, on the maintainer's Mac | `scripts/sign-release.sh vX.Y.Z`: builds both targets from the local tag, signs them with the release key, replaces the draft's assets and publishes ([below](#signing-scriptssign-releasesh-vxyz)) |
| 5 | you, after 4 succeeded | fast-forward `main` to the released commit (`git push origin vX.Y.Z^{commit}:refs/heads/main`), then install from the archive with `install -m 755`, never `cp`; `main` never moves before this |
| - | optional | `scripts/ship-check.sh`, when step 1's verdict says RECOMMENDED |

## Signing: scripts/sign-release.sh vX.Y.Z

The updater installs only archives signed by the release key (minisign, Ed25519; public half: `RELEASE_PUBLIC_KEY` in `crates/ma-update/src/verify.rs`). The private key is never in the repository or on GitHub: the script reads `MA_SIGNING_KEY`, by default `master-agent-release.minisign.key` in the maintainer's iCloud `DevelopmentCertificates` folder, mode 600.

Needs `minisign` (`brew install minisign`), `gh` logged in, `cargo` and both apple-darwin rustup targets.

The key has a password, typed at each release. At a terminal, hand it over without putting it in the shell history:

```sh
printf 'key password: '; read -rs MA_SIGNING_PASSWORD; echo
MA_SIGNING_PASSWORD="$MA_SIGNING_PASSWORD" scripts/sign-release.sh vX.Y.Z; unset MA_SIGNING_PASSWORD
```

The script takes `MA_SIGNING_PASSWORD` out of the environment before it runs anything and feeds it to `minisign` on stdin only: the build, `git` and `gh` never see it, and nothing prints or stores it. Without the variable `minisign` asks for the password itself. A forgotten password is a lost key (below).

### Code signature

The same script signs both binaries with `Developer ID Application: Quang Tran Minh (WVYA86B7LC)` from the login keychain (`MA_CODESIGN_IDENTITY` names another one) and stops before the build when it is not there. CI's binaries stay ad hoc: the certificate is not exported. `scripts/package-release.sh` gives every build the identifier `io.github.trmquang93.master-agent` and checks it and the team, so the designated requirement is the same for every version and macOS keeps a permission (Accessibility) across updates. Do not change the identifier or the team: every user would have to give it again. The signature has Apple's timestamp (needs the network), so it outlives the certificate. No hardened runtime and no notarization: every install path is `curl`, which sets no quarantine flag.

It refuses: a tag that is not the same commit on origin; no successful Release run for that commit; a release that is already published; a key that is not the compiled-in one. It builds what `git archive` gives for the tag, so nothing uncommitted gets in, and publishes only after the draft's assets, downloaded again, are byte for byte what it signed.

`scripts/sign-release.sh --build-only <ref> <dir>` is a rehearsal: build and sign into `<dir>`, nothing on GitHub is read or changed.

Never publish a draft by hand: it holds CI's unsigned archives, which 0.9.3 and older would install and newer versions refuse. A new Mac needs the key file (iCloud) before it can release. Changing the key: ship a release signed with the old key that has the new `RELEASE_PUBLIC_KEY`, sign with the new one from the next release on.

Turning the signature on needed nothing from installed copies: 0.9.3 ignores the `.minisig` assets and updates as before; the version it installs requires them.

## scripts/release.sh X.Y.Z [--no-test]

Refuses: a dirty tree; a branch other than `development`; `development` behind `origin/development`; a version not greater than the last `v*.*.*` tag; a
`Cargo.toml` version that is not the last tag's (an earlier release left half done); an empty `[Unreleased]`.

The edits are the ones of the commits `bb27e39` and `649e7e0`: the workspace version and the inter-crate versions in the `Cargo.toml` files, `Cargo.lock`, the
version line of each snapshot that prints it (`ui__home_*.snap`, `ui__update_overlay_100x30.snap`), the `V=vX.Y.Z` line of the README install snippet, and in
`CHANGELOG.md` `[Unreleased]` becoming `[X.Y.Z] - date` with its link line above a fresh empty `[Unreleased]`. Snapshots are not accepted blindly: each
must change by exactly one line, and that line must differ only by the version (and the spaces that keep the box border in place); anything else stops the script
with the tree left as it is. Any other changed file stops it too.

Tests: `scripts/test.sh`, see below. A red run leaves the edits in the tree (`git restore .` undoes them); the commit is made only after a green run.
`--no-test` makes the edits and the commit only.

## The install address

`https://master-agent-app.web.app` is a Firebase Hosting site ([firebase.json](../../firebase.json)) that redirects to [install.sh](../../install.sh) on the default branch, so a change to the script needs no deploy. After a change to `firebase.json`: `npx firebase-tools@15 deploy --only hosting`.

## The relay address

The phone apps are built with it too, and use no other ([app](../../mobile/README.md#your-own-relay)): `mobile/build-ios.sh` and `build-android.sh` take `MA_RELAY_URL`, else the same file, and print `relay: built in`. A store build that prints `relay: none` has no notifications and no remote access: do not upload it. The dictation model packs' base URL is built into the phone apps the same way (`MA_STT_BASE`, else `~/.config/master-agent/hub/stt.url`; [dictation models](../../mobile/README.md#dictation-models)); a build without it hides dictation.

The hub's notifications go through a relay whose address is kept out of git ([hub](../hub/README.md#notifications)). `scripts/sign-release.sh` builds it into the published binaries from `~/.config/master-agent/hub/relay.url` on the maintainer's Mac (`MA_RELAY_URL` overrides it) and stops when there is none. CI's draft archives have no address: they are replaced before the release is published.

## scripts/test.sh: the suite, one command for every gate

`scripts/release.sh`, the Release workflow (on the tag) and the CI workflow (by hand) all run `scripts/test.sh [LOGDIR]`, so a release cannot pass on the Mac
and fail on the runner for a reason of the gate's own. One full run (`cargo test --workspace --locked --no-fail-fast`), then each test that failed in it is
rerun alone, once.

The CI and Release workflows leave out the tests named in [`scripts/ci-skip.txt`](../../scripts/ci-skip.txt) (`MA_TEST_SKIP`): they failed or
flaked on GitHub runners. `scripts/release.sh` and a plain `scripts/test.sh` run them all, so **the local run is their only gate**: do not
publish a release without it.

Results:

| Result | Exit | What it means |
| --- | --- | --- |
| all passed | 0 | green |
| failed, then passed alone: **FLAKY** | 0 | green, but the test depends on timing or load; listed in the output, and on GitHub as a warning and in the job summary. Fix it in a PR (below) |
| failed twice | 1 | red: a broken test or a broken build. The release stops (no archive, no release) |
| cargo failed with no failing test | 1 | red: a build error or a crash |

The Release and CI workflows keep the logs as the `test-logs` artifact of the run (`test.log`, `failed.txt`, `flaky.txt`, `broken.txt`, `rerun-<n>.log`).

### When the tag run fails

- **FLAKY only**: nothing to do for this release (it was published). Open a PR that makes the test independent of time and load (below).
- **Failed twice**: read `test-logs` (`gh run download <run id> -n test-logs`), run `scripts/test.sh` on the release commit to see whether it fails on the Mac too,
  fix it in a PR to `development`, then release the next patch version with `scripts/release.sh`. The tag that failed stays as it is: it has no GitHub
  release, so no installed copy ever sees it. Do not rerun the job hoping for green: a test that fails twice in one job is not luck.

### Tests that depend on time

A test must not depend on how fast the machine is. TTLs, lockouts and quiet periods are tested with a clock the test moves (`Auth::with_clock` in
`crates/master-agent/src/remote/auth.rs`, `Pane::state_at` in `crates/ma-core/src/pane.rs`), never with `thread::sleep` against a short TTL; a test that
waits for something waits for the thing itself (a line on the screen, a file, a message) with a deadline a loaded machine cannot reach. Fixed this way:
`remote::auth::tests::a_session_slides_while_it_is_used_and_ends_when_it_is_not` (v0.6.0 tag run, twice), the `pane::tests` repaint and fresh-pane tests,
and earlier (#8, #22, #23) `api::serve_headless_binary`, `ui_done_snapshot_16color`, `ui_home_claude_gets_hooks_then_home_is_no_claude_again`,
`ui_popup_click_on_a_card_opens_a_small_pane_in_every_lane`, `ui_a_click_on_the_status_bar_never_reaches_the_pane_below`,
`ui_dashboard_small_window_status_bar_chip_shows_the_masters_state`, `ui_restart_box_warns_about_an_unsent_draft_and_never_writes_it`.

Flaky on the runner, and now in `scripts/ci-skip.txt`: `ui_dashboard_snapshots_80x24_120x40_200x50` (1 of 7 CI runs of the change that added this section: at 80x24 the
board's item cursor sat on `i1` instead of the first card `i3`; it passed alone). Far above the runner's load (the suite under `taskpolicy -c utility` with 12 busy loops on a 10-core Mac, 2.8 times
slower) about a dozen UI tests that drive keys, restarts and snapshots still fail in a run, a different set each time (`ui_done_snapshots_80x24_120x40_200x50`,
the one named here before, is one of them). A FLAKY line in a run names the next one to fix.

## Is the ship check needed?

`scripts/ship-needed.sh [FROM [TO]]` (default: last tag to `HEAD`; `release.sh` prints it at the end, and never runs the check) says:

- **RECOMMENDED**: a file the check exercises changed since the tag (`crates/ma-core/src/detect.rs`, `fixtures/screens`, `crates/ma-mcp`, `crates/ma-guard/src`,
  `crates/ma-master/src/events.rs`, `crates/ma-master/src/worker_tools.rs`, `crates/master-agent/src/main.rs` (the claude shim), `crates/master-agent/tests/mcp.rs`,
  `scripts/ship-check.sh`), or the installed `claude` is not the version named below;
- **not needed**: no path it covers changed and the claude version is the recorded one.

`scripts/ship-check.sh` is optional: it needs a logged-in `claude` and a quiet machine. When it fails under load (many claude sessions, a busy CPU),
rerun it on a quiet machine before suspecting the code. Run from a master-agent window, put the real claude first on PATH (the window's shim is a claude that does not run outside it). After a pass with a new claude, change the line below in the next commit.

Ship-check last passed with claude: 2.1.358
