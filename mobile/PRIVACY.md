# Privacy

Master Agent Remote, the phone app for [master-agent](../README.md), on iPhone, iPad and Android. It has no account and no ads. It uses Google Analytics for Firebase for a few coarse product events (the app opened, a Mac paired, screens and features used, and the Remote Access subscription): never chat, prompts, answers, code, paths, project, worker or host names, and no advertising id, no IDFV, no ad personalisation and no tracking (no ATT prompt). Its publisher receives no project, chat or code.

## Kept on the phone

| What | iPhone, iPad | Android |
|---|---|---|
| Each Mac's key | Keychain, this device only | encrypted with a key in the Android Keystore |
| A Mac's login password, only if you use **Unlock Mac** | Keychain, this device only, readable only with Face ID | encrypted with a key in the Android Keystore that opens only with your fingerprint or face |
| Each Mac's name and addresses, and what it last said (masters, workers, their status, questions and open items) | the app's storage | the app's storage |
| For the Home Screen widget: each Mac's name, addresses and relay pass, and whether its screen was last locked | Keychain, this device only | encrypted with a key in the Android Keystore |
| Settings | the app's storage | the app's storage |
| The dictation models, when you download them (Settings > Dictation, or the first dictation), and their unpacked copies | the app's storage, left out of backups | the app's storage, left out of backups |

Remove the password on that Mac's screen. Removing a Mac in the app removes what was kept for it. Deleting the app removes the app's storage, which is left out of cloud and computer backups. On Android this removes everything. iOS keeps Keychain items of a deleted app: the next install of this app removes them at its first start.

## Sent

| To | What |
|---|---|
| Your Mac | what you type, the answers you choose, the photos you pick or paste. Encrypted end to end, directly on your network (or through a relay, below). Its login password when you tap **Unlock Mac**, sealed end to end the same way |
| Your Mac, when it asks for a password or code | what you type in that field, sealed once more to a key made for that one request. The app does not keep, log or copy it |
| The relay, when the phone reaches your Mac through it (iPhone, iPad and Android with the Remote Access subscription, or, in an app you built with its address, a relay of your own) | it passes the encrypted messages on and cannot read them. It sees the IP addresses of the phone and the Mac, a random-looking id of the Mac, and the time and size of messages; none of it is stored or logged |
| The relay, if you subscribe to remote access (iPhone, iPad and Android) | the App Store's signed record of the subscription (iPhone, iPad), or the Google Play purchase token and product id (Android), to check it. It is not stored |
| The notification relay, only if you turn notifications on | the device token Apple or Google gives the app, and the phone's IP address when it registers (held in memory to limit abuse). For each notification, and each silent message that removes one that is over: a note only your phone can open (when a master finishes, it holds the first lines of its reply and what it needs from you, with secrets redacted; your lock screen shows them as your notification settings allow), and the Mac's IP address (held in memory to limit abuse). The relay stores and logs nothing; see [relay](../relay/README.md) |
| Hugging Face, only when you download the dictation models | an ordinary file download from the public repository of the model (tinyasr); the recording stays on the phone and is never sent |
| Apple (iPhone, iPad) | the device token, the time and length of a notification and of the silent message that removes one, and the words "A master needs you" |
| Google (Android), only if you turn notifications on | Firebase Cloud Messaging makes an installation id and a registration token for this install, and carries the sealed notes: Google sees the id, the token, the time and length of each note, and no words. See [Firebase privacy](https://firebase.google.com/support/privacy) |
| Google (Firebase Analytics), on iPhone, iPad and Android | coarse product events only: `app_open`; `pairing_done` (control or view only); `screen_view` (home, items, settings, workers, chat, item, done, mac, pairing, paired, pair_fail, consent, update); `feature_used` (dictation, unlock_mac, model_picker, account_switch, usage, attach, photo, file, stop_turn, open_link, send_message, answer_question, notifications, review_store, diagnostics); `paywall_view`, `paywall_start` and `paywall_result` (purchased, restored, redeemed, pending, cancelled, failed). The Firebase Analytics SDK also sends the app-instance id it makes for this install, device model, OS version, language, app version and an approximate location from the IP address. Never chat, prompts, answers, code, paths, project, worker or host names. Debug builds send nothing unless launched with `-analytics` (iOS) or `--ez analytics true` (Android). Kept by Google for 14 months. See [Firebase privacy](https://firebase.google.com/support/privacy) |
| Google (Android), when you subscribe to Remote Access | Google Play takes the payment under [Google's privacy policy](https://policies.google.com/privacy); the relay sends the purchase token to Google's Play Developer API to check the subscription before it opens the way |

Nothing is sold, and nothing is used for advertising or tracking. Everything sent is encrypted in transit.

## Permissions

| Permission | Why |
|---|---|
| Camera | to scan the pairing code |
| Face ID, or the Android screen lock and biometrics | to confirm it is you before a session is shown, once you have done nothing in the app for 5 minutes (10 or 15 if you choose in Settings); time away from the app counts, and a new pairing or a changed clock asks again. Within that time, sessions open and answers and messages are sent without asking again. Unlocking a Mac asks every time. The titles of waiting questions and open items show on the lists without it |
| Local network | to reach your Mac |
| Microphone (iPhone, iPad, Android) | to dictate a message. The recording is turned into text on the phone; it is not kept and is never sent anywhere |
| Notifications | to tell you a question is waiting, or a master has finished |

The Home Screen widget, if you add it, shows a Mac's name and whether it is locked to anyone who can see your Home Screen.

Photos are picked in the system's own picker: the app sees only those you pick or paste.

## Questions and deletion

The publisher holds no account or chat about you to delete. Analytics is keyed only to an app-instance id made for this installation, not to you: deleting the app stops the link, and Google keeps the events for up to 14 months. Questions: [issues](https://github.com/trmquang93/master-agent-app/issues).
