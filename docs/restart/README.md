# Quit and restart from inside the window

Pass condition: inside a running window, `Ctrl-] R` then `y` ends every pane and runs the same binary again in the same terminal (same pid, same
tty); the new window has the same master claude session (same session id, `--resume`), the workers the old window took along running again (their
own `--resume`) and the same notes / focus. `Ctrl-] q` then `y` ends everything and exits 0.

| Keys (after the prefix, default Ctrl-]) | |
| --- | --- |
| `q`, then `y` | quit: ends the master and every worker; worker sessions stay on disk (`worker_start` with `resume` continues them) |
| `R` (Shift-r), then `y` | restart. `y` = the new binary runs in this terminal and the panes KEEP RUNNING (standalone: they are handed to a daemon, below; attach: the window restarts, below). `e` = restart everything (the flow at the end). `r` is unchanged: it restarts a master pane that has ended |
| `d` | detach (attach mode): the panes keep running |
| ctl | `{"op":"shutdown"}` quits (both modes); `{"op":"layout","action":"restart"}` restarts without the box |

The boxes name what happens (`ui__restart_box_100x30.snap`), the busy panes ("Busy: ana (their turn is cut, then continued once with a fixed message).") and
unsent text ("Unsent text in: ana. It is NOT kept: send or clear it first."). With busy panes the restart box also offers `w`: wait. Nothing new is
started or sent (tools say "window restarting after current turns"; the daemon holds the same flag in attach mode) and the restart runs by itself at
the first moment no pane is busy; Esc cancels; after 10 minutes (`MASTER_AGENT_RESTART_WAIT_S` for tests) it gives up and says so. The status bar says
`prefix: Ctrl-]  q quit  R restart  ? help` (the old `prefix: Ctrl-]  ? help` under 64 columns).

## Attach mode: R restarts the window, the panes keep running

Pass condition: in `master-agent attach`, `Ctrl-] R` then `y` runs the new binary in the same terminal (same pid, same tty) and attaches it to the SAME daemon: the daemon pid, every pane pid and
each pane's child processes (tool subprocesses) are the ones they were, a turn that was running goes on (it is not cut, no "continue" is typed), unsent text and the scrollback are still
there, no pane is started again, and the window has the focus / fullscreen / column / divider it had. The banner says `window restarted; the daemon and every pane kept running (daemon <version>)`.

| In the restart box of an attach window | |
| --- | --- |
| `y` | restart the window only (above). No busy / unsent-text warning: nothing is touched |
| `e` | restart everything: the flow below (daemon ends, manifest, `--resume`), for when the daemon's own code must change |
| `w` (with busy panes) | wait for idle, then restart everything |
| ctl | `{"op":"layout","action":"restart_window"}` = `y` (standalone: the handoff below); `{"op":"layout","action":"restart"}` = `e` (unchanged) |

```
prefix R -> y   preflight (<current_exe> --version, as below)
   window: ui loop ends, the layout goes to restart-ui-<window pid>.json (0600), the daemon is told nothing
   exec current_exe + the same argv, env MASTER_AGENT_RESTART_UI=<file>, MASTER_AGENT_WINDOW_RESTART=1      (pid and tty stay)
   new window: ensure_daemon finds daemon.json / daemon.sock (fixed names), hello, attach: the snapshot is rebuilt from scrollback + screen state;
   the layout is applied by pane name as the panes appear
```

What is keyed by a pid, and why nothing else was needed: the layout file by the WINDOW pid (stable across an exec); `shim-<daemon pid>/` (the home-screen master's PATH shim and choice
file), `daemon.sock` / `daemon.json`, hook / MCP sockets and the manifest belong to the daemon, which does not change. What does not update: the daemon keeps its old code until a
restart of everything (`e`); an update installed meanwhile changes the window only.

