# Google Play

| What | Where |
|---|---|
| Listing text | `listing/en-US/` |
| Icon, feature graphic, screenshots | `graphics/` |
| Privacy page (same text as ../../PRIVACY.md), to publish | `privacy/index.html` |

App: `com.quangtran.masteragent`, developer account qtrm, closed testing. Upload key: outside the repository.

Build: `./gradlew :app:bundleRelease -PsigningProps=<android-signing.properties> -PversionCode=<n>` in `../../android`.

App access for review: no login; "Try the demo" on the first screen.

## Subscriptions

Created through the Google Play Developer API (Publishing API, with a Google service account in the Play Console's users holding
**View financial data** on this app):

| Product | Base plan | Price (US) | Offer |
|---|---|---|---|
| `remote.monthly` | `monthly`, P1M | US$0.99 | `free-trial`: 7 days free, new subscribers (any subscription in the app), then US$0.99 a month |
| `remote.yearly` | `yearly`, P1Y | US$9.99 | `free-trial`: 7 days free, new subscribers (any subscription in the app), then US$9.99 a year |

Both base plans and offers are `ACTIVE`, priced in Play's 174 regions from USD through `pricing:convertRegionPrices` (`US$0.99` /
`US$9.99`; VN 26,000 / 260,000 VND; `otherRegionsConfig` US$0.99 / €0.94 and US$9.99 / €9.49). The app queries `remote.monthly` / `remote.yearly` (Play Billing, `SUBS`), buys the free-trial offer
when Play lists it and otherwise the base plan, acknowledges the purchase, and sends the purchase token to the relay, which checks it with
`purchases.subscriptionsv2.get`.
