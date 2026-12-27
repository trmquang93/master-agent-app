# Auto-update from GitHub Releases

Pass condition: a window running a release build finds a newer stable release on its own, downloads it, checks it, and puts it next to the old one
by `rename` (the running window, its panes and its workers are not touched); the chip `↻ v0.2.0` says "restart to apply"; `Ctrl-] R` then `y`
re-execs the new file and every session comes back (docs/restart). Nothing is installed unless every check passed, a file that does not run is
replaced by the old one again, and a build that did not come from the release workflow never asks the network anything.

## What it does

| | |
| --- | --- |
| Source | `GET https://api.github.com/repos/trmquang93/master-agent-app/releases/latest` (newest non-draft, non-prerelease), `If-None-Match` with the last ETag; asset `master-agent-v<ver>-<target>.tar.gz` + `.sha256` + `.minisig` |
| Sent | `User-Agent: master-agent/<version>`, `Accept`, `X-GitHub-Api-Version`. No token, no cookie, no identifier, no body. Hosts: `api.github.com`, `github.com`, `*.githubusercontent.com`, https only (redirects checked) |
| When | 20 s after the window is up, then every 6 h ± 10 min; at most one network check per hour on a machine (all windows share `update.json`); 304 costs nothing. A check you ask for ignores the gap |
| Errors | silent (no banner, no stderr): `last_error` in the overlay only; backoff 1 h, 6 h, 24 h; a rate-limit answer is waited out |
| Where | in the process that owns the tool layer: the standalone window or the daemon. Never in `hook`, `mcp`, `ctl`, `home`, `doctor`, `caps`, `serve --headless`; an attached client gets the status over the stream |
| State | `${XDG_STATE_HOME:-~/.local/state}/master-agent/`: `update.json` (0600), `update.lock` (flock: one updater at a time), `staging/`, `backup/master-agent` (one backup) |

## Checks before anything is replaced

`.minisig` is the maintainer's signature of the tarball (minisign, Ed25519; the public key is compiled in, `verify::RELEASE_PUBLIC_KEY`; see [SECURITY.md](../../SECURITY.md#release-signing)): no signature, or one that does not verify, refuses the release before the archive is opened. Also: sha256 of the tarball = the `.sha256` file (which must name this asset) = GitHub's `digest` when it gives one; size = the announced size; the
archive holds only regular files under `master-agent-v<ver>-<target>/` (no `..`, no absolute path, no link, nothing but `master-agent`, `LICENSE`,
`README.md`, `CHANGELOG.md`, `master-agent` exactly once); the file is a thin Mach-O (or ELF) of the target's CPU; `codesign --verify --strict`
(macOS; never re-signed here); `<new> --version` says `master-agent <ver>` within 3 s. Then: stage in the folder of the binary, copy the old one to
`backup/`, `rename`, run the new one in place, and on any failure put the backup back (`bad` = that version, not tried again until a newer tag).
A symlink stays a symlink (its target is replaced).

## Who may update

| Case | Result |
| --- | --- |
| `MASTER_AGENT_NO_UPDATE=1` (anything but empty, `0`, `false`) or `--no-auto-update` | no request at all, a manual check too |
| `auto_update = false` in `ui.toml` | no automatic check; `Ctrl-] u` then `c` and `master-agent update` still work |
| not built by the release workflow (no `MA_RELEASE_TARGET`), a `-`/`+` version, a `target/debug|release` path, `~/.cargo/bin` | **dev build**: never asks the network; `master-agent update` says how to update it |
| path under `/Cellar/` or a Homebrew prefix | notice only: `brew upgrade master-agent` |
| folder of the binary not writable | the update is downloaded and verified into `staging/`, the notice shows `sudo install -m 755 <staged> <exe>` |
| no asset for this target | notice "no build for this platform" |

`MASTER_AGENT_UPDATE_API=http://127.0.0.1:<port>` (loopback only, anything else is ignored) points the updater at a fake server, lifts the dev-build
guards and sets the target to `test`; a debug build then also takes `MASTER_AGENT_UPDATE_PUBKEY` (the key the fake releases are signed with; release builds ignore it); `MASTER_AGENT_UPDATE_FIRST_DELAY_MS` (only with it) shortens the 20 s. For tests; do not document it for users.

## In the window

`↻ v0.2.0` in the status bar (left of the layout chip): installed, restart to apply. `↑ v0.2.0`: on offer, this install cannot take it by itself.
Under 64 columns only the glyph. When an install finishes the bar says once, for 8 s: `Updated to v0.2.0. Restart to apply (Ctrl-] R).` The first
time a machine runs the updater: `Auto-update is on. Ctrl-] u to change.` (once, remembered in `update.json`). A click on the chip or `Ctrl-] u` opens:

```
update
master-agent 0.1.0 (running)
installed: v0.2.0, restart to apply
auto-update: on    last check: 12 min ago

[R] restart now   [c] check now   [a] turn auto-update off   [x] dismiss   [Esc] close
```

