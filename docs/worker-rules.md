# Worker rules: the master labels the task, the file decides

`workers.toml` lets the user set when a worker starts with which account, model, flags and agent. The master labels the task's
`type` and starts it; the first matching rule fills in the rest. Without a file, or with no matching rule, `worker_start` behaves
as before.

## Where

Next to `commands.toml`, resolved the same way:

| Setting | Path |
| --- | --- |
| `MASTER_AGENT_CONFIG` (a file) | `<its folder>/workers.toml` |
| `XDG_CONFIG_HOME` | `$XDG_CONFIG_HOME/master-agent/workers.toml` |
| default | `~/.config/master-agent/workers.toml` |

Set it from the master with `worker_rules` (`action: "set"`, `text`, `user_quote`) or edit it by hand. A bad file is a clear error
on every `worker_start` and `worker_rules show`, never silently ignored. Changing the file does not need a restart.

## File

```toml
[types]
release = "Shipping a version: build, tag, notes"
code = "Writing or fixing code"

[[rule]]
when = { type = "release", days = "mon-fri", hours = ["08:00-11:00", "13:00-17:00"], skip_dates = ["2027-01-01"], folder = "~/work/app" }
use = { account = "work", model = "opus", args = ["--effort", "high"], agent = "claude" }

[[rule]]
when = { hours = ["22:00-06:00"] }
use = { account = "personal", model = "sonnet" }
```

### `[types]`

User-defined task names mapped to a one-line description: `name = "description"`. A name uses letters, digits, `_` and `-`.
When any rule has `when.type`, `worker_start` must be given a `type`; an unknown name is refused with the list and descriptions.

### `[[rule]]`

Rules are checked in file order; the first match wins.

- `when` (optional, all given conditions must hold; no `when` or `when = {}` matches always):
  - `type`: one of `[types]`.
  - `days`: `"mon-fri"`, `"mon,wed,fri"`, `"sat-sun"` (local weekday; ranges go forward).
  - `hours`: array of `"HH:MM-HH:MM"` local-time windows, start included, end excluded. A window whose end is earlier than its start
    wraps across midnight (`"22:00-06:00"` is 22:00 to 06:00 the next day).
  - `skip_dates`: array of `"YYYY-MM-DD"` local dates on which the rule does not match.
  - `folder`: absolute path or `~/...`; matches that folder and any folder inside it (path components, so `/a/bc` is not in `/a/b`).
- `use` (required; all fields optional):
  - `account`: `"master"` (the master's own account) or the name of a saved start command from `commands.toml`. The rule is the user's
    consent for that account; no `user_quote` is needed for it.
  - `model`: model alias or id, passed to the worker as `--model`.
  - `args`: extra flags for the worker's command, one word each; the same refusals as `worker_start`'s `args` apply.
  - `agent`: `"claude"` (default) or `"codex"`.

## What the master may see and override

The reply has a `WORKER_RULE` line (`#1`, and its `when ... -> use ...` summary), `master_status` repeats it, and the pane tag
in the window shows the rule. The worker's `meta.json` records it; a resume keeps the rule's account, model, args and agent.

`account`, `model`, `args` or `agent` given by the master that differ from the matched rule are refused unless the user's own words
allow the override (`user_quote`, typed to the master or in a saved rule line, as for an account today). The rules in the file count
as the user's consent for the account they name, not as consent for something else.

## Cloud workers

A rule matches a `cloud` start too, but a rule's `account` and `args` are for a claude in the window: they are left out, the session
runs on the master's account, and the reply says so. The rule's `model` applies. An `account` or `args` the master passes itself
is still refused with `cloud`, as is a rule's `agent = "codex"`.

## Tool

- `worker_rules` with `action: "show"` (default): prints the path and `TYPE` / `RULE` lines; a missing file says so.
- `worker_rules` with `action: "set"`, `text` (the whole file) and `user_quote`: checks the file, writes it atomically with mode
  `0600`, and prints the parsed rules. An invalid file is refused and the old file stays.

## Not in v1

- Switching on exhausted quota.
- Rules apply to new starts only, not to a resume.
- `folder` is one folder per rule.
