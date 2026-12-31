# Hub: every window, one pairing

The Mac side of the Master Agent phone app and of its page in a web browser. One pairing covers every window.

```
app · browser ── encrypted WebSocket, one port ──> hub <── local socket ── window · window · daemon
```

## Use

| | |
|---|---|
| Start at login, while a device is paired (macOS) | `master-agent hub install` (undo: `hub uninstall`) |
| Pair the [phone app](https://apps.apple.com/app/id6851216797) | `Ctrl-] m`, then `s` (control) or `v` (view only), scan the code; or `master-agent hub pair [--view]` |
| Pair a web browser | the same, then `w`: open the link (`c` copies it, `h` shows the next address); or `master-agent hub pair --web [--view]` |
| Devices | `Ctrl-] m`, `d`; or `master-agent hub status`, `hub revoke <id\|all>` |
| Network | `1` Wi-Fi `2` Tailscale `3` both on the panel; or `hub net lan\|tailscale\|both` |

### When it runs

Only while a device is paired, or a pairing code is on offer.

| | |
|---|---|
| Paired device | an app or a browser, control or view only, connected or not, seen in the last 7 days |
| Nothing paired | no hub: not at login (`hub install`), not from a window, not by opening the panel |
| Asking for a code (`s`, `v`, `hub pair`) | starts it; the code closing with nothing paired ends it |
| Last device revoked, signed out or expired | it ends |
| A setting (`hub net`, `remote`, `unlock`) with nothing paired | saved; the hub does not stay |
| `hub demo` | not covered: its own folder, sample data |

With a paired device, any window starts it again if it is gone. A hub that was already running keeps its old version after an update: `hub install` restarts it. [Secrets](protocol.md) (`secret_request`, `run_with_secret` in master-agent's MCP tools) start the hub themselves when none runs; the dialog on the Mac works with no paired device, and the hub leaves when the request is over.

## From any network

The phone reaches the Mac through the [relay](../../relay/README.md) when it is not on the Mac's network. Sealed end to end: the relay cannot read or forge anything.

| | |
|---|---|
| Turn on or off | `a` on the QR panel. On for a new pairing code; a phone paired before needs a new code |
| Needs | a relay with rooms, found as for [notifications](#notifications); `remote.url` in the hub's folder names another one for remote access alone (to try a relay out), and notifications stay where they are |
| Same network | the phone still connects directly; the relay is the last thing tried |
| The Mac | stays awake while this is on and it is plugged in. Asleep, it cannot be reached |
| Cost | the official relay asks for the app's subscription. Pairing, the same Wi-Fi, Tailscale and your own relay are free |
| Your own relay | the app uses only the relay it was built with: [build it with yours](../../mobile/README.md#your-own-relay). The panel says so when a paired phone's app was built for another |

**A phone paired with control can then act on this Mac from any network.** Revoke it on the panel (`d`) if it is lost. A new pairing is announced in the open windows.

## The web page

HTTPS only, through Tailscale: run `master-agent hub https on` once (off: `hub https off`). The hub serves the page on `127.0.0.1:47833` and `tailscale serve` puts it at `https://<mac>.<tailnet>.ts.net:8443/` for your tailnet, with a trusted certificate that Tailscale renews. Needs Tailscale on the Mac and on the phone or computer, with MagicDNS and HTTPS certificates enabled for the tailnet. It has the app's screens: Masters (with **Needs you** under them), a master's workers, the chat with its questions, open items, settings. A wide window shows three columns, as on a tablet.

| Not in a browser | |
|---|---|
| Notifications, Face ID, camera scan, demo | the app has them |
| More than one Mac | a page belongs to the Mac that served it |

Coming from the old per-window page (`--remote-web`): pair again. The live terminal and the key row are gone; the flags are still accepted and do nothing.

## Lock and unlock the Mac from the phone (macOS)

| | |
|---|---|
| Turn on, at the Mac | `master-agent hub unlock on` (off again: `off`). Off by default; a pane may not change it |
| Allow typing, once | macOS asks the hub for **Accessibility** itself (when unlocking is turned on, when the hub starts with it on, or when the phone asks to unlock), at most once per hub run; allow `master-agent` in System Settings > Privacy & Security > **Accessibility**. `hub status` and the phone say when it is missing |
| On the phone | **Unlock Mac** shows while the screen is locked. The first time it asks for the Mac's password and keeps it in the iPhone's Keychain; Face ID every time. Forget it on that Mac's screen in the app |

- **Widget** (iOS 17 or later, Android): a Home Screen widget with one button. **Unlock Mac** opens the app, which asks for Face ID or your fingerprint as usual; **Lock Mac** asks the Mac from the widget (on iPhone the phone has to be unlocked). It needs the same switch and needs no Accessibility to lock.
- A widget is not live. It shows what was last heard, for 20 minutes, then **State unknown** with a **Check** button. The system decides when it may look again (iOS asks every 15 minutes, Android every 30, both may wait longer).
- Nothing is typed unless macOS says this user's screen is locked. One attempt a tap; 10 s apart; 3 refused passwords stop it.
- The password comes sealed, is typed and wiped. It is in no file or log of the Mac and reaches no window.
- Away from the Mac it works through the relay too: sealed end to end with that connection's key, the relay sees only ciphertext.
- The Mac must be awake (the display may sleep) and you must be logged in: not after a restart, a logout or during system sleep.
- **Accessibility belongs to the program macOS holds responsible.** A hub started at login (`hub install`) is its own program; one a window started counts as your terminal. Releases after 0.13.1 are signed with a Developer ID (team `WVYA86B7LC`), so macOS knows a new version as the same program and the permission stays. Coming from 0.13.1 or older with `hub install`: once, remove `master-agent` from the list and add it again. A binary you build yourself is signed ad hoc and **loses it at every rebuild**.
- Any program running as you can read the hub's keys. While it could only read and steer panes before, with unlocking on it could also stand in for the hub and receive the password at your next tap.

## What it guarantees

- Listens only while a device is paired or a code is shown, only on this Mac's Wi-Fi / Ethernet and tailnet addresses (the app) and on `127.0.0.1` (behind the web page's HTTPS), never `0.0.0.0`. With remote access on it also connects **out** to the relay; no port is opened for that.
- One key per device. A code's secret works once, for 2 minutes.
- The web page is served over HTTPS only. The plain addresses serve no page and refuse a browser's socket; without HTTPS there is no browser link, never an HTTP one. A page that Tailscale Funnel would make public is not served.
- The page answers only to its HTTPS name, and the socket refuses another page's origin.
- Not covered: a browser outside your tailnet (Wi-Fi alone, a guest's computer), since no trusted certificate exists for a LAN address or a `.local` name; use the app there. Everyone on your tailnet can reach the page (the pairing key still gates it). The certificate puts the Mac's `ts.net` name in public certificate logs.
- A password or code an agent needs is asked on the Mac and on the phone at once, and put where it goes by the hub; the agent is told what happened, never the value. See [protocol.md](protocol.md), "Secrets".
- View only is enforced on the Mac. An answer to a question that changed, or a second answer, is refused.
- A device approves only what it can show whole. A question that is cut off, holds something that looks like a secret, or has characters nobody sees can only be cancelled there: answer it on the Mac. A question appears a quarter of a second after it is complete on the Mac's screen, never while it is being drawn.
- Every new pairing is announced in the open windows.
- A paired device is forgotten after 7 days without a connection, or when revoked.
- A process inside a pane is refused when it tries to pair or change devices. This stops an agent doing it by accident; it is **not** a sandbox: any program running as you can read the hub's files.

## Notifications

When a pane begins to wait, or a master's turn ends, the hub tells each phone that asked for notifications, through the [relay](../../relay/README.md). The content is sealed with that phone's key. When a question is over, the phone's notification is removed: by the next notification, by a silent push when iOS delivers it, or when the app is opened ([rules](protocol.md#removing-notifications)).

The relay's address is not in the source. The hub takes the first of these that is there; an empty one turns notifications off, and with none they are off (`hub status` says so):

| | |
|---|---|
| `MASTER_AGENT_RELAY` | `hub install` keeps the value it was run with |
| `~/.config/master-agent/hub/relay.url` | one line, `https://…` |
| built into a release | from the publisher's own value ([release](../release/README.md#the-relay-address)); a build of your own has none |

Restart the hub after changing it.

## Files

| | |
|---|---|
| `~/.config/master-agent/hub/` | `hub.json` (port, network), `devices.json` (keys, mode 0600), `hub.log` when started at login |
| `/tmp/master-agent-<uid>/` | `hub.sock`, `hub.log` when a window started it |

`MASTER_AGENT_HUB_DIR`, `MASTER_AGENT_DIR` and `MASTER_AGENT_HUB_LISTEN` move them (tests; a debug build's windows join a hub only when `MASTER_AGENT_HUB_DIR` is set). Protocol: [protocol.md](protocol.md).
