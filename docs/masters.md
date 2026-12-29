# Masters that see each other

The master of one window can list the masters of the user's other windows on the same Mac, and send one a short message.

## Use

```
masters {action: list}
  MASTER  81234   /work/shop   idle   focus: checkout
  WORKER  81234   api          busy
  MASTER  daemon  /work/site   busy   focus: landing page

masters {action: send, to: "81234", text: "I am changing the shared API today; do not release."}
  SENT  81234  /work/shop
```

The other master gets it as an event: `PEER_MESSAGE  <from>  <folder>  <focus>  <text>`. It answers with `masters` and `to=<from>`.
To the user: ask a master "which other masters are running?" or "tell the shop master ...".

## How it works

```
window A                                             window B
master ──masters send──> tool layer ──poke (from, msg)──> socket
                            socket <──fetch (msg, B)────── tool layer
                            outbox ──text, folder, focus──> events bus ──> B's master
```

- No hub: the hub runs only while a phone is paired. Each window and the daemon already listen on a socket in one folder
  (`/tmp/master-agent-<uid>/`), so listing is asking each. Claude accounts and project folders play no part.
- The id of a window is its socket's name (`81234`, `daemon`). It changes when the window is closed and opened again.
- The receiver never takes words from whoever brings them: it fetches them from the sender's own socket. A message is given out once,
  and only to the window it was written for.
- New control socket op `peer` (`info`, `poke`, `fetch`); code in `crates/ma-master/src/peers.rs`.

## Limits

| Rule | How |
| --- | --- |
| Data, never approval or an order | the event says so; it is typed or woken like every event, so it is never a `user_quote` |
| No control of another window | `peer` only reads names and states and leaves an event; it types, reads screens and stops nothing |
| Workers cannot use it | the tool is the master's; the socket refuses a process that runs in a pane of any window |
| Short | 500 characters, redacted |
| No endless ping-pong | a window takes 10 messages in 10 minutes |

Like the other pane checks, the refusal of a pane's process is defence in depth, not a sandbox: a process that sets out to can detach
itself from its parents and drop its environment. It could then read the list, or play a window of its own and send text, which still
arrives only as data.

A window that runs a version without this shows as `OLD` until it is restarted. A window started from inside another window's pane
takes no part.