`R` is the restart box (same `y`, same busy-panes text, `w` to wait); `x` hides the chip for that version; `a` writes `auto_update` (the other lines
of `ui.toml` stay); a notice-only install shows `run: <command>` and `Enter` copies it. The master sees one line in `master_status` while an update
waits: `UPDATE\tinstalled 0.2.0; takes effect when the user restarts the window (Ctrl-] R). Do not restart it yourself.` In attach mode (the daemon answers) it reads `UPDATE\tinstalled 0.2.0; Ctrl-] R restarts the window only (the daemon runs the older binary and keeps its code); its own code needs Ctrl-] R then e (restart everything). Do not restart it yourself.`; the bar's "Updated to ..." line and `master-agent update` say the same when a daemon runs Nothing is typed into its pane
and no tool updates or restarts the window.

`master-agent update [--check | --rollback | auto on|off]`: checks, installs and prints each step. Exit 0: up to date, updated, or (`--check`) one is
available; 1: failed; 2: nothing done because of the build or a setting (dev build, opt-out, package manager, read-only folder, no build for this platform).
`--rollback` puts `backup/master-agent` back (and the binary it replaces becomes the backup).

## Releasing (the contract)

The version commit, the release build and the test run are `scripts/release.sh X.Y.Z`; it prints the push and tag commands. See [docs/release](../release/README.md).

`.github/workflows/release.yml`: one macOS job that runs the suite (`scripts/test.sh`, less `scripts/ci-skip.txt`) and then `scripts/package-release.sh` (both targets, each with `MA_RELEASE_TARGET` set, which is what makes a binary updatable, code-signed and verified (ad hoc in CI, Developer ID in what is published), packaged as above); the `publish` job leaves a **draft** release (`--prerelease` when the tag has a suffix, so `latest` never points at `v0.2.0-rc1`), which the updater never sees. `scripts/sign-release.sh vX.Y.Z` on the maintainer's Mac then builds the same archives from the tag with the same script, signs them, puts them on the draft and publishes. The tag must equal the crate version. If a test fails twice, nothing is built and the tag stays without a release: fix, then release the next patch version (see [docs/release](../release/README.md)). Asset names never change; a target can be added. The first release that has the updater cannot be reached by 0.1.0 (no updater): install it by hand once. 0.9.3 and older ignore `.minisig`, so they reach the first signed release by their old checks.

## Tests (headless: a fake GitHub on loopback, the real curl, the real binary; nothing touches the network or the real config)

