# Dashboard (second arrangement)

A board of three columns, Open items | Workers | Done. `prefix l` or the `[ grid ]` / `[ dash ]` chip switches between grid and dashboard; `ui.toml` keeps the choice (`arrange = "dashboard"`, written only by the user's key or click; a saved `"rail"` reads as dashboard and is not rewritten).

## Home screen: no board

While the master pane shows the home screen (no claude started yet, or its claude ended and the home screen is back) the board is not drawn: the home screen has the whole window, with no divider, tab bar or chip, at every size. The board is there as soon as a claude runs in the master pane (any state of it, idle at its prompt included), with or without workers, and goes again when that claude exits and the home screen returns; workers that are still running stay on `prefix 2-9` and `Tab next`, and the board shows them again with the next claude. Zoom, `prefix c` and the resize keys act as before once the board is there. The window knows the home screen by the title (OSC 2, `ma_core::HOME_TITLE`) the master pane's prompt script sets before it shows it and replaces before it runs the chosen command; a master started with `-- <cmd>` has no home screen and always has the board.

## First run: no worker yet

With no worker and nothing under Done, the Workers column says so and offers three sample prompts and a demo. With the keyboard on the board (`prefix Tab`), or by a click: `1`-`3` put that sample into the master's input box, unsent (refused over typed text or at a dialog); `t`, "Try it", asks once and then sends the master a brief that has it start two workers (one reads the README, one lists TODOs and asks one question) and sum up; after `y` the keyboard stays on the board and the cursor goes to the worker that needs you, so `Enter` opens its question. That they only read is asked in the brief, not enforced. The same keys typed in the master pane go to claude. The very first window (no `ui.toml`, commands file or saved state) starts on the dashboard when it is at least 120 columns wide (the master and the board side by side) (narrower: the grid, as always), and shows the grid while it is made narrower than that; none of this is saved as the layout.

## Open items hygiene

`items add` takes an optional `worker` (kept as `worker` in `items.json`). `worker_stop` lists the open items linked to the stopped worker (that field, the item's session, or the worker's name as a word of its text) as `ITEM_LINKED` lines, for the master to close or keep; nothing is closed by itself. A `job` worker that closes by itself sends the same lines in the message that has its `WORKER_STOPPED`. `master_status` adds one `ITEMS_STALE` line when items with no due date are older than 3 days (it names them) or more than 30 are open (it names all).

## Columns

| Column | Holds |
| --- | --- |
| Open items | the open items of the focus this master is attached to (overdue first, then kind, then oldest); read-only. A card: id, due, kind (`ask` / `wait` / `later`), up to 2 lines of text |
| Workers | three sections in this order, an empty one not drawn: **Needs you** (a trust or permission dialog, or a crash: non-zero or unknown exit), **Working** (busy or starting), **Idle** (waiting for a brief). About three times as wide as a side column |
| Done | the 10 workers that ended last, newest first: panes that ended by themselves, and workers the master stopped with `worker_stop` (a card with the summary it gave, no pane); older ended panes stay panes (`prefix 2-9`, `Tab next`) |

A worker card shows the state glyph, name, the time in its state, then:

| Section | Card |
| --- | --- |
| Needs you | the question, the command it asks about, `↵ open and answer` |
| Working | the task, the current action, chips with the project folder and the branch |
| Idle | one row: name and its last answer |

The task, action and question come from claude's hooks (`work` in the pane state). Without them (an older daemon) the card falls back to the terminal title, then to the last line of the screen; claude's tips, spinner lines and banner are never shown.

## Done: stopped workers and their summary

`worker_stop` closes the pane, so a stopped worker would leave the board. It needs a `summary` (1-3 sentences: what the worker did and the result); without one the call is refused and nothing is stopped (`keep=true`, which only disowns a running pane, needs none). The summary is cleaned (control characters out, secrets redacted, at most 2000 characters) and kept, with the name, the end time and how it ended (`stopped`, or `ended` with the exit status when the pane had already exited), in **`<notes>/focus/<id>/done.json`**, next to the focus's `items.json`: `{"done": [{name, summary, ended_ms, how, status}]}`, newest first, one record per name, the newest 10 kept. The items watch reads it with the items (`BoardItems.done`), so a window restart, a detach and a second window see the same cards; a worker started or resumed again under that name loses its record. A `job` worker (stopped after its report) records the report as its summary.

| Card | Row 1 | Row 2 | Click, Enter, Space |
| --- | --- | --- | --- |
| stopped worker (record, no pane) | `✓` name, time since it ended | first line of the summary | info box |
| pane that ended by itself, no record | `✓` name, time since it ended | `ended (status N)` (last output while running) | the worker fullscreen, as before |
| pane that ended and has a record of that name | as the record | as the record | info box, with `[ full ]` |

A record whose name has a pane that runs again, or that crashed (Needs you), is not shown. The 10 are counted over panes and records together (`done_hidden` in `layout info` says how many are left out). With no worker pane at all the dashboard still shows the board while there are records.

The info box is the open item's box (a reverse-video pop-up, centred, wrapped to 64 cells at most): `[ full ]` (only with a pane) `[ x ]` and `Esc closes` in its first row, then `ended: <time> (<age> ago)`, `how: stopped by the master | exited by itself (status N)`, and the whole summary (cut with `…` only when the window is too small to hold it; a record with no summary says `no summary`). `[ x ]`, Esc, any key and a click outside close it, a click inside does nothing, `[ full ]` or `f` opens the pane fullscreen. Layout info has `mode: "ended"` and `ended_box` {name, rect, full, close}. The cursor on an ended card is not put back by a restart.

## Layout

| Board width | Result |
| --- | --- |
| 79 cells or more | three columns |
| under 79 | the workers alone; the side columns are counts at the bottom, a click brings one up |

Every worker is a card of its own. Cards shrink (boxed, padded, compact: name, task, action); when the compact ones do not fit, the column scrolls by whole cards (wheel, arrows; the selected card stays on screen), with the section heading kept on top, a thumb on the right border and `▲ N more` / `▼ N more`. No paging.

The board is beside the master or above / below it (`prefix s`: left, right, top, bottom; `master` in `ui.toml`; side by side is the default). `prefix` arrows move the keyboard that way on screen, `prefix Shift`+arrows or a drag move the divider.

| Master at | Window | Result |
| --- | --- | --- |
| left, right | 120 columns or more | side by side; the board is never under 79 cells |
| left, right | 100 to 119 | one view at a time behind a tab bar `master \| board`; `prefix Tab` or `prefix 1` switch |
| left, right | under 100 | the board takes the whole window and the master pane is hidden (`MASTER_HIDDEN_BELOW`); `prefix 1` shows it |
| top, bottom | tall enough | both full width, the flat divider between them; the board keeps at least 8 rows (`STACK_BOARD_ROWS`) |
| top, bottom | too low | drawn as master left; the choice is kept |

The colours are mixed from the terminal's background (24-bit or 256); 16 colours use the theme's own and no backgrounds, `NO_COLOR` none, an `ascii` profile plain lines.

## Keys (board focused)

| Key | Does |
| --- | --- |
| ← → | previous / next non-empty column, same row (clamped) |
| ↑ ↓, Home, End | move inside the column (in Workers: across the sections) |
| Tab, Shift-Tab | next / previous card in reading order; past the last card the keyboard goes to the master |
| Enter, Space | worker: the quick look (below); item: its worker fullscreen, or a read-only box with the full text; a Done card with a summary (a stopped worker): a box with the summary |
| Esc | keyboard back to the master |

Nothing else is typed anywhere: with the board focused no key reaches a worker's pty. `prefix z` opens / closes fullscreen on the cursor's worker (no quick look), `prefix 2-9` selects the nth worker's card, `prefix Tab` cycles master, cards, master, `prefix c` hides / shows the column.

## Mouse

Click a worker card: the quick look (below). Click an item: as Enter. Wheel over a column scrolls that column. Click the master pane: keyboard to the master. Drag the divider to resize.

## Quick look

A click, Enter or Space on a worker's card (any lane, ended ones too) opens that session in a small window over the board: a pane in a frame, 70% of the window body in width and height (at least 80x24, never more than the body). It is a pane, not a preview:

- The session is resized to the window's content while it is open and gets its old size back when you dismiss it (one SIGWINCH each way; going fullscreen from it resizes to the fullscreen instead). No other session is touched.
- It is live, and it has the keyboard: every key, Esc included, goes to the session, and so do pastes and the mouse (wheel, drag to select and copy) as in any pane. The window's own keys are the prefix keys: `prefix x` dismisses, `prefix z` is fullscreen. `prefix Tab`, `o`, `n` and `1`-`9` leave it and move on; `l` and `c` leave it too (the layout changes).
- Two buttons sit in its top edge: `[ full ]` (the fullscreen `prefix z` gives, `[ back ]` returns to the board) and `[ x ]` (dismiss). A click anywhere outside the frame, the status bar included, dismisses it and goes no further.
- Item cards keep their behaviour (Enter or a click opens the linked worker fullscreen, or the read-only box).

## Control

ctl `layout arrange_dashboard / arrange_grid / arrange_toggle` (`arrange_rail` is an alias); MCP `worker_view dashboard` (`rail` is an alias, not in the schema). Neither writes `ui.toml`. Layout info (`layout info`) gains `lanes[]` {name, count, scroll, above, below, cards[]}, `board_focus`, `cursor` and `done_hidden`.

## Tests

| Test | Proves |
| --- | --- |
| ma-ui board::*, dashboard::* | column mapping is total, item links and sort, Done keeps 10, density ladder, scroll, cursor moves, split rule |
| ui_dashboard_has_no_board_while_the_master_pane_is_at_the_home_screen, ma-ui layout::dashboard_has_no_board_at_the_home_screen | home screen alone at 80x24, 120x40, 200x50; the board once a command runs; gone again after claude exits |
| ui_dashboard_columns_by_state_120x40 | each state lands in its section (info and snapshot) |
| ui_done_a_summary_opens_the_box_and_a_live_worker_or_a_pane_without_one_opens_the_quick_look | one board: a live card and an ended pane without a record open the quick look, a stopped worker's card opens the box |
| ui_dashboard_click_opens_fullscreen_and_back | click (quick look), `[ full ]`, `[ back ]`, `prefix z` |
| ui_popup_click_on_a_card_opens_a_small_pane_in_every_lane | a click on a card of each lane opens the quick look; the pty is the box's size; dismissing puts it back |
| ma-ui popup_geom_tests::the_box_is_70_percent_of_the_body_with_a_floor_*, ui_popup_is_70_percent_of_the_body_and_the_pty_has_its_content_while_it_is_open | the box is 70% of the body (rounded), at least 80x24, at most the body, no other cap, centred; at 200x50 and 120x40 the pty is the box's content while it is open and gets its old size back on close |
| ui_popup_click_full_screen_zooms_the_pane_as_the_click_did_before | `[ full ]` in the box: the fullscreen, for a live and an ended pane |
| ui_popup_click_dismiss_button_closes_it_and_restores_the_size | `[ x ]`; one SIGWINCH on open, one on close, nobody else touched |
| ui_popup_click_outside_closes_it_and_a_click_inside_does_not | outside (master pane, row above, status bar) dismisses and goes no further |
| ui_popup_typing_reaches_the_session_and_prefix_x_leaves | text, Enter and Esc reach the session; `prefix x` / `z` / Tab are the window's |
| ui_popup_mouse_drag_selects_and_copies_like_in_a_pane | a drag in the box copies |
| ui_popup_shows_the_live_output_of_the_pane_while_it_is_open | the session's output shows with no key or click |
| ui_popup_snapshots_80x24_120x40_200x50, ui_popup_16color_draws_only_the_16_theme_colours | three sizes; 16 colours: no RGB, no 256-colour index |
| ui_dashboard_keyboard_only | the `no-mouse` profile reaches and opens 12 workers and an item; nothing typed into a worker |
| ui_dashboard_overflow_scrolls_inside_the_lane | 60 workers at 80x24 and 120x40, every name reachable |
| ui_dashboard_done_shows_the_last_10 | Done cap, newest first, crashed workers stay in Needs you |
| ui_master_sits_on_any_side, ma-ui layout::the_master_sits_on_any_of_the_four_sides | left / right / top / bottom: keys, arrows, drag, pty sizes, ui.toml, too-low window |
| ui_dashboard_snapshot_60x20_narrow | side columns collapsed to counts |
| ui_dashboard_zero_sigwinch | switching grid / dashboard resizes no worker pty |
| ui_dashboard_narrow_tab_and_master | tab bar and chip from 100 to 119 columns |
| ui_dashboard_small_window_hides_the_master_and_its_keys_bring_it_up_and_back | 80x24: board full width, hint on row 1, `prefix 1` master full width, `prefix Tab` and a click on the status bar |
| ui_dashboard_small_window_status_bar_chip_shows_the_masters_state | the hidden master's trust dialog is `!master(trust)` on the status bar |
| ui_dashboard_resize_across_100_columns_switches_live_and_keeps_the_focus_sensible | 120, 99, 100, 90, 95, 110: focus goes to the board when the master gets hidden, stays where the user put it |
| ma-ui layout::dashboard_hides_the_master_below_100_columns | the constant, 99 vs 100, home / zoom / column / grid unchanged |
| ui_dashboard_items_live | items added, done, hand-edited, unreadable, linked, unlinked |
| ui_dashboard_draws_and_takes_keys_in_every_terminal | silent, legacy and kitty terminals |
| ui_dashboard_snapshots_80x24_120x40_200x50 | the same scene at 80x24 and 99x30 (master hidden), 100x30 (tabs), 120x40 and 200x50 (split) |
| ma-master workers::stopping_without_a_summary_is_refused_and_touches_nothing_while_keep_needs_none, ::stopping_with_a_summary_keeps_an_ended_record_the_done_column_reads, ::a_pane_that_had_already_ended_is_recorded_with_its_exit_status, ::the_record_list_is_newest_first_one_per_name_and_at_most_ten, ::a_job_that_is_stopped_after_its_report_leaves_the_report_as_its_summary | the refusal, the record, its cleaning, the cap, the job |
| ma-master items_watch::a_worker_stopped_with_a_summary_reaches_the_board_at_once_and_a_window_that_starts_later_reads_it_from_the_files | the board gets it at once; the file is what a later window reads |
| ma-ui board::records_and_ended_panes_share_one_cap_of_ten_ordered_by_the_end_time, ::a_record_stands_for_the_ended_pane_of_its_name_and_gives_way_to_a_pane_that_lives_or_crashed, dashboard::an_ended_worker_is_a_done_card_with_the_first_line_of_its_summary_and_the_cursor_walks_through_it, infobox::* | the merge, the card, the box text and buttons |
| ui_done_a_stop_needs_a_summary_and_the_card_opens_a_box_that_closes_with_esc_its_button_or_a_click_outside | refusal, card, box, the three ways to close |
| ui_done_the_column_shows_the_ten_newest_ended_workers_records_included | cap of 10 over panes and records, no summary |
| ui_done_the_card_and_its_summary_come_back_after_a_window_restart | restart keeps the card and the box |
| ui_done_snapshots_80x24_120x40_200x50, ui_done_snapshot_16color | board and box at three sizes and in 16 colours |
| daemon arrange_works_through_attach, worker_view_focus_by_name_reaches_every_worker_in_grid_and_dashboard | ctl, tool, alias and focus through the daemon |
