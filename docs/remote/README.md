# Remote control from a phone

Watch and steer the window's panes from a phone on the same Wi-Fi. The phone installs nothing: it scans a QR and uses its browser. The Mac installs nothing: the page, its scripts and the terminal emulator are inside the `master-agent` binary, and nothing is fetched from the network.

## Off until you start it

No flag, no key: no listener, no thread, nothing served. Two ways to start:

| | |
|---|---|
| `Ctrl-] m`, then `s` (control) or `v` (view only) | the window's phone panel; `x` there stops it again |
| `master-agent --remote-web[=ADDR]` | start at launch; ADDR is an IP or IP:port, default this Mac's Wi-Fi/Ethernet address |

It listens on **one** address, the Mac's LAN address (an up, private IPv4 address; `en*` interfaces first), never on every interface. No LAN address: the panel says so and nothing listens; `--remote-web <ip>` names one by hand. Only the standalone window serves the phone: in attach mode (the daemon owns the panes) the key says so.

## The panel (`Ctrl-] m`)

| Key | What |
|---|---|
| `s` / `v` | start with a QR for a phone that controls / only watches |
| `r` | a new QR (the old one dies); `m` flips what the next QR is for |
| `d` | the paired phones: `↑↓` select, `m` view only ⇄ control, `r` revoke, `R` revoke all |
| `x` | stop: the port closes, every phone is signed out |
| `Esc` | hide the panel (the QR is on screen only while the panel is) |

The status bar shows `◉ phone` (and how many phones are connected) while it is on; click it to open the panel.

## The phone page

Scan the QR (or open the URL) and the browser pairs, then shows the same board as the window:

| Screen | What it has |
|---|---|
| Pairing | steps while it connects; then a choice of control or view only (it can only go down), and a name for the phone; clear screens for a QR that was used or expired, too many wrong tries, and a phone the Mac signed out |
| Workers | the board's lanes (Needs you, Working, Idle, Done) as cards: state dot, last line, the dialog's question, an unsent-text marker, the worker's open items; the master first |
| Worker | the conversation, read from the session's transcript (the `transcript_path` claude's hooks report): what was asked, claude's words, each tool call as one collapsed line (name and short input, ✓/✗, the result inside, cut short), and the answer; it follows the end while you are there and fetches only what was added (the first read looks at the last 256 KB, at most 60 items). Everything is redacted before it is cut, thinking and sub-agent records are left out. A worker whose transcript is not known (yet) shows the pane's screen as text instead. A key bar (Esc, Tab, ⇧⏎, ⌫, arrows, ⏎; ^C and ^D need a half-second hold) and a message box that sends through the same guarded send the master uses (a busy pane, a dialog or typed text on the Mac refuses it, and the page says so) |
| Dialog | opens by itself for a worker that needs you: what it asks about, and its choices as big buttons, the highlighted one marked. A tap moves the highlight to that choice and confirms; it is refused, and nothing is typed, if the screen is no longer the dialog the phone showed. The choices are read from the screen for tool permissions and the folder-trust question (both recorded from a real claude); for any dialog whose options cannot be read, the page offers plain keys (↑ ↓ ⏎ Esc) instead |
| Terminal | the pane as a real terminal (xterm.js) you scroll both ways and zoom; it never resizes the pane on the Mac |
| Items | the master's open items by due date and kind |
| Settings | this phone (name, read-only), every paired phone with revoke, the connection (route, latency, key fingerprint), sign out |

Light and dark follow the phone; targets are 44 pt, inputs 16 px, and the page keeps clear of the notch and home bar. When the connection drops the last state stays on screen, greyed, with the reconnect countdown, and typing and answering are off until it is back.

Everything the page needs is inside the binary (page, styles, scripts, the terminal emulator): nothing is loaded from the internet.

## What protects it

- The pairing URL is in the QR and the panel, nowhere else: not on stdout, not in a file, not in scrollback. Its token works once and for 2 minutes; 5 wrong tokens lock pairing for a minute.
- Everything between the page and the window is sealed (NaCl secretbox) with a key that only the QR carries, also on your own Wi-Fi: someone who can see the network sees ciphertext and cannot pair. "Revoke all" and stop change the key.
- A paired phone stays signed in for 7 days after it was last seen (sliding). Revoking a phone ends its connection at once.
- The page is only served to the exact address the server is bound to (no DNS names: rebinding is refused), a WebSocket only to a page of that same origin, with a strict content security policy and no inline script.
- View only is enforced by the server, not by the page.
- The phone sees what the panes show, **secrets included** (a token printed in a terminal is on the phone too). The panel says so every time. Use view only when someone else may hold the phone.

Not covered: a rooted Mac, a compromised phone browser. Not built: an outbound relay for use away from home (the connection handler does not know where its bytes come from, so it can be added).