| Pass condition | Test |
| --- | --- |
| numeric order, garbage tags never parse | `ma-update` `version::tests::*` |
| draft / prerelease / `-rc1` / `latest` / `v0.3` / older / same: nothing downloaded; 0.10.0 > 0.9.0 installs; the old file is the one backup | `check.rs::only_a_newer_stable_release_installs` |
| 500 / truncated / rate limit / 404 / nobody listening / a server that hangs: silent, `Failed`, backoff 1 h, 6 h, 24 h, the server's own wait obeyed, binary untouched, the timer asks nothing inside the backoff | `check.rs::offline_and_errors_are_silent`, `::a_server_that_is_not_there_or_hangs_is_given_up_on` |
| ETag → 304, no download; a 304 never hides a release that failed to install; one hour between checks | `check.rs::etag_and_min_gap`, `::a_304_never_hides_a_release_the_last_run_could_not_install` |
| only the allowed headers are sent | `check.rs::nothing_but_a_user_agent_and_the_etag_is_sent` |
| one updater at a time (lock held elsewhere: no request; two at once: one download) | `check.rs::the_lock_allows_one_updater` |
| an install waiting for a restart is known without network; shown even when updating is off; never on a dev build | `check.rs::pending_restart_is_known_without_network`, `policy.rs::an_install_waiting_for_a_restart_is_shown_even_when_updating_is_off_but_never_on_a_dev_build` |
| dismiss hides one version, the next is back; first-run line once | `check.rs::dismissing_hides_one_version_and_the_next_one_is_back`, `::the_first_run_line_is_given_once` |
| the thread checks after its delay and reports each change | `check.rs::the_background_thread_checks_and_reports_each_change` |
| no signature, another key's, a signature of other bytes, garbage, an old signed archive replayed as newer: refused, binary untouched; the compiled-in key verifies what the release key signed; only a debug test run may name another key | `install.rs::only_an_archive_the_maintainer_signed_installs`, `::the_compiled_in_key_verifies_what_the_release_key_signed`, `::a_real_configuration_trusts_the_compiled_in_key_only` |
| every checksum mismatch, a garbage or missing .sha256, a wrong size: binary byte-identical, staging empty | `install.rs::checksum_mismatch_leaves_the_binary_alone` |
| 11 hostile archives (`..`, absolute, links, extra, wrong layout, twice, nested, not a tar): each refused for its own reason, nothing extracted outside | `install.rs::hostile_archives_are_refused` |
| Mach-O of the right CPU, signature verifies (ad hoc signed copy of a real binary passes, a changed one fails), ELF | `install.rs::payload_must_be_a_signed_binary_of_this_target`, `::a_payload_of_the_wrong_kind_never_replaces_the_binary` |
| a staged binary that says another version, exits 3 or never answers never replaces anything | `install.rs::a_staged_binary_that_does_not_answer_never_replaces_anything` |
| symlink survives; new inode; a process started from the old file keeps running | `install.rs::symlink_target_is_replaced`, `::replace_gives_a_new_inode_and_leaves_the_running_binary_alone` |
| a file that fails in place is replaced by the backup byte for byte, version marked bad, retried only for a newer one | `install.rs::rollback_restores_the_backup`, `::a_bad_version_is_not_retried_until_a_newer_one` |
| an error or a crash between stage and rename keeps a valid binary; the next install sweeps the leftover | `install.rs::interrupted_install_keeps_the_old_binary` |
| auto-update turned off during the download stops before the replace | `install.rs::turning_auto_update_off_while_it_downloads_stops_before_the_replace` |
| `--rollback` swaps and swaps back; the version rolled back from is not pending and not offered again | `install.rs::manual_rollback_swaps_the_backup_in_and_back` |
| opt-out: env, flag, file (precedence), dev build, 0 requests; the file spares a manual check | `policy.rs::opt_out_means_no_request`, `::a_dev_build_makes_no_request_at_all` |
| Homebrew: notice, 0 downloads; read-only folder: staged file verified + command (skipped as root); no asset: notice; `--check` only looks | `policy.rs::homebrew_is_notice_only`, `::not_writable_dir_gives_the_manual_command`, `::a_release_without_a_build_for_this_platform_is_a_notice`, `::check_only_looks_and_installs_nothing` |
| `ui.toml`: either writer keeps the other's keys; garbage means on | `settings.rs::*`, `ma-ui` `prefs::tests::saving_the_arrangement_keeps_the_other_keys_and_lines` |
| the archive `sign-release.sh` builds and signs passes every check with the compiled-in key (opt-in, `--ignored`) | `release_archive.rs::the_signed_archive_a_release_publishes_passes_every_check` |
| dev build and opt-out make 0 requests; `update --check`, `update`, exit codes, `auto on|off`, package manager exit 2 | `master-agent` `tests/update.rs::*` |
| the status reaches `master_status` and an attached client (attach reply, event, `Request::Update`, a bad action refused); a dev daemon says nothing | `daemon.rs::update_status_reaches_the_master_status_and_an_attached_client`, `::a_daemon_of_a_dev_build_says_nothing_about_updates` |
| the master line says only what it may and never tells it to act | `ma-master` `tests/master.rs::the_update_line_says_only_what_the_master_may_know_and_never_tells_it_to_act` |
| in a PTY on a copy of the binary: installs in the background, chip + banner, nothing typed into the master, click opens the overlay, `a` / `c` / `x`, `R` then `y` re-execs the replaced file in the same process | `ui.rs::ui_update_installs_in_the_background_and_restart_applies_it` |
| the update, then `Ctrl-] R y`: the restart runs the file the updater put there, and master + five workers (idle, cut turn, trust dialog, dead) come back under their own `--resume`; `master_status` has the `RESTORE` line | `ui.rs::ui_update_then_restart_resumes_every_session_with_the_new_binary` |
| chip and overlay look (snapshots), narrow bar, notice-only + `Enter` copies, first-run line once, dev build says so | `ui.rs::ui_update_chip_and_overlay_snapshots` (`update_chip_100x30`, `update_overlay_100x30`), `::ui_update_chip_in_a_narrow_bar_is_the_glyph_alone`, `::ui_update_notice_only_install_shows_the_command_and_enter_copies_it`, `::ui_update_first_run_line_is_given_once`, `::ui_update_dev_build_has_no_chip_and_no_u_overlay_noise` |

## Deviations from the plan

- The notice-only glyph is `↑` (not `⬆`): the arrow's width is ambiguous in terminals, `↑` is one cell everywhere.
- The status bar's passive hint is unchanged (no room: it is already cut by the layout chip at 100 columns); `u update` is in the help overlay (`Ctrl-] ?`), the first-run line and the chip.
- `Updater::spawn` takes a `Config` with an `on_change` callback instead of a `Handle::subscribe`; `ma-core` stays free of `ma-update` and stores the status as plain JSON (`Manager::set_update`).
- `dismiss` keeps the master's `UPDATE` line for an installed version (a restart is still pending) and drops it for a dismissed notice.
- The workflow lives in this repository's `.github/workflows/release.yml`; the public repository (the one that tags and releases) needs the same file.