Version check: the hello of a window carries `version`; the daemon's reply carries its own. A window of another version than the daemon says `daemon is 0.5.0, window is 0.5.1: restart
everything to update the daemon (prefix R, then e)` (a daemon that reports no version: `daemon is older than 0.5.0 ...`) and works, as long as PROTO is the same; a different PROTO is
refused with both versions named. `MASTER_AGENT_TEST_DAEMON_VERSION` makes a daemon report another version (tests).

Hook and MCP: both wait up to 1.2 s (50 ms steps, only while the connect fails, so nothing is sent twice) for a socket that is not there yet; the hook ends within its 2 s and still never fails.

Tests (attach): `daemon.rs::r_in_attach_mode_restarts_only_the_window_and_keeps_the_daemon_its_panes_and_their_children` (pids, children, no new start, scrollback, draft, busy turn, focus / fullscreen /
column / divider; three restarts in a row), `::the_attach_restart_box_names_what_it_keeps_and_e_restarts_everything`, `::a_window_of_another_version_than_its_daemon_says_so_and_still_works`,
`::a_hook_sent_while_the_socket_is_briefly_absent_still_lands`, `::a_hook_with_no_socket_gives_up_within_its_budget_and_exits_0`, `ma-mcp client::tests::a_request_made_while_the_socket_is_briefly_absent_still_lands`,
`ma-core mirror::tests::a_daemon_of_another_version_is_named_plainly_and_the_same_version_says_nothing`.
The tests of the full restart (`restart_in_attach_mode_*`, `restart_restores_twenty_workers_in_order`) are unchanged: `layout restart` and `e` are that restart.

## Standalone: R, y hands the panes to a daemon and they keep running

Pass condition (`ui.rs::standalone_r_y_hands_the_panes_to_a_daemon_and_they_keep_running`, real run in tmux: `.local/qa-evidence/restart-handoff/`): in a plain `master-agent` window, `Ctrl-] R`, `y`:
the window process (same pid, same tty) becomes a client of a NEW daemon; the pid of every pane, every tool subprocess (`sleep 1000` under a pane), every screen, every unsent draft
and a turn that was running are unchanged (no "continue" is typed, nothing is started again); `daemon.json` exists with a pid that is not the window's; a second `R`, `y` is the attach-mode
window restart above; `kill -9` of the window afterwards leaves the daemon and every pane running (`master-agent attach` returns to them).

```
window (owns the PTY master fds)                    daemon: master-agent adopt --fd N   (hidden; new session; log: daemon.log)
 1 freeze: wait for requests in flight (<= 8 s), park every pane's reader between two reads, refuse writes (pane.handed)
 2 spawn adopt over a socketpair ───────────────────▶ 3 receives, SCM_RIGHTS: [control listener, master fd of every live pane]
                                                        + one JSON line: pane snapshots (scrollback + screen state + hold / busy / title / ages), ids, token, sock, seed
                                                      4 builds the panes AROUND the fds (screen replayed, reader + pid watcher), replies {"ok", pid}
 5 sends "go"  ───────────────────────────────────────▶ 6 tool layer, serves the SAME listener, writes daemon.json, replies {"live"}
 7 exec: master-agent attach ...  (pid, tty stay; env MASTER_AGENT_RESTART_NOTE, MASTER_AGENT_REAP_PIDS)
