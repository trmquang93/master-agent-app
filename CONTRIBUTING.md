# Contributing

Thanks for helping. Master Agent is a Rust workspace (`crates/*`); the binary is `crates/master-agent`.

## Set up

```sh
git clone https://github.com/trmquang93/master-agent-app
cd master-agent-app
cargo build
cargo test --workspace --locked
```

Needs macOS, a Rust toolchain and, for the opt-in end-to-end tests only, a logged-in `claude` CLI. Everything else runs against the fake claude in `tests/` and `crates/*/tests/`.

`scripts/test.sh` runs the suite the way the release does: a test that fails is rerun alone once and reported FLAKY if it then passes. A FLAKY test is a bug in the test (it depends on timing or load); see [docs/release](docs/release/README.md#tests-that-depend-on-time).

Some tests compare against the original Python implementation and skip themselves unless `MA_ORACLE_DIR` / `MA_SKILL_DIR` point at it. You do not need it.

## Before you open a PR

- `cargo build --workspace` and `cargo test --workspace --locked` pass **on your machine**. GitHub Actions does not test pull requests or pushes to `main` (the suite is slow on a macOS runner); it runs the full suite only when a `v*` tag is pushed, before anything is published. A maintainer can run it on a branch by hand: `gh workflow run CI --ref <branch>`.
- A bug fix comes with a test that fails without the fix. A UI change comes with a snapshot test (`crates/master-agent/tests/snapshots/`).
- Keep the change small and in the style of the code around it. No drive-by refactors.
- `instructions.md` is the text the master receives and has a size limit (3 KB); `docs/p6/tools.md` is generated from the code, `ma-docs` tests check both.
- No personal data in commits, tests, fixtures or docs: no local paths (`/Users/<you>`), usernames, emails, tokens. Secret-shaped strings in tests must be made up.
- Commit source only: no recordings, screenshots, logs or generated reports; do not commit QA or build output.
- Commit messages: a short line saying what changed and why.

## Releasing (maintainers)

`scripts/release.sh X.Y.Z` from a clean `development`, then the commands it prints; the real-claude `scripts/ship-check.sh` is optional (`scripts/ship-needed.sh` says when). See [docs/release](docs/release/README.md).

## Layout

| Crate | Role |
| --- | --- |
| `ma-proto` | wire types, tool definitions |
| `ma-core` | PTY panes, screen state, detection, control socket |
| `ma-agent` | what differs between the agents in a pane: screen, hooks, transcript, launch |
| `ma-ui` | terminal UI (ratatui): layouts, cards, copy mode |
| `ma-master` | the master and worker tools |
| `ma-mcp` | stdio MCP server, claude argument injection, `doctor` |
| `ma-notes` | focus, claims, items, memory as files |
| `ma-guard` | redaction, `user_quote` gate, master guard |
| `ma-docs` | instructions and tool reference checks |
| `ma-update` | signed self-update |
| `master-agent` | the binary: CLI, home screen, restart, the hub and its web page |
| `mobile/` | the phone app: iPhone, iPad and Android |
| `relay/` | the relay for notifications and remote access |

See [docs/ROADMAP.md](docs/ROADMAP.md) for where help is most useful (Linux port, agent adapters).

## Reporting bugs and ideas

Use the issue templates. For security problems read [SECURITY.md](SECURITY.md) first.

By contributing you agree that your work is released under the [MIT license](LICENSE).
