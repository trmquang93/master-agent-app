# Privacy

The app has no account, no analytics and no ads. Its publisher receives no project, chat or code.

## Kept on the phone

| What | Where |
|---|---|
| Each Mac's key | Keychain, this device only |
| A Mac's login password, only if you use **Unlock Mac** | Keychain, this device only, readable only with Face ID. Remove it on that Mac's screen |
| Each Mac's name and addresses, and what it last said (masters, workers, their status, questions and open items) | the app's storage |
| Settings | the app's storage |

Removing a Mac in the app removes what was kept for it. Deleting the app removes the app's storage, which is left out of iCloud and computer backups. iOS keeps Keychain items of a deleted app: the next install of this app removes them at its first start.

## Sent

| To | What |
|---|---|
| Your Mac | what you type, the answers you choose, the photos you pick. Encrypted end to end: directly on your network, or through our relay when you are away from it. Its login password when you tap **Unlock Mac**, sealed end to end the same way: away from the Mac it passes through our relay as ciphertext the relay cannot read |
| The relay, when the phone reaches your Mac through it | it passes the encrypted messages on and cannot read them. It sees the IP addresses of the phone and the Mac, a random-looking id of the Mac, and the time and size of messages; none of it is stored or logged |
| The relay, if you subscribe to remote access | the App Store's signed record of the subscription, to check it. It is not stored |
| Your Mac, when it asks for a password or code | what you type in that field, sealed once more to a key made for that one request. The app does not keep, log or copy it |
| The notification relay, only if you turn notifications on | the device token Apple gives the app, and the phone's IP address when it registers (held in memory to limit abuse). For each notification, and each silent message that removes one that is over: a note only your phone can open (when a master finishes, it holds the first lines of its reply and what it needs from you, with secrets redacted; your lock screen shows them as your iOS **Show Previews** setting allows), and the Mac's IP address (held in memory to limit abuse). The relay stores and logs nothing; see [relay](../relay/README.md) |
| Apple | the device token, the time and length of a notification and of the silent message that removes one, and the words "A master needs you" |

## Permissions

| Permission | Why |
|---|---|
| Camera | to scan the pairing code |
| Face ID | to confirm it is you when you open a session and when you come back to the app. Inside an open session, answers and messages are not asked about again. Unlocking a Mac asks every time. The titles of waiting questions and open items show on the lists without it |
| Local network | to reach your Mac |
| Notifications | to tell you a question is waiting, or a master has finished |

Questions: [issues](https://github.com/trmquang93/master-agent-app/issues).
