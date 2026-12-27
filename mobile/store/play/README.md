# Google Play

| What | Where |
|---|---|
| Listing text | `listing/en-US/` |
| Icon, feature graphic, screenshots | `graphics/` |
| Privacy page (same text as ../../PRIVACY.md), to publish | `privacy/index.html` |

App: `com.quangtran.masteragent`, developer account qtrm, closed testing. Upload key: outside the repository.

Build: `./gradlew :app:bundleRelease -PsigningProps=<android-signing.properties> -PversionCode=<n>` in `../../android`.

App access for review: no login; "Try the demo" on the first screen.
