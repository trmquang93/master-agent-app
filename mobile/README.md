# Master Agent for iPhone, iPad and Android

[Master Agent Remote on the App Store](https://apps.apple.com/app/id6851216797), for iPhone and iPad; on Android it is `com.quangtran.masteragent` on Google Play.

Watch your masters and workers, answer their questions and send them messages from your phone. An independent companion app for [master-agent](../README.md); not made by or affiliated with Anthropic.

## Use it

1. On the Mac: `Ctrl-]` then `m`, then `s` (control) or `v` (view only). A QR code appears.
2. In the app: **Pair a Mac**, point the camera at the code.

On an iPad or a wide screen the columns follow the window: masters, the master's chat and a Workers sidebar on the right from 1100 pt wide; the chat and the Workers sidebar, with the masters in a sidebar, from 700 pt; one screen at a time below that. The Workers button on the chat header shows or hides the Workers sidebar.

## A hardware keyboard (iPad, iPhone)

Hold ⌘ on an iPad for the list.

| Keys | |
|---|---|
| ⌘Return, Shift+Return | send (Return is a new line) |
| ⌘. | stop the turn |
| Esc, ⌘[ | close a sheet or panel, go back; never answers a question |
| ⌘1-9, ⌥⌘↑ ⌥⌘↓ | master in the left list, previous or next |
| ⌃1-9 | worker in the Workers column |
| ⌘\\, ⇧⌘\\ | Workers column, masters |
| ⌘J, ⌘, | next that needs you, Settings |
| ⌘D, ⌘O, ⌘/ | dictate, attach, commands |
| on a question: 1-9 or ↑ ↓, then Return | choose, confirm; Return alone does nothing |

## Dictate a message

Tap the microphone in the message box (iPhone, iPad and Android), speak Vietnamese or English, and tap Stop (or the microphone again). The words land in the message box to edit and send. The model runs on the phone: the recording never leaves it and is not kept.

The app does not ship the models (tinyasr, Apache-2.0, about 75 MB): the first time, the microphone offers to download them, and **Settings** > **Dictation** downloads, resumes or cancels the download or deletes the models. They are fetched from the base URL the app is built with (`MA_STT_BASE`, see [Dictation models](#dictation-models)) and checked by size and sha256; afterwards dictation works offline. A build made without that URL hides dictation. For the Rust tests, `./fetch-stt-models.sh` puts the packs in `assets/stt` (not in git; see `assets/stt/README.md` and `THIRD_PARTY_NOTICES`).

## Home Screen widget

Long-press the Home Screen, add a widget, pick **Master Agent** > **Lock or unlock** (iPhone: iOS 17 or later). With several Macs, choose one in the widget's settings.

| Shows | Button |
|---|---|
| Locked | **Unlock Mac**: opens the app, Face ID or fingerprint, then as in the app |
| Unlocked | **Lock Mac**: from the widget |
| State unknown (not heard for 20 minutes, or the Mac out of reach) | **Check** |

It needs `master-agent hub unlock on` at the Mac.

## Away from your Mac

| Where the phone is | What it takes |
|---|---|
| Same Wi-Fi, or Tailscale | nothing: free |
| Any other network | **Remote Access**: $0.99 a month or $9.99 a year, 7 days free for new subscribers; App Store on iPhone and iPad, Google Play on Android. In the app: **Get** on the Mac's card, or Settings |

Given an offer code (iPhone, iPad): **Settings** > **Redeem code**. On Android, redeem a code in the Play Store under **Payments & subscriptions**.

A Mac paired before this needs a new code (`s` or `v` on the panel) once. The Mac must be awake; it stays so while plugged in. [Terms](TERMS.md), [privacy](PRIVACY.md).

No Mac at hand: **Try the demo**, or point **Pair a Mac** at [the demo code](assets/demo-qr.png). The demo is made-up sample data inside the app: nothing is sent, no key is made or changed, and the code never expires.

| Problem | Try |
|---|---|
| "Mac not answering" | the Mac is awake, master-agent runs there, both are on the same network |
| No notifications | Settings > Notifications in the app, and the app's notifications in the iPhone's Settings |
| Answering is off | the phone was paired view only, or master-agent on the Mac needs an update |

Report a problem: [issues](https://github.com/trmquang93/master-agent-app/issues). "Copy diagnostics" in the app's settings holds no chat content.

## Your own relay

The app uses one relay, the one it is built with, and no other: a Mac that names another one is not followed there (the Wi-Fi and Tailscale still work). The store app is built with the publisher's. To use [your own](../relay/README.md) you build the app yourself:

| Step | |
|---|---|
| 1. Relay | deploy `relay/` with your own Apple and Google push keys, your Play service account (`PLAY_SERVICE_ACCOUNT`) and your app id (`TOPIC`, `PLAY_PACKAGE`) in `relay/wrangler.jsonc` |
| 2. Mac | its `https://` address as the one line of `~/.config/master-agent/hub/relay.url`, then restart the hub |
| 3. App | your own team and bundle id in `ios/project.yml` (Android: your application id and `google-services.json`), then build with the address: `MA_RELAY_URL=https://relay.example ./build-ios.sh`, or `MA_RELAY_URL=https://relay.example ./gradlew :app:assembleRelease` in `android/` |

Without `MA_RELAY_URL` the build scripts read `~/.config/master-agent/hub/relay.url`, which also covers a build started from Xcode or Android Studio. `MA_RELAY_URL=` (empty), or neither, builds an app with no relay. The script prints `relay: built in` or `relay: none`. A Mac that uses another relay than a paired app's says so on `Ctrl-]` `m` and in `master-agent hub status`.

Analytics (Firebase) config files stay out of the repository like the signing key: put `GoogleService-Info.plist` and `google-services.json` in `~/.config/master-agent/firebase/` (or in `MA_FIREBASE_DIR`). The build scripts copy them into place (both gitignored) and print `analytics: Firebase config` or `analytics: none`; without them the app builds and sends nothing. The store builds use the publisher's project `master-agent-tmq`. [What is logged and the privacy answers](store/analytics-privacy.md).

## Dictation models

The dictation packs are downloaded from one base URL, the one the app is built with, and no URL is kept in the source. `./build-ios.sh`, `./build-android.sh` and `./fetch-stt-models.sh` read it the same way: `MA_STT_BASE`, else the one line of `~/.config/master-agent/hub/stt.url` (which also covers a build started from Xcode or Android Studio). Each pack is fetched as `<MA_STT_BASE>/<file>`; the base names a pinned upstream release and the packs' sizes and sha256 are pinned in `src/stt.rs`. The scripts print `stt: built in` or `stt: none`. `MA_STT_BASE=` (empty), or neither, builds an app with no dictation: the microphone and the Settings section are hidden, and anything that asks says it is not available in this build.

## Build

The UI is Rust ([RustCanvas](https://github.com/trmquang93/rustcanvas)); `ios/` is the thin host.

```sh
./setup.sh <path to a rustcanvas checkout>            # at the commit in RUSTCANVAS_REV (RUSTCANVAS_ANY=1: any)
cargo test                                             # the app, headless
MA_HUB_BIN=../target/debug/master-agent cargo test     # and against a real hub (`hub demo`); remote access also needs `node`
./build-ios.sh && (cd ios && xcodegen generate)        # then build the MasterAgent scheme
```

A release names no folder of the builder's Mac, and its scripts fail if one gets in ([check](../scripts/check-local-paths.sh)). Android: `./gradlew :app:bundleRelease` as usual. iPhone: archive with `MA_EXPORT_OPTIONS=<ExportOptions.plist> ./archive-ios.sh <out dir>`, not from Xcode.

| Path | |
|---|---|
| `src/` | screens, the hub protocol ([protocol.md](../docs/hub/protocol.md)), notifications, coarse analytics ([analytics.rs](src/analytics.rs)) |
| `ios/App` | host, CryptoKit, photo and file pickers, file viewer, paste |
| `ios/NotificationService` | opens the sealed notification on the phone |
| `assets/fonts` | Inter and JetBrains Mono, with their licences |
