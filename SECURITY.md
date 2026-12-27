# Security policy

## Reporting a vulnerability

Please do not open a public issue for a security problem. Use GitHub's private reporting: **Security** tab of https://github.com/trmquang93/master-agent-app, then **Report a vulnerability**.

Include the version (`master-agent --version`), macOS version, what you did and what happened. You should get an answer within a week.

## Supported versions

Only the latest release gets fixes.

## What is in scope

Master Agent starts `claude` processes, types into them and reads their output for a master session, so these matter most:

- the control socket (`/tmp/master-agent-<uid>/`, mode 0600 files, per-run token): another local user or process reaching it;
- the `user_quote` gate: a worker or event text making the master act as if the user approved something;
- redaction: a secret in a worker's output reaching the master's context, an event or a log;
- the `--guard-master` hook letting a write through;
- the restart manifest and the `claude` shim on `PATH`;
- the updater: an archive or a redirect that makes it install or run something the maintainer did not sign, write outside its folders, or leave a broken binary behind.

Out of scope: what a `claude` session does with the permissions you give it, and vulnerabilities in Claude Code itself (report those to Anthropic).

## Release signing

Each archive of a release has a [minisign](https://jedisct1.github.io/minisign/) (Ed25519) signature beside it, `<archive>.minisig`. The public key is compiled into the updater, and is:

```
RWQS4Y1G3dDSD/Y1k+YGBesTWfmZjOFqISRCTDSvYCPocvgUwSEqaoJH
```

Check a download by hand: `minisign -Vm master-agent-<tag>-<target>.tar.gz -P RWQS4Y1G3dDSD/Y1k+YGBesTWfmZjOFqISRCTDSvYCPocvgUwSEqaoJH`.

- The private key is held outside GitHub, on the maintainer's Mac. No workflow, secret or token of this repository can sign.
- What is published is built on that Mac from the tagged source and signed there ([docs/release](docs/release/README.md)). GitHub Actions is the test gate only; the workflow leaves a draft release, which the updater never sees.
- The updater refuses a release without a signature, or with one that does not verify, before it opens the archive. An older signed archive served as a newer version is refused too: the version is part of the signed content.
- So a taken-over GitHub account can delete or hide releases, but cannot make an installed copy run its binary. It does not protect against harmful source code that gets into a tag the maintainer builds.
- **0.9.3 and older do not check signatures.** Their next update is trusted on the GitHub release alone, as before; from the version it installs on, a signature is required. To skip that last step of trust, download the new version and run the `minisign` command above before installing it.
- A lost or leaked key is replaced by a release signed with the old key that carries the new public key; if the old key cannot be used, a new version has to be installed by hand.

## Code signature (macOS)

Releases after 0.13.1 are signed with the maintainer's Apple Developer ID (team `WVYA86B7LC`, identifier `io.github.trmquang93.master-agent`), on the same Mac as above. It is what keeps a macOS permission across updates; the updater's trust stays with the minisign signature. They are not notarized and have no hardened runtime: a copy downloaded with a browser is quarantined and Gatekeeper refuses it, while `install.sh`, `curl` and the updater set no quarantine flag.

Check an unpacked binary: `codesign -dvv master-agent`.

## Good to know

- The phone app and the web page reach the Mac through the hub ([docs/hub](docs/hub/README.md)), which listens only while a device is paired or a code is shown. A browser's key covers every window, so the web page is served over HTTPS only (`tailscale serve`, to your tailnet), never over plain HTTP.
- Notifications of the phone app: only after a paired phone registered for them, the hub posts to the push relay (`relay/`) when a pane begins to wait. It sends the phone's ticket and a note sealed with that phone's key (names of the Mac, window and worker, and ids); the relay sees your IP address, the ticket, the time and the length. The relay's address is built into release binaries and is not in the source; `MASTER_AGENT_RELAY=` or an empty `~/.config/master-agent/hub/relay.url` turns notifications off.
- Remote access (on for a new pairing code; `a` on the QR panel turns it off): the hub connects out to the relay, which pipes the phone's and the Mac's messages. They are sealed end to end with a key agreed per connection, so the relay, or anyone holding a recording and a later-stolen device key, reads nothing. The relay sees both IP addresses, a room id, times and sizes, and can drop or delay. Only a token the Mac listed reaches the hub. A photo of a fresh QR code can pair from anywhere for the 2 minutes it lives. The relay's address comes to the phone inside the QR code and the app sends its App Store transaction there, over HTTPS only: scan codes of your own Macs.
- Unlocking the Mac from the phone is off until you run `master-agent hub unlock on`. The hub then types your login password, sent sealed by the phone app after Face ID, only while the screen is locked; it stores and logs it nowhere. This works on the Mac's network and through the relay alike: through the relay the password travels sealed end to end with the key agreed for that connection, so the relay sees only ciphertext. So a paired iPhone and your Face ID unlock the Mac from anywhere: revoke a lost phone. It needs Accessibility. A program running as you can read the hub's keys, so it could pose as the hub and receive the password at your next tap: leave it off on a Mac where you run software you do not trust. The same switch lets the app and its Home Screen widget lock the screen and see whether it is locked. The widget never holds or sends the password: its Unlock button opens the app. On iPhone the widget extension reads the Mac's device key from the app's Keychain group to do its lock and look, so the widget is as trusted as the app; a revoked phone loses both. Details: [docs/hub](docs/hub/README.md#lock-and-unlock-the-mac-from-the-phone-macos).
- Otherwise Master Agent makes one kind of network call of its own: the update check (and, when a newer release exists, its download). A release build asks `api.github.com` for the latest release of `trmquang93/master-agent-app` 20 seconds after the window starts and every 6 hours after that (at most once an hour per machine), and then downloads the archive from `github.com` / `*.githubusercontent.com`. GitHub sees your IP address and `User-Agent: master-agent/<version>`; nothing else is sent: no identifier, no token, no usage data. Turn it off with `MASTER_AGENT_NO_UPDATE=1`, `master-agent --no-auto-update`, `auto_update = false` in `~/.config/master-agent/ui.toml` or `master-agent update auto off`. A build you compiled yourself (cargo build / install) never makes this call. Details: [docs/update](docs/update/README.md).
- Releases are signed (from the first release after 0.9.3; see [Release signing](#release-signing)). Before anything is put in place the updater checks the maintainer's signature, the `.sha256` (and GitHub's own digest), the archive's layout, the CPU, the code signature and `--version`; then it `rename`s the new binary in and keeps the old one for `master-agent update --rollback`.
- It writes nothing to `~/.claude`; project notes live in `<project>/.claude/session-bridge-notes`, saved commands in `~/.config/master-agent/`.
- Redaction is pattern-based: it catches common token and key shapes, not every secret. Do not rely on it as the only barrier.
