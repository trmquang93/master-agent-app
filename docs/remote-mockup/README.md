# Remote control, phone mockup

Static clickable mockup of the phone page for master-agent remote control (see `RESEARCH-remote-web.md` in the worktree, local and untracked: structured first, terminal as drill-down). Fake data, no backend, no build step.

Open `index.html` in a browser. On a desktop it shows a screen picker and a phone-sized frame; on a phone (or with `?bare`) it is the app itself.

| Query | Effect |
|---|---|
| `?bare` | app only, no desktop stage |
| `?theme=light\|dark` | force a theme (default: the phone's) |
| `?sim` | fake iPhone safe areas (status bar, island, home indicator) |
| `?still` | no animation (fixed spinner frame, no blink) |
| `?clean` | hide the dashed "mock:" helpers |

Numbers on screen: QR life 2 min and the 60 s lockout are the spike's (`remote_web_ttl` 120, `LOCKOUT`); "7 days" signed in is the research recommendation (§8 #5), the spike itself uses a fixed 24 h.

Routes are hashes, `#screen/state`: the full list is `ROUTES` in `mock.js`.

Look: the TUI's. State dots, colours and lane names come from `crates/ma-ui/src/dots.rs` and `board.rs` (busy ● amber, idle ○ green, dialog ! crimson, dead ✗, done ✓, starting ◌; lanes Needs you / Working / Idle / Done, plus Open items). Selected = reverse video.

## Evidence
`node docs/remote-mockup/tools/capture.mjs <out>` screenshots every state (390x844 and 430x932, light and dark, plus landscape for terminal, worker, dialog) and checks each: no console errors, no sideways overflow, tap targets >= 44x44, inputs >= 16px, controls inside the safe area, text contrast. `tools/flow.mjs <out>` clicks through the main flows. Both need `playwright-core` (path in `PLAYWRIGHT_CORE`) and Google Chrome.
