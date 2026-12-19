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

## What protects it

- The pairing URL is in the QR and the panel, nowhere else: not on stdout, not in a file, not in scrollback. Its token works once and for 2 minutes; 5 wrong tokens lock pairing for a minute.
- Everything between the page and the window is sealed (NaCl secretbox) with a key that only the QR carries, also on your own Wi-Fi: someone who can see the network sees ciphertext and cannot pair. "Revoke all" and stop change the key.
- A paired phone stays signed in for 7 days after it was last seen (sliding). Revoking a phone ends its connection at once.
- The page is only served to the exact address the server is bound to (no DNS names: rebinding is refused), a WebSocket only to a page of that same origin, with a strict content security policy and no inline script.
- View only is enforced by the server, not by the page.
- The phone sees what the panes show, **secrets included** (a token printed in a terminal is on the phone too). The panel says so every time. Use view only when someone else may hold the phone.

Not covered: a rooted Mac, a compromised phone browser. Not built: an outbound relay for use away from home (the connection handler does not know where its bytes come from, so it can be added).
