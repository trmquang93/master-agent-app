# Analytics (Firebase): what is sent and the store answers to update

Firebase project `master-agent-tmq` (project number 285245403267; the same project as Android push), Google Analytics for Firebase on iPhone, iPad and Android. SDK: `FirebaseAnalyticsCore` on iOS (no advertising identifier) and `firebase-analytics` on Android; no UMP, no ATT, no IDFV, no advertising ID and no ad personalisation.

## What the app sends

| Event | When | Parameters (fixed lists, see `src/analytics.rs`) |
|---|---|---|
| `app_open` | once per launch | none |
| `pairing_done` | a Mac is paired | `mode`: `control` or `view` |
| `screen_view` | the screen on top changes | `screen`: `home`, `items`, `settings`, `workers`, `chat`, `item`, `done`, `mac`, `pairing`, `paired`, `pair_fail`, `consent`, `update` |
| `feature_used` | a feature is used | `feature`: `dictation`, `unlock_mac`, `model_picker`, `account_switch`, `usage`, `attach`, `photo`, `file`, `stop_turn`, `open_link`, `send_message`, `answer_question`, `notifications`, `review_store`, `diagnostics` |
| `paywall_view` | the Remote Access sheet opens | none |
| `paywall_start` | Subscribe tapped | none |
| `paywall_result` | the store answers | `result`: `purchased`, `restored`, `redeemed`, `pending`, `cancelled`, `failed` |

Never sent: chat, prompts, answers, code, file names or paths, project, worker, master or Mac/host names, addresses, tokens or keys. The demo logs nothing. Debug builds send nothing unless launched with `-analytics` (iOS) or `--ez analytics true` (Android); the Android pre-launch report is left out too. Firebase Analytics adds its own app-instance id, device model, OS version, language, app version and an approximate location from the IP address. Google keeps the events for 14 months.

## App Store Connect — App Privacy (iPhone and iPad)

Currently "Data Not Collected". Change it to declare collection as follows:

| Question | Answer |
|---|---|
| Data Collection ("Does your app collect data?") | Yes (was No) |
| Data used to track you | None (unchanged: no ATT, `NSPrivacyTracking` false) |

Add these data types:

| Data type | Collected | Linked to the user | Used for tracking | Purposes |
|---|---|---|---|---|
| Identifiers → Device ID | Yes | No | No | Analytics (Firebase app-instance id; not the advertising id) |
| Usage Data → Product Interaction | Yes | No | No | Analytics (the events above) |
| Location → Coarse Location | Yes | No | No | Analytics (approximate location from the IP address) |

`ios/App/PrivacyInfo.xcprivacy` already matches: `NSPrivacyTracking` false, Device ID, Product Interaction and Coarse Location all `Linked = NO`, `Tracking = NO`, purpose Analytics.

## Google Play — Data safety (Android)

Currently "No data collected". Change it to "Yes" and add these types:

| Data type | Collected | Shared | Processed ephemerally | Required or optional | Purpose |
|---|---|---|---|---|---|
| App activity → App interactions | Yes | No* | No | Required | Analytics (the events above) |
| App info and performance → Diagnostics | Yes | No* | No | Required | Analytics (device model, OS version, language, app version, SDK diagnostics) |
| Device or other IDs | Yes | No* | No | Required | Analytics (app-instance id; not the advertising id) |
| Location → Approximate location | Yes | No* | No | Required | Analytics (approximate location from the IP address) |

\* Firebase Analytics is processed by Google as a processor on our behalf. If Play Console treats that as sharing, mark each row Shared with Google (Analytics purpose); Google's Firebase Analytics terms do not use the data for Google's own advertising.

- Data encrypted in transit: **Yes**.
- Data deletion: users can request deletion? **No** account; say in the free text that the app-instance id is reset by uninstalling the app and Google keeps analytics for up to 14 months.
- Data collection optional: **No**; there is no account and no opt-out inside the app.
- Data used for advertising or marketing, or for personalisation: **No**. No advertising ID: `com.google.android.gms.permission.AD_ID` is removed from the merged manifest and `google_analytics_adid_collection_enabled` / `google_analytics_default_allow_ad_personalization_signals` are false.
- Ads: the app has no ads (unchanged).

## Google Analytics property settings

Retention: 14 months. Google signals: off. Ads personalisation: off. Granular location and device data collection: off. Events `pairing_done`, `screen_view`, `feature_used` and `paywall_result` are the custom events; `mode`, `screen`, `feature` and `result` are registered as event-scoped custom dimensions. Already set in the property: retention 14 months, Google signals off, ads personalisation off, granular location and device data collection off.