```

Nothing is closed until step 6: the window's fds close only by the exec, after the daemon says it serves. Any failure before (a timeout, a refusal, the adopt process dying, a live
error) sends `abort`, kills and waits for the adopt process, thaws the window and **falls back to `e`**: SIGTERM, manifest, `--resume`.
The banner says why: `panes not kept: <reason>` (then the usual `restored N/N` report). Nothing is lost silently. If the window dies before `go`, the daemon notices (EOF) and carries on with the panes.

What stays the same (the daemon takes them over): pane ids and names, the control socket path and token (`<window pid>.sock`; panes' `MASTER_AGENT_SOCK` and hook commands keep working), the shim dir, worker
`meta.json`, the saved state ("Resume the last work": the daemon becomes its owner), the master's session.

**Hooks during the gap**: a request that arrives while the window is frozen waits in the socket's queue and the daemon serves it; one the window had already accepted gets `code: "handoff"` ("send it again") and
the hook binary and the MCP client send it again (nothing was looked at, so nothing runs twice). Measured gap (debug build, 4 panes): window frozen to daemon serving ≈ 90 ms
(`handoff: froze in 88 ms, daemon pid .. serving after 94 ms` in the window's stderr); a loop of 150 hooks across the handoff lost none (`::standalone_r_y_...`, "spam" pane).

**Exit status of a pane that ends later.** The new daemon is not the parent of the children (the old window process, which keeps its pid through the exec, is), so it cannot `waitpid`. It polls the process table instead
(macOS: `sysctl KERN_PROC_PID`; Linux: `/proc/<pid>/stat`, untested): a zombie shows its wait status, which becomes the exit code (a signal: 1, as before). The window's `reap` thread
waits for the child only after the daemon has taken its status: each round (250 ms) it asks the daemon (`list` on the control socket, which every version answers) and removes an ended child once its pane shows as dead with an exit status, or is not in the daemon's list. A daemon that is stopped or swapped out (a loaded machine) is waited for, however late: the old fixed 1.5 s lost the status then and the board showed a crash. The waits that remain: 1.5 s when no daemon answers on `daemon.json` (nobody can be waiting), 120 s at most for one that answers and never takes the status. (A child that ends in the ~100 ms between the freeze and the exec is waited for by the old process's own waiter thread, so its status is lost: -1. A window of an older version still reaps after 1.5 s: its handoff to a new daemon has the old weakness once.) If the old window is gone (killed), launchd / init reaps the child and the status is **unknown (-1)**.
On the board unknown means *Needs you* / "(dead)", not Done: `board.rs` treats `dead && !stopped && exit_status != Some(0)` as a crash, and "(done)" needs `Some(0)` or a stop through the window.
Tests: `::standalone_r_y_...` (exit 0 and exit 3 after the handoff), `::a_kill_9_of_the_old_window_...` (-1), `::a_daemon_that_is_late_still_reads_the_exit_status_of_a_child_that_ended` (daemon stopped past the old grace: status 3), `reap.rs` unit tests.

**A pane that is slow to pause.** The freeze parks every pane's reader and waits for a write that is in flight into a pane (a child that does not read its input holds it). A pane that has ended has nothing to park (it used to fail the freeze). A slow pane does not end the handoff: the freeze is tried again for up to five tries of 8 s (`MASTER_AGENT_FREEZE_WAIT_S` sets the try; requests are let through between tries; the window's stderr says what it waits for). If a pane never catches up, nothing was touched and nothing is ended: the window goes on as it was (same process, same panes), the banner says `restart not done: <reason>; every pane keeps running here, R tries again`, and `R`, `y` asks again. Only a handoff that began and failed (daemon refused, no answer) falls back to `e` as above. Tests: `::a_restart_that_cannot_pause_a_slow_pane_keeps_the_window_and_every_pane_and_says_why`, `::a_restart_waits_for_a_pane_that_catches_up_and_then_keeps_every_pane`, `ma-core/tests/handoff.rs`.

**Behaviour change:** after `y` the window is an attach client, so closing the terminal leaves the daemon and the panes running (`master-agent attach` returns); `q` still ends everything. The daemon runs the binary at
`current_exe`, so an update installed on disk is applied to the window AND the daemon in one `y` (the panes' own claude processes are untouched).

| Box key (standalone) | |
| --- | --- |
| `y` | hand over, as above; a pane that cannot be paused: refused, the window goes on; a handoff that fails: falls back to `e` with the reason |
| `e` | restart everything (the flow below): every pane is ended and resumed with `--resume` |
| `w` (busy panes only) | wait for no busy pane, then restart everything (unchanged) |
| ctl | `restart_window` = `y`, `restart` = `e` |

Honest limits: bytes a child writes while its reader is parked wait in the kernel's pty buffer (a child that fills it blocks for the ~90 ms: not lost); a half-written escape sequence is carried in the
snapshot (`partial`); terminal queries a claude sends in the gap (cursor position, colours) go unanswered, so claude may wait for its own timeout; the **busy flag and held text** travel in the snapshot, but a `Stop` hook
that fires between freeze and `go` is served late; the in-memory state of the tool layer does not travel: the events already told to the master (`told`), the pending SESSION ask and the **user-quote ledger** (a
`worker_start` that quotes an earlier user prompt may be refused until the user types again). A handoff while another daemon answers on `daemon.json` takes its own `daemon-<slot>.json` / `.sock` (the slot is the window's pid); `MASTER_AGENT_DAEMON_SLOT=<slot> master-agent attach` reaches it. Tool calls still running through the whole patience (about 40 s) make the restart refused (the window goes on).
Not verified: real claude (fake claude only), Linux.

Code: `ma-core/src/handoff.rs` (snapshot types, SCM_RIGHTS), `pty.rs` (`adopt`, `Gate`, `proc_state`), `pane.rs` (`freeze`, `snapshot`, `Pane::adopt`), `manager.rs` (`handoff_freeze`, `adopt`, `try_enter`),
`master-agent/src/handoff.rs` (`hand_over`, `adopt_cmd`), `reap.rs`, `restart::exec_attach`.

Tests: `ui.rs::standalone_r_y_hands_the_panes_to_a_daemon_and_they_keep_running`, `::a_handoff_that_fails_falls_back_to_the_restart_and_says_why` (refusal and a daemon that never answers),
`::a_kill_9_of_the_old_window_after_the_handoff_does_not_end_the_panes`, `::the_home_screen_master_survives_the_handoff_and_quit_cleans_up_the_daemon`, `::after_a_handoff_e_restarts_everything_and_the_sessions_resume`,
`::ui_standalone_restart_box_names_y_and_e_and_ctl_restart_window_is_the_handoff`; `ma-core/tests/handoff.rs` (3), `pty.rs` and `handoff.rs` unit tests.

## Restart flow (standalone: prefix R, `e`; attach: `e` or ctl `restart`)

```
prefix R -> box "restart?" -> e
   preflight: <current_exe> --version in 3 s, exit 0         fail => banner "restart aborted: <why>", nothing touched
   standalone                                   attach (window = client, the daemon owns the panes)
   ui loop ends (panes still running)           client sends {"op":"shutdown","restart":true}
   wind_down(restart): shutdown flag,           daemon: same wind_down(restart) when its loop ends
     manifest (0600), SIGTERM every pane,       client waits <= 15 s for daemon.json to vanish, reaps the daemon
     rm socket / shim / state file
   exec current_exe + the same argv, env MASTER_AGENT_RESTART=<manifest>          (pid and tty stay)
   new process: take the manifest (deleted at once, TTL 120 s, variable removed before any pane starts)
     master: `-- <cmd>` gets `--resume <sid>`; the home screen's saved line runs once as `<line> --resume <sid>` (no home screen first)
     workers: restore.rs starts each one under its own session id (`--resume`), in the OLD PANE ORDER (so grid slots and the rail keep their order),
       at most 4 claudes loading at once; nobody waits for the master's session, and a master at the home screen or one that cannot resume does not
       hold the workers back
     per session, <= 30 s for its SessionStart (same id) -> resumed | dead card with the reason ("No conversation found ...": never replaced by a
       fresh session, `worker_start resume` works later) ; a start that failed for another reason is tried once more after 5 s
     one action per resumed session: a CUT turn (the transcript ends in the prompt or a tool call, no end_turn) gets the one fixed message
       "The window restarted (update). Your last turn was cut. Continue it ..." exactly once (never the earlier prompt: meta.json "continued" holds the
       cut turn's key, written before it is typed; a second cut of the continued turn is a new key); a worker at a dialog gets nothing
     the old window's layout (focus, zoom, hidden column, divider, rail selection; by pane NAME) is applied as each pane appears; the first key or
       click, or 30 s, ends it
     -> banner "restored 5/6; not resumed: eve (No conversation found...); cut turns continued: bob" (stays until a key) and one RESTARTED event
       with the same report plus the names, for the master
```

Pass condition: with N sessions (master + N-1 workers, any mix of idle / mid-turn / dialog / dead), the new binary starts N claudes with `--resume` of
their own session ids, under the same names, in the same pane order, with the same focus / zoom / column / divider, no prompt typed twice and no
turn silently lost, and one line says which (if any) did not come back and why.

Kept: the binary (re-exec of `current_exe`: a rebuilt binary at the same path is picked up), the command line, the master claude session, the
saved start command, the workers (those with `backend=tui`, not stopped, whose pane is alive, in a dialog or dead: `WorkerLayer::taken_along`),
notes and focus (on disk), pane focus / zoom / column / divider (by name), the order of the panes. Not kept, and said so in the report ("unsent text not
kept: ana"): text typed into an input box and not sent (never written to a file: the manifest only says that there was some), a brief or message the
window held for a dialog ("held messages lost"). No session id known (master at the home screen): a plain start, the workers still come back.
Install with `install -m 755`, not `cp`: an in-place `cp` over the running binary makes the re-exec die with exit 137 (measured); the preflight
turns that into "restart aborted" before anything is ended.

Manifest (also the format of the saved state of "Resume the last work", below; `v`: 1, additive; a reader ignores what it does not know, a 0.1.0 manifest loads: `fixtures/restart/manifest-0.1.0.json`):
`master {sid, line, busy, draft}`, `workers [{name, cwd, sid, pane, state, busy, cut, dialog, held, draft}]` in pane order. The layout of the window is a file of its
own (`restart-ui-<pid>.json`, 0600, same TTL, written by the process that owns the screen: in attach mode that is the client, not the daemon).
After a failed exec the manifest stays: `master-agent --restore [<manifest>]` (no path: the newest one) reads it whatever its age.

Code: `crates/master-agent/src/restart.rs` (manifest, `with_resume`, preflight, exec), `restore.rs` (the restore, the report),
`ma-master/src/worker_restore.rs` (snapshot, one worker back, the continue message), `worker_transcript::cut_turn`, `wind_down` / `ui` / `daemon` /
`attach_cmd` in `main.rs`, `Mode::Restart` and `ma_ui::Exit` in `ma-ui/src/app.rs`, `Request::Shutdown { restart }` in ma-proto,
`Request::Drain` (wait mode) in ma-proto / ma-core.

## Tests (headless; all green 2026-12-17)

| Pass condition | Test |
| --- | --- |
| `--resume` replaces `--resume/-r/--continue/-c/--session-id`, claude only | `master-agent` bin: `restart::tests::with_resume_replaces_session_flags_and_only_for_claude` |
| manifest 0600, taken once, expires after 120 s | `restart::tests::restart_manifest_is_0600_taken_once_and_expires` |
| shutdown flag up and manifest written before the first pane ends | `tests::wind_down_raises_the_shutdown_flag_and_writes_the_manifest_before_the_panes_end` |
| the prompt script runs the saved line first, once | `tests::default_master_shows_the_home_screen_first_and_never_starts_claude_itself` |
| every session back: 6 mixed (idle, cut, dialog, dead), own `--resume`, same names and pane order, one continue, RESTARTED names them | `ui.rs::ui_restart_restores_every_session_with_the_same_names_and_order` (attach twin: `daemon.rs::restart_in_attach_mode_restores_every_session_and_the_layout`) |
| focus / zoom / hidden column / dragged divider by name | `ui.rs::ui_restart_restores_focus_zoom_column_and_divider` |
| a cut turn is continued once per cut, the prompt never again; a finished turn gets nothing | `ui.rs::ui_restart_continues_a_cut_turn_once_per_cut`, `ui_restart_a_finished_turn_gets_no_continue`, `ma-master/tests/workers.rs::a_cut_turn_is_continued_once_and_asking_again_does_nothing`, `::a_finished_turn_has_no_cut_key_and_a_stale_one_is_skipped`, `worker_transcript::tests::a_turn_the_transcript_stops_in_the_middle_of_is_cut_and_keyed_by_its_prompt` |
| `w`: waits, refuses new work, restarts by itself, Esc cancels, the cap gives up | `ui.rs::ui_restart_wait_for_idle_waits_refuses_new_work_and_restarts_by_itself`, `::ui_restart_wait_for_idle_gives_up_at_the_cap` |
| an unsent draft is warned about before `y`, reported after, and in no file | `ui.rs::ui_restart_box_warns_about_an_unsent_draft_and_never_writes_it` |
| one session cannot resume: dead card with the reason, the rest back, no fresh session, later resume works | `ui.rs::ui_restart_reports_a_session_that_cannot_resume` |
| master at the home screen: the workers still come back | `ui.rs::ui_restart_from_the_home_screen_still_resumes_the_workers` |
| a master that cannot resume does not hold the workers back | `ui.rs::ui_restart_workers_do_not_wait_for_a_master_that_cannot_resume` |
| 20 workers: all back, in order, bounded time | `daemon.rs::restart_restores_twenty_workers_in_order` |
| a worker of another window is not taken along; pane order, not name order | `workers.rs::taken_along_ignores_workers_of_another_window`, `::the_snapshot_lists_workers_in_pane_order_with_their_session_ids` |
| a 0.1.0 manifest, unknown fields, a newer `v`, garbage: read as far as readable, never a panic; the layout file 0600, once, expires; the report text | `restart::tests::a_0_1_0_manifest_still_loads`, `::unknown_future_fields_and_a_newer_version_are_read_as_far_as_they_go`, `::the_layout_file_is_0600_taken_once_and_expires`, `restore::tests::the_report_names_what_came_back_and_what_did_not` |
| `--restore` without a manifest says so, exit 2 | `ui.rs::restore_flag_without_a_manifest_says_so_and_exits_2` |
| a failed exec leaves the manifest; `--restore` (no path: the newest) brings master and workers back under their own `--resume`, however old the file is, and deletes it | `ui.rs::restore_flag_reads_the_manifest_a_failed_exec_left` |
| `master_status` keeps the report as a `RESTORE` line until the next restart | `ui.rs::ui_restart_restores_every_session_with_the_same_names_and_order` |
| exact workers taken along | `ma-master/tests/workers.rs::taken_along_lists_alive_dialog_dead_workers_not_stopped_or_gone` |
| box text, any other key stays, no pane touched | `ui.rs::ui_prefix_R_shows_the_restart_box_and_any_other_key_stays` (snapshots `prefix_hint_100x30`, `restart_box_100x30`, `help`) |
| same pid, master `--resume <sid>` with the hooks flags, banner, alternate screen | `ui.rs::ui_restart_re_execs_in_place_and_resumes_the_master_session` |
| home-screen choice runs again with `--resume`, no home screen first, home screen back after | `ui.rs::ui_restart_from_a_home_screen_choice_runs_the_same_saved_command_with_resume` |
| standalone workers resume, RESTARTED once, no stale "pane ended" | `ui.rs::ui_restart_resumes_the_workers_and_leaves_no_stale_events` |
| preflight failure aborts (box and ctl) | `ui.rs::ui_restart_aborts_when_the_new_binary_does_not_start` |
| quit box text, exit 0, terminal restored, no pane left | `ui.rs::ui_quit_box_names_what_ends_and_y_exits_0`, `ui_terminal_restored_on_quit_sigterm_and_panic` |
| attach: new daemon, old one reaped, same window pid, master + worker `--resume`, `master_status`, RESTARTED once, second restart | `daemon.rs::restart_in_attach_mode_replaces_the_daemon_and_resumes_the_workers` |
| quit by ctl = quit by keys | `daemon.rs::quit_from_ctl_and_from_the_window_end_the_same_things`, `quitting_the_window_with_q_ends_the_daemon_and_its_panes` |
| real claude (haiku) remembers a word across a restart, same session id | `ui.rs::real_claude_master_remembers_across_a_restart` (opt-in, `--ignored`, needs `CLAUDE_CONFIG_DIR`) |

Regression proof (each fails when its line is removed): dropping `--resume` from `with_resume` fails the unit test, `ui_restart_re_execs...`,
`ui_restart_resumes_the_workers...` and the daemon test; dropping it from the home line fails `ui_restart_from_a_home...`; dropping the shutdown
flag in `wind_down` fails the wind_down test.

## Resume the last work (power loss, crash, SIGKILL, clean quit)

Pass condition: after the window and the daemon are killed with SIGKILL (or the machine loses power, or Ctrl-] q was used), the next
`master-agent` started in the same folder shows **Resume the last work** as the first, selected row of the home screen, with how long ago the work
was saved; choosing it runs the saved start command with `--resume <master session>`, resumes every worker that was alive, at a dialog or dead
(not stopped) under its own session id, types one fixed "continue" into each worker whose turn was cut, and says so ("resumed: master, workers: a, b;
cut turns continued: a", one RESTARTED event for the master). Never automatic, nothing starts at login.

```
while a window runs (home-screen mode; resume.rs, one thread, a look every 400 ms)
   compose = restart::snapshot + WorkerLayer::snapshot_workers          (the restart manifest's own struct and writer)
   changed (a worker started / ended / stopped / resumed, a session id, a turn began or ended, the start command)  or  30 s since the last write
     -> write_manifest -> <state dir>/resume-<folder name>-<fnv1a64 of the canonical folder>.json
        temp file of its own (.<name>.<pid>.tmp, 0600) -> fsync -> rename -> fsync of the folder
   nothing to save (home screen, no workers): nothing is written, an older state stays
   the file names its owner {pid, control socket}: another LIVE window (pid exists and its socket answers) owns it -> this one never writes it
   quit (prefix q, y; home Quit; restart): m.quitting() writes the final state first, while the panes still run (cut turns are known)

home screen  (master-agent home, inside the master pane)
   row shown when: the file of THIS folder parses, holds a master session or a worker, is <= 14 days old, names this folder, no live owner
   choose (Enter, r, click) -> {"op":"resume_last"} to the window
      window: re-reads and re-checks the file, claims it (writes at once, the workers still to come back stay in it), then restore::after_boot(Mode::Resume):
         workers in the old pane order, <= 4 claudes loading at once, each --resume <own sid> (worker_start resume), <= 30 s to confirm, a cut turn gets
         the one fixed message once (CONTINUE_RESUME), a stopped worker (meta.json) never
      home: runs <saved line> --resume <sid> (choice file: line 1 the command, line 2 the --resume; the prompt script joins them)
```

What the file holds: the restart manifest (`master {sid, line, busy, draft}`, `workers [{name, cwd, sid, pane, state, busy, cut, dialog, held, draft}]`),
plus `folder`, `owner {pid, sock}` and per worker `account` (its CLAUDE_CONFIG_DIR), `claim` (a copy of its claimed paths), `backend`, `focus`.
`v` stays 1 (additive). No terminal text, no scrollback, no draft text (`draft` is a boolean), nothing the user typed. A command typed as a one-off
on the home screen is never written (it could hold a secret): the line is kept only when it is one of the saved commands; without it the master cannot be
started again and the row says "master (one-off)": choosing it resumes the workers and leaves the master at the home screen.

State dir: `MASTER_AGENT_STATE_DIR`, else `state/` next to the commands file (`~/.config/master-agent/state/`): not `/tmp`, which a reboot empties.
`MASTER_AGENT_SAVE_EVERY_MS` changes the 400 ms look (tests). Only the home-screen mode saves: a master started with `-- <cmd>` has no saved command
to start it again and no home screen to offer it on.

A restart does not use this file: its manifest travels to the new process as before; the new process takes the file over at once (its workers stay in it
until they are back), so the home screen never offers the work the window itself has. After a restart the home choice file holds the plain command again
(the prompt script writes it), so a second restart, and the saved state, still know the master's command.

### Tests (headless, PTY, fake claude, all green 2026-12-18)

| Pass condition | Test |
| --- | --- |
| SIGKILL of window + daemon with master, 3 workers (one mid-turn, one at a dialog) and a stopped one: next start shows the row with the age; choosing it resumes master and the 3 under their own `--resume`, not the stopped one, one "continue" for the cut one, banner, RESTARTED, state goes on under the new daemon; no typed text in the file, 0600 | `daemon.rs::after_a_sigkill_the_home_screen_resumes_the_master_and_the_workers_and_continues_the_cut_turn` |
| the row is first and selected; every other choice (digits, arrows, click, ctrl+o, ctrl+n, ctrl+e, ctrl+d, ctrl+q) still works; `r` runs the saved line with `--resume`; the row is gone once a window has the work; snapshots 100x30, 60x20, 40x15 | `ui.rs::ui_home_offers_the_last_work_first_and_every_other_choice_still_works` (`home_resume_*`) |
| no row without a file, older than 14 days (13 is fine), nothing in it, another folder's, garbage, a live owner (a dead socket or a gone pid does not count) | `ui.rs::ui_home_offers_nothing_without_fresh_unowned_saved_work_of_this_folder`, `resume::tests::the_offer_needs_a_fresh_state_for_this_folder_with_something_in_it_and_no_live_window` |
| two folders never mix | `ui.rs::ui_two_folders_never_mix_their_saved_work`, `resume::tests::two_folders_get_two_files_and_the_same_folder_always_the_same` |
| clean quit leaves the work, cut turn known, choosing it brings master and workers back, one continue | `ui.rs::ui_a_clean_quit_leaves_the_last_work_and_choosing_it_brings_everything_back` |
| the quit itself writes the state (the periodic look is 10 min there) | `ui.rs::ui_quitting_writes_the_final_state_before_the_panes_end` |
| the file follows start, stop, resume, pane end, master session, master command | `ui.rs::ui_the_saved_state_follows_every_change_of_the_work` |
| a one-off command is never written; the workers still resume | `ui.rs::ui_a_one_off_command_is_never_written_and_the_workers_still_resume` |
| a window never overwrites what another live window has, and takes it over when that one is gone | `ui.rs::ui_a_window_leaves_the_work_another_live_window_has_alone` |
| a restart carries the work to the new process: no home screen, no row, a second restart still finds the master | `ui.rs::ui_a_restart_carries_the_saved_work_to_the_new_process` |
| atomic: a torn temp file never replaces or hides the good file, a reader never sees half a file in 300 rewrites, 0600 in a 0700 folder | `resume::tests::the_state_file_is_atomic_0600_and_a_torn_temp_file_never_replaces_the_good_one` |
| written on change, on a missing file, as a 30 s heartbeat only; the age in words; the state dir | `resume::tests::a_state_is_written_on_change_on_a_missing_file_and_as_a_heartbeat_only`, `::the_age_is_said_in_words`, `::the_state_dir_follows_the_override_else_the_commands_file` |
| the manifest round trip with the new fields; a 0.1.0 manifest still loads; the "resumed: ..." report | `restart::tests::restart_manifest_is_0600_taken_once_and_expires`, `::a_0_1_0_manifest_still_loads`, `restore::tests::the_report_names_what_came_back_and_what_did_not` |

Regression proof (each mutation fails the named tests): no `--resume` on the choice line -> the daemon test, `ui_a_clean_quit...`, `ui_home_offers_the_last...`;
stopped workers saved -> the daemon test, `ui_the_saved_state_follows...`; a write that truncates in place -> the atomic test ("half a file"); no continue ->
the daemon test and `ui_a_clean_quit...`; owner always dead -> `ui_home_offers_nothing...`, `ui_a_window_leaves...`, the offer unit test; no 14-day limit
-> `ui_home_offers_nothing...`; one key for every folder -> `ui_two_folders...`; one-off line written -> `ui_a_one_off...`; no quit hook ->
`ui_quitting_writes...`; foreign owner ignored -> `ui_a_window_leaves...`; workers still to come back left out of the file -> the daemon test;
typed text in the file, mode 0644 -> the daemon test and the unit tests.

## Deviations from the plan

- Drafts are NOT restored (the user's decision): no draft text is ever written; the box warns, the report says what was lost.
- The layout of the window is its own file (`restart-ui-<pid>.json`) in both modes instead of a `ui` object in the manifest and in `shutdown`: the
  daemon does not own the screen, and one mechanism serves both.
- The report on the banner leaves the list of names out (it must fit one line and stays until a key); the RESTARTED event has the names.
- `master_status` keeps the report as a `RESTORE` line (in memory: it ends with the process, so it lasts until the next restart).
- A worker waiting at a dialog is "resumed" as soon as its pane runs: it has no session id to report before the user answers.
- The fake claudes got `FAKE_SESSIONS` / `FAKE_CFG_DIR` / `FAKE_BUSY_FOOTER` and a uuid on every transcript record. A failed exec is staged by replacing the
  file at the binary's path with a stub that passes `--version` and then exits.

- The code lives in `restart.rs` (a new module) instead of `main.rs`, to keep `main.rs` hunks small; the manifest has no `argv` field (the
  new process has the same argv: it re-applies `with_resume` to it).
- The box counts every worker pane ("N worker(s) resume"); the banner after the restart says which really resumed.
- Attach: when the daemon does not end within 15 s the window exits with an error on stderr (the terminal is already restored) instead of a banner.
- `--resume <sid>` goes before the window's injected flags (right after the command), not at the very end.
- A narrow status bar wraps its menu onto more rows (docs/grid: status bar); `R restart` is always an entry.
- Test 10 (`quit_from_ctl...`) was already green on main: it pins the behaviour.
