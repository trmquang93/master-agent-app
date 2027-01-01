# Hub protocol, version 1

Between the Master Agent app or the hub's web page (the *device*) and the hub (`master-agent hub`, one per Mac). Reference implementation: `crates/master-agent/src/hub/wire.rs` and the scripted phone in `crates/master-agent/tests/hub.rs`. Develop against the sample hub: `master-agent hub demo --listen <ip>:7788`. A recorded walk through it, in plain text, is [sample-session.jsonl](sample-session.jsonl).

## Pairing URL (the QR)

```
masteragent://pair#v=1&p=<port>&k=<secret, base64url without padding, 32 bytes>&a=<host>,<host>,...
```

- `a`: addresses to try in order (IP, `name.local`, tailnet name, tailnet IP). No scheme, no port.
- `r`, `m`: the relay's address and this Mac's room there ([Remote access](#remote-access)). Only in a code that offers it; an older app ignores them.
- One use, 2 minutes.

A web browser gets the same secret as a link to the hub's own page: `http://<host>:<port>/#v=1&k=<secret>`. The status and the admin `pair` reply carry it as `pairing.web`, one link per address.

The hub serves that page (`/`, `/app.js`, `/wire.js`, `/md.js`, `/crypto.js`, `/app.css`) only for a `Host` it listens as. The socket is at `/hub`; an upgrade with an `Origin` header must name the hub itself (the app sends none). The page sends `"platform":"web"`.

## Connection

WebSocket `ws://<host>:<p>/hub`, text messages. Try every host; keep the list from the last `welcome` or `addrs` event.

| step | from | message | sealed |
|---|---|---|---|
| 1 | hub | `{"t":"hub","proto":[min,max],"nonce":<base64 32>}` | no |
| 2 | device | `{"t":"auth","nonce":<base64 32>, ...}` | no (`box` is) |
| 3 | hub | `welcome`, or `{"t":"denied","reason":...}` | welcome yes, denied no |

A message that starts with `{` is plain; anything else is sealed.

`auth`:

| case | fields | key for `box` and `welcome` |
|---|---|---|
| pairing | `"pair":true`, `"epk":<base64 X25519 public key>`, `"box"` | the QR secret |
| paired | `"device":<id>`, `"box"`, `"epk":<base64 X25519 public key>` (optional on the Mac's network, **required through the relay**) | the device key |

`box` = sealed `{"proto":[min,max],"name":"My iPhone","platform":"ios","parts":true,"relay":"https://relay.example"}`. `relay`: the one relay address the app is built with, `""` when it has none; an older app and the web page leave it out. When it says so and this Mac uses another, the panel and `hub status` tell the person to build the app with this address. `parts`: the device takes [big messages in parts](#parts). `probe`: `true` for a passive look (the home-screen widget): it does not renew the pairing's 7 days, marks no window watched, gets no secret requests and does not count as connected.

`welcome`: `{"t":"welcome","proto":1,"upgrade":null|"mac"|"app","mode":"control"|"view","device":<id>,"mac":{"id","name"},"addrs":["host:port",...],"relay":<url>|null,"remote":{"url","room"}|null,"version":"0.9.1","epk":<base64, pairing and forward secrecy>,"screen_state":true}`. `screen_state`: this hub says what the screen is (before `ready`, to a device that may hear it) and takes `lock`.

- `upgrade` not null: no common version. The named side must update; the connection reads only.
- `denied` reasons: `code` (pairing code wrong, used or expired), `unpaired` (unknown, revoked or expired device, or wrong key: offer to pair again), `refused` (malformed), `busy` (64 devices are connected). `denied` is not sealed, so anyone who answers at the address can send it: a device **never deletes its key** because of it, and tries the next address. Only a `bye` with `revoked`, which is sealed, does that.

## Keys

| | |
|---|---|
| AEAD | ChaCha20-Poly1305, no associated data |
| message | `base64(ciphertext ‖ tag)` |
| nonce | 4 zero bytes ‖ message counter (u64 big endian), from 0, one counter per direction |
| salt | hub nonce ‖ device nonce (64 bytes) |
| direction keys | HKDF-SHA256(ikm = key, salt, info = `"ma-hub/1 c2s"` or `"ma-hub/1 s2c"`), 32 bytes |
| device key | HKDF-SHA256(ikm = X25519 shared ‖ QR secret, salt = the pairing connection's salt, info = `"ma-hub/1 device"`) |
| session key | HKDF-SHA256(ikm = X25519 shared of the two `epk` ‖ device key, salt = the connection's salt, info = `"ma-hub/1 session"`) |

**Forward secrecy.** A paired device that sends `epk` gets the hub's own in the `welcome` (sealed with the device key); **after `welcome`** both sides switch to the session key (counters back to 0), so a device key stolen later opens nothing recorded after it. A hub that predates this answers without `epk`: the device goes on with the device key, except through the relay, where it must end the connection.

On pairing, `box` and `welcome` use the QR secret; **after `welcome`** both sides switch to the device key (same salt, counters back to 0). Store the device id, the device key and the addresses in the Keychain / Keystore. A message that does not open ends the connection.

## Parts

A device gives up a connection it has heard nothing on for 40 s, and a message is heard only when all of it is there: a reply with a photo does not get through a slow link in that time. To a device that said `"parts":true` in its `box`, the hub therefore sends a message of more than 64 KiB (of text, before sealing) as several: each is sealed and numbered like any message, its text is `+` and a piece of the JSON, and the last one's is `=` and the rest. No other message comes between them. A text that starts with neither is a whole message. A hub from before this ignores `parts`; a device that does not say it gets every message whole. Through the relay the hub sends at most 40 messages a second on one connection (the relay cuts one above 50).

## Events (hub → device)

After `welcome`: one `master` per window, then `ready`.

| `ev` | fields | meaning |
|---|---|---|
| `master` | `master` | one window or daemon, whole: replace what you have for its `id` |
| `gone` | `master` (id) | that window closed |
| `ready` | | the first set is complete |
| `addrs` | `addrs` | the Mac's addresses changed: store them |
| `mode` | `mode` | control ⇄ view, changed on the Mac |
| `remote` | `remote` | [Remote access](#remote-access) was switched: `{"url","room"}` or `null` |
| `reply` | `rid`, `ok`, ... | answers a request |
| `screen` | `locked`, `state` | the phone app with `control` only. `state`: `locked`, `unlocked`, `unknown`, or `off` while the owner has unlocking off (nothing is told of the screen then). `locked` is `true` only for `state:"locked"` and offers "Unlock Mac". Sent before `ready` and when it changes |
| `bye` | `reason` | `revoked` (forget the key), `restarting` (reconnect), `too many requests` |

### master

`{"id","kind":"window"|"daemon","name","path","at":<unix ms on the Mac>,"master_pane":<pane>,"panes":[pane],"focus":<string|null>,"items":[{"id","kind","text","session","worker","since","due"}],"done":[{"name","summary","ended_ms","how","status"}],"account":{"name","waiting"?,"busy"?,"note"?}?,"files":{"max","relay_max"}?}`

`files` says the window takes and gives [files](#videos-and-files), with the biggest one in bytes on the Mac's network and through the relay (absent from an older Mac: send photos only, and say the Mac needs an update).

`account` is there only when the window can be opened with another saved command (absent from an older Mac and from a window started with `-- <cmd>`: offer no switch then). `name`: the saved command the master runs (`""` not known).

### pane

| field | |
|---|---|
| `pane`, `name`, `role` | number, label, `master` or `worker` |
| `proc` | `alive`, `dead`, `gone` |
| `ui` | `starting`, `idle`, `busy`, `permission`, `trust`, `dialog`, `held` |
| `since_ms` | how long `ui` has been so, **at `at`** (not re-sent as it grows) |
| `ended_ms`, `exit_status` | for a pane that ended (`ended_ms` is an age, like `since_ms`) |
| `line`, `title` | what the pane is doing, in one line: its question; in a turn the running tool or claude's latest sentence; else the first line of its report or last reply. Then the terminal title, without claude's spinner glyph (both redacted) |
| `said` | the master only: the last line of claude's latest answer (redacted, 200 characters at most); null before one, absent from an older Mac |
| `draft`, `held` | text is typed on the Mac and not sent; a message of another session waits |
| `chat` | `feed` has a transcript; else show `screen` |
| `ask` | null, or `{"id","kind","title","body":[line],"options":[{"n","text","cursor"}],"blind"?,"form"?}` (see [Question forms](#question-forms)) |

"Needs you" = `ask` not null.

A Bash permission dialog taller than the pane is still shown whole when claude's hooks told exactly which command it asks about (every unsettled call, from `PreToolUse` or `PermissionRequest`, whose command ends like the visible lines has the same command, one of them was asked about by `PermissionRequest`, and no other tool waits for a permission): `body` is then `Bash command`, the request's other fields, the whole command and claude's warnings, and `ask.id` names that request too.

`blind` is there when the device cannot be shown exactly what an answer would approve: `cut` (the dialog is taller than the pane, claude says it leaves something out, or its choices cannot be read), `redacted` (something that looks like a secret was taken out), `unseen` (characters that are not seen or that reorder the text). `options` is then empty, `answer` and every key but `Esc` and `C-c` are refused (`code:"blind"`): show "answer on the Mac" and a way to cancel.

### Question forms

A question of claude's question tool (AskUserQuestion) carries `form`; `title` is the question and `options` are the form's rows in the same order, written out (`label: description`, `[x]`/`[ ]` for a multiple choice) and ending in "Cancel the question", so a device that ignores `form` can still answer and cancel. Its `id` is over what the form says, not how the screen draws it: the highlight and the pane's width do not change it. The text comes from the tool's input as its hook told it when the screen shows that call, else from the screen. An older Mac, or a dialog that cannot be read as a form, sends no `form`.

```
form: {"tabs":[{"h","done"}], "at":<index of the question shown; tabs.length: the review page; null: not known>,
       "question","header","multi","review",
       "rows":[{"kind":"choice"|"other"|"next"|"submit"|"cancel","label","desc","on"}],
       "text":<what stands in the text field>, "answers":[{"h","a"}], "max"?:<characters>}
```

| row | `answer` with its index as `choice` |
|---|---|
| `choice` | one choice: picks it and goes on; multiple choice: ticks or unticks it; review page: "Submit answers" or "Cancel" |
| `other` | with `"text"` (one line, ≤ 2000 characters, ≤ `max` where the form has one): types it, and for a single choice sends it; a multiple choice ticks it. A longer one is refused (`bad_request`) with nothing typed. `""` takes out what the field holds. Without `text`: only moves the highlight |
| `next`, `submit` | a multiple choice's way on |
| `cancel` | Esc |

`max` comes with a multiple choice: its ticks can only be read off the screen, so its typed answer stays short enough for the Mac's pane to go on showing every choice. A multiple choice with choices out of sight is `blind` (`cut`). A single choice takes the full 2000 characters in any pane that shows a few lines.

Another question of the call: `keys` `Left`/`Right` with the `ask` id. They do nothing while the highlight is on the `other` or `next` row: send `Up` until it is on a `choice` first.

### Dialogs read off the screen

A dialog no hook and no known title names (claude's "Plugin recommendation", 2.1.358: it opens after the turn stopped and no hook fires for it) is read off the screen: a rule opens the box, the box says a heading and a question, a numbered (or short unnumbered) list of choices has one highlighted, and a footer says how it is answered (`enter to confirm · esc to cancel`). `title` is the question (the last line ending in `?`, else the heading), `body` the heading and what the box says before it, `options` the choices. Its `id` is over the words, not the highlight: moving the highlight is the same question. A footer that saves or exits (`enter to save`, `enter to continue`) is a menu or notice, not a question.

When the choices cannot be read out (or the dialog is `blind`), `options` is empty and the device offers plain keys (`Up`, `Down`, `Enter`, `Esc`). `body` then still holds the screen's own lines with the highlight marker (`❯`) kept on the choice it is on: a key that moves the highlight leaves `id` the same and changes `body`, so the device shows where it went.

An MCP server's elicitation is known from the `Elicitation` hook (the server's message is `title`; its schema names fields the screen does not draw) and ends at `ElicitationResult`, the tool's end or the turn's end. The screen holds the field rows and `Accept`/`Decline`; `options` are the rows the highlight can stand on in screen order (the fields, then `Accept`, `Decline`), so `answer` moves the highlight there and presses Enter: `Accept` submits, `Decline` declines. A field's value is typed on the Mac, not on the device.

A Codex question (`request_user_input`, Plan mode) takes its question and option descriptions (`Label: description`) from the `PreToolUse` hook of that call; the highlight and the order of the choices are the screen's.

## Requests (device → hub)

`{"op":..., "rid":<any>, ...}` → `{"ev":"reply","rid":...,"ok":true|false,"code","error",...}`. Events may arrive before the reply.

`master` = window id, `pane` = number. **W** = needs `control` and a common version.

| `op` | W | fields | reply |
|---|---|---|---|
| `ping` | | `ts` | `ts` |
| `feed` | | `master`, `pane`, `after` or `before` | `items`, `offset`, `reset`, `older`, `more`, `start`; or `none:true` |
| `pic` | | `master`, `pane`, `o`, `i`, `pic` (the id), `full`?; needs `control` | `pic:{"t","w","h","d","id"}` |
| `screen` | | `master`, `pane`, `lines` ≤ 200 | `rows` |
| `commands` | ✓ | `master`, `pane` | `items:[{"n","d","k","menu"?}]` |
| `models` | ✓ | `master`, `pane` | `models:[{"value","id","name","desc","efforts":[…],"more"}]` |
| `model` | ✓ | `master`, `pane`, `value` (of `models`), `effort`? | `model:{"id","name","effort"?}` |
| `usage` | | `master`, `pane`, `refresh`? | `usage:{"account","limits"}`, `age_ms` ([below](#requests-device--hub)) |
| `accounts` | ✓ | `master`, `pane` (the master's) | `rows:[{"name","plan","email","state"}]` |
| `switch` | ✓ | `master`, `pane`, `name`, `running`? (`cut`, `wait`), or `cancel` | `name`, `asked`? / `busy` / `waiting` |
| `send` | ✓ | `master`, `pane`, `text`, `images` (≤ 4 base64, 5 MB each), `files` (≤ 4 ids of finished uploads), `queue` | `result`, `images`, `files` |
| `upload` | ✓ | `master`, `pane`, `name`, `size`, `at`, `d` (base64, ≤ 1 MB of bytes), `upload` (the id, after the first piece) | `upload`, `have` |
| `file` | | `master`, `pane`, `o`, `i`, `file` (the id), `at`; needs `control` | `at`, `size`, `d` |
| `answer` | ✓ | `master`, `pane`, `ask` (id), `choice` (0-based index in `options`), `text`? (a [form](#question-forms)'s typed answer) | |
| `keys` | ✓ | `master`, `pane`, `keys` (≤ 8), `ask` while there is one | |
| `devices` | | | `devices:[{"id","label","mode","connected","created_ms","last_seen_ms","tailscale","you"}]` |
| `rename` | | `label` | |
| `view_only` | | | this device drops to view (only the Mac gives control back) |
| `logout` | | | this device is forgotten, the connection ends |
| `revoke` | ✓ | `device` | |
| `push_register` | | `ticket` (≤ 2048), or `null` to stop; `clears`: this app removes notifications when told to; `stops`: it words the notification of a finished turn | |
| `unlock` | ✓ | `password` (≤ 256 characters, none a control character) | after the attempt, up to 10 s |
| `lock` | ✓ | | once the screen is seen locked, up to 5 s |

- **Feed.** No `after`: the last turns. Keep `offset`, pass it as `after` for what is new (poll while the chat is open). `reset`: replace. `more`: pass `start` as `before` for older. Items, keyed by (`o`, `i`), by `k`: `user` (`text`, `from`), `assistant` (`text`, `end`), `tool` (`id`, `name`, `cat`, `target`, `input`, `diff`, `todos`, `ask`), `result` (`id`, `text`, `err`, `cut`, `diff`, `pics`), `note` (`text`, `err`, `pic`). Pictures only for `control`.
- **Pictures.** An `assistant` or `result` item has `pics`, an image `note` has `pic`; every picture is listed, however many. Each is `{"t","w","h","id"}` (an answer's also `p`, the path as written). The newest also have `d`, the JPEG in base64, up to 640 kB of it in one reply; the rest come one by one with `pic`, naming the item (`o`, `i`) and the `id` when one comes into view. The Mac finds it in the transcript again by the rules of the feed: a device never names a file. `code:"image"`: it is not there any more. With `full:true` the reply is for the full screen: the source's own pixels (up to 8192 a side and 16 million), a lossless PNG when that is at most 1 MB, else a JPEG, smaller only if it must be; `t` says which. An older Mac ignores `full` and answers with the small one. Equal `id` is the same picture: show it once. An older app skips what has no `d`. A page is bounded by its words, not by the bytes of the pictures in the transcript.
- **<a id="videos-and-files"></a>Videos and files.** Anything that is not sent as a picture travels as a file, in pieces (the app uses 256 KiB, one at a time). At most **100 MB** a file, **50 MB** through the relay, 4 attachments (photos and files together) a message; the Mac keeps at most 2 GB of them.
  - *To the Mac.* `upload` writes one piece at offset `at` and answers `have`, how much of the file is there: a piece that is not the next one writes nothing, so after a lost connection the sender goes on from `have`. The file is saved next to the attached images under `<16 hex>.<name>` (mode 0600, removed after 24 hours). `send` with `files` types their paths into the pane, one a line, after the words. `code`: `too_big`, `file` (empty, or it cannot be saved), `no_upload` (the Mac no longer has it, for example after a window restart: send it again from the start).
  - *To the phone.* A `user` or `assistant` item has `files`: `[{"id","n","size","k","p"}]`, `k` one of `video`, `audio`, `pdf`, `zip`, `text`, `doc`, `p` as the message writes it. Listed, for `control` only: what the person's phone sent with a message (its path lines are left out of `text`), and what claude's own words link, by the rules of a picture's link; text and code files only from a markdown link. `file` answers the bytes from `at`; ask again with the next offset until `size`. As with `pic`, the Mac finds the file in the transcript again: a device never names a path. A text file that did not come from a phone is redacted whole and must be at most 2 MB.
  - *A path an answer writes* (inline code, a path from the root): `file` with `path`, the words as written, in place of the `file` id; `o`, `i` name the `assistant` item. The reply also has `id`, `n`, `k`. The Mac gives it only when that item's text holds `path` as a whole name; a relative one is looked for in the folder the answer was written in, then in the session's, and may not leave it (`..` and links are resolved first); under home nothing in `Library` or a dot folder unless inside the session's own folder; only the kinds above; never keys, credentials, `.env` and the like. `code`: `file`, with why. A Mac before this answers `bad_request`.
- **suggestion.** A pane carries `suggestion: {"text","turn"}` while claude's empty input box suggests the next prompt and the pane is idle after a turn; else the field is absent, as from an older Mac. `text` is the whole suggestion, as `send` would take it: none is told that claude cut with "…" to fit its row, that the redaction would change, or that is a placeholder hint. `turn` is the count of prompts submitted so far, so the same words suggested after a later turn are a new suggestion. An older app ignores the field. Sending it is an ordinary `send`.
- **model.** A pane carries `model: {"id","name","effort"?}` as claude's transcript says it: the last answer's model and effort, or what `/model` or `/effort` wrote down since (the status line is the user's and is not touched). `null` until claude has answered, and absent from an older Mac: show nothing then. `id` is empty right after a command typed at the Mac (only the name is known), and `effort` is absent when the model has none or it is not known: after a resume, and after a command that changed the model without naming one. A resumed claude shows the last answer's model; `/clear` keeps what was there. `models` is what claude lists for that pane's account. `model` changes **that session only**, through claude's `/model` menu (`/model <name>` and `/effort <level>` would save a default for new sessions, so neither is used); it works while the pane is working, and is refused like a send at a dialog or over typed text.
- **accounts** lists the saved commands of the Mac's home screen with who each is signed in to: `state` is `current`, `other` (can be switched to), `signed_out`, `unsupported` or `no_answer`; `email` is masked (`q•••@example.com`), and no command line leaves the Mac. **switch** opens the master again with the command `name`. With panes mid-turn and no `running`, nothing changes and the reply names them (`busy`): ask the user, then send `cut` or `wait` (`account.waiting` and `account.busy` say the wait goes on; nothing new is sent meanwhile; `cancel:true` gives it up; `account.note` says why a waited-for switch did nothing). `asked:true`: the Mac now asks whether to resume the conversations on that account, as an ordinary `ask` (title `Resume on another account?`, on the master's pane, or on a pane named `account`), answered with `answer`. Both ops are refused to a view-only device.
- **usage** is the plan limits of the account the window's claude runs under (the same for each of its panes), as claude reports them: `claude -p /usage --output-format stream-json`, field `usage_report` ([Agent SDK](https://code.claude.com/docs/en/agent-sdk/typescript)). No model is called, nothing is saved, no token is read, and the user's status line and settings stay as they are. `account`: `{"email","plan","org","folder"}` (`folder`: the `CLAUDE_CONFIG_DIR`, `""` for the default). `limits`: `[{"kind","group","percent","resets_at","model","severity"}]`: `kind` is `session` (the 5-hour window), `weekly_all` or `weekly_scoped` (then `model` names it); an account with no 5-hour limit (a verified Ultra one) has no `session` entry, and the app then shows `weekly_all` in its ring, marked as the week; `percent` is what is used; `resets_at` is unix ms or `null`. `age_ms` says how long ago claude was asked: a read is told again for 60 s (`refresh`: 5 s). Never a made-up number: `ok:false` with `code` `no_claude`, `signed_out`, `no_limits` (an API key or a cloud provider), `old_claude` (before 2.1.273) or `unavailable`, and `account` when it is known. An older hub or window answers `unknown_op`.
- **send** goes to a working pane at once (claude reads it at its next step; `queue` is only for older Macs, which refused a busy pane without it). It is refused at a dialog, a screen with no input box or a dead pane. Text typed on the Mac is set aside and comes back (claude: its Ctrl+S stash; Codex: the window takes it out and types it back, through Codex's own editor key). Where it could not come back as it is, the message is refused (`draft`) with `discard`, a token of the box as it was: the device warns that sending deletes what is typed there, and only on the person's yes sends the same request again with `discard`. A box that changed since is refused again with a new token. `result.note`, when present, is something to show (where the Mac kept a text it could not put back). An app that does not know `discard` keeps the refusal.
- **answer.** `ask.id` names the question *and what it asks about*. If the screen shows anything else, nothing is typed: `code:"dialog"`. Show "the question changed" with the new `ask`. A question is answered once: a second answer to it is refused the same way (for 5 s, or until the screen has moved on).
- **keys**: `Up Down Left Right Enter Esc Tab Space Backspace C-c`. `Enter` and `Space` are refused (`blind`) on a screen that has neither the input box nor a question.

- **lock.** Same switch and same connections as `unlock` (`hub unlock on`, the phone app with `control`). A screen already locked: `ok`, nothing is done. `ok` means the screen was seen locked. Codes: `off`, `app_only`, `unknown_screen`, `failed`, `unconfirmed`, `busy`.
- **unlock.** Only for a connection that said `platform: "ios"` and sent no `Origin`, so never a browser. The same **through the relay**: `screen` and `unlock` travel like every other message, sealed with the key of that connection (`epk` is required there), so the relay sees only ciphertext. Off until the owner runs `master-agent hub unlock on` at the Mac. The hub types (no window gets the request), only while the Mac says its screen is locked, asked again before every key; one attempt a request, never a second by itself. `ok` means the screen was seen unlocked. Codes: `off`, `app_only`, `not_locked` (nothing typed), `permission` (no Accessibility), `rejected` (typed, still locked), `interrupted`, `unconfirmed`, `failed`, `busy`, `limited` (10 s between attempts), `locked_out` (3 refused in a row, for all devices, until the Mac is unlocked there or unlocking is turned off and on).

| `code` | |
|---|---|
| `view_only`, `version` | not allowed |
| `dialog`, `busy`, `draft`, `dead`, `no_pane`, `not_submitted` | the pane refused; `not_submitted`: typed, the turn did not start |
| `gone` | the window closed or did not answer in 60 s |
| `empty`, `image`, `bad_request`, `unknown_op`, `unsupported` | the request |
| `too_big`, `file`, `no_upload` | [a file](#videos-and-files) |

## Secrets

A process on the Mac (master-agent's MCP server, with `secret_request` and `run_with_secret`) needs a password or code it must not see. It asks on `hub.sock`; the hub asks in a dialog on the Mac and on every connected device with control at once, takes the first answer, and puts the value there itself. The value never returns to the process that asked.

`run_with_secret` and `secret_request` are offered by master-agent's own MCP server to the master, to workers, and to a claude or codex session that registered `master-agent mcp` by hand (outside a window only these two tools exist). With no hub running, the MCP server starts one (`hub run --wait 10`) and waits for its socket. The MCP process only builds the request below and reads the reply: `run_with_secret` and the `keychain`, `file` and `env` targets are put or run by the hub alone. A `page` target names the Safari `window` and `tab` numbers. The page's own document is filled with page script; a field inside an iframe or a shadow root, or split one-time-code boxes, is filled through Safari's accessibility tree by a small native helper the hub compiles once from `crates/master-agent/src/hub/axfill.m` and caches in its folder (the Command Line Tools are needed for clang): `frame` names the holding document's site or `"any"`, the field is named by `text` only (or `boxes`), and the dialog shows that document's real origin, with a warning when it is another site; the address and the frame's origin are checked again before typing. The value goes only to the helper's stdin. A session outside a window is asked as "a process in no known pane".

Request, one line on `hub.sock`, answered by one line when it is over:

```json
{"t":"secret","kind":"password|otp|token|text","note":"which secret","belongs_to":"what it belongs to","after":"what happens once it is typed","timeout":120,"target":{...}}
{"t":"secret","ok":true,"status":"done|cancelled|timed_out|refused|busy|failed","error":"…", …}
```

| target | Fields | Extra in the answer |
|---|---|---|
| `page` | `window` (Safari window id), `tab` (1-based), `selector` or `text`, `nth`; then at most one of `submit`, `click` (button text) / `click_selector`. For a field in an iframe or shadow root or split code boxes: `frame` (site or `"any"`), `text` only, optional `boxes` (2–12) and `click` (button text); no `selector`, `submit` or `click_selector` | `host`, `filled`, `action`, `page: {moved, errors_shown, asks_for}` (`host` and `page` are the frame's and the top page's host for a frame fill) |
| `keychain` | `server`, `account` | the same two |
| `file` | `path` (full), `overwrite` | `path` |
| `env` | `name`, `command` (≤ 800 characters, 12 lines), `cwd`, `timeout` | `exit_code`, `timed_out`; the output is thrown away |

- The target is checked before anybody is asked: https page, form and button posting to the same site, no GET form submitted, a button with a name that can be shown as it is, a regular file or none at a path that git will not commit (git is asked with the folder's fsmonitor and hooks off, for 10 s at most).
- A `page` target in another session's Safari agent window is refused. safari-mcp files each server's window id in `~/.local/share/safari-mcp/agents/<pid>` (and `agent-window`, from an older one); the asker's own is the server that hangs from the same process as the asker. It is read again before the value is typed and before anything is pressed.
- The person is shown the site, the page's path and the kind of field. Only kind `text` is filled into a textarea or an editable block; anything but a password field is warned about. The value is typed only if the page's whole address, the field's kind and name and the form are still those.
- `from`, `title`, `rows` and `warnings` are built by the hub. `from` comes from the asking process's parents, never from what it says. `title` says what is to be typed and where it goes.
- `note`, `belongs_to` and `after` are the asker's words: each is cut to 120 characters, brought to one line with single spaces, and stripped of double quotes and `⚠`. The prompt shows them first, in quotes, under a heading that says the Mac has not checked them; with none of the three it says that the asker did not say what it is for.
- No text or address of the page is in the answer: a page can spell the value so that no search finds it. It says only whether the page moved, shows an error, or asks for a code or a password.
- A command runs with the hub's `PATH` in the folder the asker named: a program of that name planted in either is what runs. Send the value only for an asker you trust with it.
- A selector that reads values is refused, and ten requests refused after a look at the target, in 10 minutes, end the looking.
- A password is saved to the account's login Keychain, not to whatever is set as the default one.
- The Keychain item is removed and added anew, never updated: an item made beforehand keeps its access list. `security` is never killed: it may be waiting on a question of macOS. A value too long for its line (about 3.9 KB with the names) is refused.
- One request at a time. Three unanswered or refused requests in 10 minutes and a pane has to wait, six from all of them together; a device can block a pane until the hub restarts. A pane is named only by a window that runs the hub's own program file.

Hub → device (control only; sent again to a device that connects while it is open):

```json
{"ev":"secret","id","kind","from","title","rows":[["Site","github.com"],…],"warnings":[],"note","belongs_to","after","key":<the request's one-time X25519 public key, b64>,"left_ms"}
{"ev":"secret_done","id","status","error"}
```

Device → hub: `{"op":"secret","id","epk","sealed"}`, or `{"op":"secret","id","cancel":true}`, or `"block":true`.

| | |
|---|---|
| Key | HKDF-SHA256(ikm = X25519(device's one-time key, `key`), salt = device key, info = `"ma-hub/1 secret <id>"`), 32 bytes |
| Plain | 2 bytes length (big endian) ‖ UTF-8 value ‖ zeros to a multiple of 256. 1 to 4096 bytes, one line |
| Sealed | ChaCha20-Poly1305, nonce zero (the key seals one message), base64(ciphertext ‖ tag); `epk` base64 |

The one-time keys give these values forward secrecy, which the channel does not have: a device key stolen later opens no recorded secret.

What this does not do: a process running as you on the Mac can read the field after it is filled (safari_js), read the hub's files or attach to the hub. It is not a sandbox.

## Forms

`form_request` is the same flow for a whole form of one Safari page: one request at a time, the same limits, Mac dialog and phones, first answer wins.

```json
{"t":"form","note":"…","belongs_to":"…","after":"…","timeout":120,"window":7,"tab":1,"submit":false,"click":"Create account","prefill":[{"field":"Country","value":"Vietnam"}]}
{"t":"form","ok":true,"status":"done","host":"…","fields":[{"i":0,"label":"Email","result":"filled"}],"filled":1,"left_for_user":0,"action":"…","page":{…},"error":"…"}
```

- The page's own document is read and filled with page script; text fields inside frames through the accessibility helper, only when the frame's document can be verified. One form per call: the `<form>` with the most fields.
- Never offered: captchas, terms and consent boxes (by name, by a link in their text), file, range, colour, multiple-select, disabled and read-only fields. While a consent box or captcha waits, or a field was not filled, nothing is submitted.
- A password, card number or code field's current value is not read, and nothing is suggested for it. `prefill` is shown as suggested by the asker and can be changed.
- The page must be https and every field's form must post to the same site. The address, each element's identity and each frame's origin are checked again before typing.
- Labels and options are the page's words: cleaned, cut, and never mixed into the Mac's own rows.
- A result names each field by what the page called it before anything was typed; values are in no result, log or event.

Hub → device: `{"ev":"form", …as "secret"…, "fields":[{"label","type","options","value","required","secret","suggested","origin"}]}`, closed by `secret_done`. An app from before forms ignores it. Device → hub: `{"op":"secret","id","epk","sealed"}`; the key's info is `"ma-hub/1 form <id>"` and the plain text is `{"values":[…]}` in the fields' order (a select or radio as the option's index, a box as `"1"`/`"0"`), length-prefixed and padded like a secret, at most 32768 bytes.

## Notifications

```
phone ── device token ──> relay        /v1/register: the ticket is pushed to that token, never returned
phone <── Apple / Google ── relay      {ma_ticket}
phone ── push_register {ticket} ──> hub
hub ── {ticket, sealed} ──> relay ── Apple / Google ──> phone, which opens `sealed`
```

The relay is [`relay/`](../../relay/README.md). The app is built with one relay address and uses no other: `welcome.relay` of a Mac only says whether it sends notifications through that one (the app registers there) or through another (the app registers nowhere for that Mac, and says so). `null`: this Mac sends no notifications, say so in the app.

| | |
|---|---|
| Register | `POST <relay>/v1/register` `{"service":"apns"\|"apns-sandbox"\|"fcm","token":<device token>}` → 202, 400, 429; 410: the token is dead |
| Ticket, iOS | an alert "Notifications are on" with `ma_ticket` in the payload and `mutable-content`. The service extension keeps it; the app in front shows nothing for it |
| Ticket, Android | a data message `{"ma_ticket"}` |
| Lifetime | 30 days. Register again at launch when the ticket is a week old, or the token changed, and send it with `push_register` |
| Alert, iOS | `{"aps":{"alert":{"body":"A master needs you"},"mutable-content":1,"sound":"default"},"ma":<sealed>}` |
| Alert, Android | a data message `{"ma": <sealed>}`: the app words the notification |
| Sealed | `base64(nonce 12 ‖ ciphertext ‖ tag)`, ChaCha20-Poly1305 (CryptoKit `SealedBox(combined:)`), random nonce, no associated data |
| Key | HKDF-SHA256(ikm = device key, salt = empty, info = `"ma-hub/1 push"`), 32 bytes. Several Macs: try each |
| Opened | `{"v":1,"at":<ms>,"mac":{"id","name"},"master":{"id","name"},"pane":n,"worker":<name>,"role":"master"\|"worker"\|"secret","ask":<ask id>,"open":["<pane>:<ask id>",…]}`. `open`: what waits in that window now; left out above 32. Names are cut at 60 characters. No command, path or text of the question (a finished turn carries what the master reported: below). `secret`: a password or code is waited for; `worker` says which pane asks. `stop` (only then): the master's turn is over, `ask` is the stop's id |
| Clear, iOS | `{"aps":{"content-available":1},"ma_clear":<sealed>}`, push type `background`, priority 5. Android: `{"ma_clear"}` |
| Clear, opened | `{"v":1,"at":<ms>,"mac":{"id"},"master":{"id"},"open":[…]}`. No `master`: every window of that Mac, `open` as `"<master>:<pane>:<ask id>"` |

**A master's turn that ends** is told too, to a phone that registered with `stops`: once the master worked and then stayed idle for 6 seconds (claude is idle for a moment between a turn and a queued event). A turn that stops on a question is told by the question alone. The hub adds `"stop":<id>` to that master's pane in every `master` event, lists `"<pane>:<id>"` in `open`, and the app keeps the notification until that chat is read; a newer one replaces it. A turn shorter than the window's poll (2 s with no device watching) can go unseen.

**What the master reported.** Before the notification the hub asks the window for the master's chat (`feed`, as a phone does; 3 s, then the note goes without it) and puts into the sealed note `"said": true` and, **in `mac.name`**, the words to show: the first paragraph of the turn's last reply and, after a line break, its part for the person ("Need from you", "Cần bạn"), when it has one. An app from before `said` shows them after its own "The master stopped: read its reply ·"; an app that knows it shows them alone. Markdown, tables, code blocks and drawings are left out, secrets are redacted before anything is cut, at most 300 characters cut between words, and shorter when the note would pass 2200 bytes (the relay takes 3000 characters sealed). No `said`: the turn said nothing, or the window did not answer; `mac.name` is the Mac's name. A reply over 4000 characters reaches the hub as its start and, from a window of this change, its last 2000 (`tail` on that feed item); from an older window as its start alone.

The hub sends one for each new question, to every phone with a ticket, connected or not: a phone that just went to sleep still looks connected. The app in front does not show it. A ticket the relay refuses, or whose token is dead, is forgotten. A simulator gets alerts from Apple's sandbox, not background pushes.

### Removing notifications

A notification goes once what it announced is over, or is being read. There is at most one per waiting question, and one for a master's finished turn.

| When | Who removes | What |
|---|---|---|
| A new notification arrives | iOS service extension | the older one of that pane, and the window's others that are not in `open` |
| A question ends and nothing new waits, or the phone is revoked | the app, woken by a clear | what is not in `open`, if older than the clear |
| The app is in front | the app | of a connected or unpaired Mac: what no longer waits, and the pane on screen; a finished turn's only when its chat is on screen. An unreachable Mac's stay |
| A Mac is forgotten | the app | all of that Mac's |

The hub sends a clear (`POST <relay>/v1/clear` `{ticket, sealed}`) only to phones that registered with `clears`. A relay without that path answers 404: the hub says so once, and phones tidy up when the app is opened. **iOS does not guarantee a background push**: it is rate limited, held back in Low Power Mode, and not delivered to an app the user swiped away. Android does not handle `ma_clear` yet.

## Remote access

Away from the Mac's network the app reaches the hub through the relay ([`relay/`](../../relay/README.md)). What travels inside is this same protocol, sealed as ever: the relay passes it on and cannot read it. All of it is additive; the version stays 1.

```
phone ── wss ──> relay (one room per Mac) <── wss ── hub      1 control socket, idle
                   phone socket ⇄ data socket                 + 1 data socket per connected phone
```

A Mac uses the relay only while remote access is on for a paired device or for the code on offer. The app dials a room only at the address it is built with: an `r` in a code or a `remote.url` that names another is ignored. The relay's address is the one of [Notifications](#notifications); `https://` means `wss://`, `http://127.0.0.1:` (tests) `ws://`.

### Names

All base64url is without padding.

| | |
|---|---|
| Mac identity | an Ed25519 key pair; the seed is in the hub's `hub.json` (0600) |
| room | the first 22 characters of base64url(SHA-256(public key)) |
| relay token | base64url(HKDF-SHA256(ikm = device key, salt = empty, info = `"ma-hub/1 relay"`)) |
| pairing token | the same with ikm = the QR secret, info = `"ma-hub/1 relay-pair"` |
| hash | base64url(SHA-256(the token's text)) |

### Sockets

| `GET` (WebSocket upgrade) | Headers | Socket |
|---|---|---|
| `/v1/r/<room>/mac` | `x-ma-key`, `x-ma-time`, `x-ma-sig` | the Mac's control socket; a newer one replaces it |
| `/v1/r/<room>/mac?c=<n>` | the same | the Mac's data socket for phone `n` |
| `/v1/r/<room>` | `authorization: Bearer <relay token>`, `x-ma-pass` | a paired phone |
| `/v1/r/<room>?pair=1` | `authorization: Bearer <pairing token>`, `x-ma-pass` if it has one | a phone that pairs |

`x-ma-key` is the Ed25519 public key, `x-ma-time` unix seconds (±5 minutes), `x-ma-sig` the signature over `"ma-relay/1\n<room>\n<path and query>\n<time>"`. It is checked before the room is woken.

On the control socket (text, JSON):

| From | Message | |
|---|---|---|
| Mac | `{"allow":[hash,…],"pair":hash\|null}` | sent at connect and at every change: who may come in. A phone whose hash left the list is closed |
| relay | `{"open":<n>}` | a phone waits: dial `…/mac?c=<n>`. From then on every message of one socket goes to the other; the hub speaks first, as on the LAN |

A refused upgrade is an HTTP status with `{"code"}`:

| Status | `code` | Phone's answer |
|---|---|---|
| 401 | `token`, `signature` | not (yet) allowed: retry, then the other addresses |
| 402 | `pass` | fetch a new pass, else offer the subscription |
| 404 | `offline` | the Mac is not connected to the relay (asleep, off, switched off) |
| 429 | `slow_down` | back off |
| 503 | `full` | 8 phones are in the room |

Close codes: 4000 the other side ended, 4001 not allowed any more, 4008 a limit was passed, 4009 replaced by a newer control socket.

### On the connection

- `auth` of a paired device must carry `epk`; the hub refuses it otherwise (`refused`).
- **Pairing:** the hub sends the `welcome` and then `bye` `restarting`: the device keeps its key and connects again, as a paired one. So pairing needs no subscription.
- The app tries the Mac's addresses all at once and the relay one second later; the first sealed `welcome` wins. While on the relay it tries the addresses again when the network changes and every 60 s.

### Limits

| Limit | Value |
|---|---|
| Phone → Mac message | 16 MiB |
| Mac → phone message | 2 MiB |
| Without a pass (pairing) | 64 KB together, 2 minutes |
| Messages per socket | 50 a second |
| Phones per room | 8 |
| Bytes per room per day | 2 GiB (200 MiB for a sandbox pass), approximate |
| Connects per address | 30 a minute, per Cloudflare location, approximate |

[Videos and files](#videos-and-files) go in pieces that fit both message limits, paced below the message rate, and are at most 50 MB a file through the relay: a bigger one waits for the Mac's network. They count against the room's bytes of the day (the base64 and the sealing add about 80%).

A reply too big for "Mac → phone message" is not sent through the relay: the request is answered `ok: false`, `code: "too_big"` (it works on the Mac's network). An event that big is dropped.

Messages are text. Keepalive is by WebSocket pings (the relay's runtime answers them without waking the room).

### Subscription

A relay with `REQUIRE_PASS` set lets a paired phone in only with a pass. The official one has it; a self-hosted one need not.

```
iPhone, iPad ── StoreKit 2 signed transaction (JWS) ──> POST /v1/pass {"jws"} ──> {"pass","expires"}
Android ── Google Play purchase token ──> POST /v1/pass {"token","product"} ──> {"pass","expires"}
```

| | |
|---|---|
| Checked (App Store) | ES256 over the JWS; the certificate chain ends at Apple Root CA G3 and carries Apple's marker extensions; `bundleId`, `productId` (`remote.monthly` or `remote.yearly`), `expiresDate`, no `revocationDate`; `environment` `Production` or `Sandbox` |
| Checked (Google Play) | `purchases.subscriptionsv2.get` with the relay's service account (`PLAY_SERVICE_ACCOUNT`): package `PLAY_PACKAGE` (default `TOPIC`), a line item for `remote.monthly` or `remote.yearly` (and the product the app named), state `ACTIVE`, `IN_GRACE_PERIOD` or `CANCELED`, `expiryTime`; `testPurchase` marks a test purchase |
| Refused | 400 `bad_request`, 403 `invalid`, 402 `expired` (501 `not_configured` when the relay lacks `PASS_KEY` or a working `PLAY_SERVICE_ACCOUNT`) |
| Pass | base64url(`{"s":<hash of originalTransactionId or purchase token>,"e":<unix seconds>,"t":1 if sandbox}`) `.` base64url(HMAC-SHA256(PASS_KEY, the first part)) |
| Ends | 3 days after the period; a sandbox one after a day at most |
| Stored | nothing |

## Limits and lifetime

- Ping every 15 s: 40 s of silence ends the connection.
- Messages: 20 MB (control), 256 KB (view and before pairing). 300 requests a second.
- 64 devices at once. Connections that have not said `auth` yet: 32, 8 per address; one more drops the oldest.
- A device not connected for 7 days is forgotten (a `probe` connection does not count). If it was the only one the hub stops listening, so the device gets no `denied`: after 7 days without a connection, or when no address answers, offer "pair again".
- Versions: the hub speaks the last 2. Ignore fields and events you do not know.
