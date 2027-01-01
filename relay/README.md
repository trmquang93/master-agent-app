# Relay

A Cloudflare Worker for a Mac's [hub](../docs/hub/README.md). Two jobs:

| Job | |
|---|---|
| Notifications | between the hub and Apple / Google. It holds the push keys, which belong to the app's publisher. Wire format: [protocol.md, Notifications](../docs/hub/protocol.md#notifications) |
| Remote access | a room per Mac (a Durable Object) that passes on what a phone and its Mac say to each other, sealed end to end. Wire format and limits: [protocol.md, Remote access](../docs/hub/protocol.md#remote-access) |

## Who sees what

| | |
|---|---|
| Relay, Apple, Google | a device token, a time, a length, "A master needs you" (Google: no words), and when a silent "remove notifications" goes out |
| Relay only | the Mac's IP address, in memory, for the rate limit |
| Relay, with remote access | both IP addresses, the room id, the time and size of each message; in memory only. A subscriber's proof (the App Store's signed transaction on iPhone and iPad, or the Google Play purchase token on Android), checked and not kept |
| Nobody in between | project, worker, question, answer, code |

It stores nothing and logs nothing: the rooms write nothing to their storage, no `console` call, observability and logpush off. Cloudflare's dashboard still counts requests.

## Abuse

| | |
|---|---|
| Push to a phone | needs a ticket, and a ticket is only ever pushed to the token it is for. Knowing a token is not enough; a made-up push never reaches Apple or Google |
| Flooding one phone | 20 a minute per device for notifications and 20 for silent removals, 5 registrations a minute per address and per token |
| Using up the free quota | **not prevented**: the limits are per Cloudflare location and approximate, and a refused request still counts against 100,000 a day. Past that, notifications stop until 00:00 UTC; nothing is billed on the free plan. Accepted for now: the relay stays on its `workers.dev` address, where no firewall rule can stand in front of it. A custom domain with a Cloudflare rate rule (and `workers_dev` off) is the way to close it; hubs already released would keep the old address |

## Deploy

```sh
node --test test/*.test.mjs
npx wrangler@4 deploy
npx wrangler@4 secret put APNS_KEY_SANDBOX      # the .p8 on stdin
npx wrangler@4 secret put APNS_KEY_PRODUCTION
npx wrangler@4 secret put FCM_SERVICE_ACCOUNT   # the service account's JSON
openssl rand -base64 32 | npx wrangler@4 secret put TICKET_KEY   # changing it makes every ticket void; under 32 characters the relay refuses to work
```

Subscription, only for a relay that charges for remote access (unset: any paired phone comes in):

```sh
openssl rand -base64 32 | npx wrangler@4 secret put PASS_KEY   # signs the passes; under 32 characters /v1/pass refuses to work
echo 1 | npx wrangler@4 secret put REQUIRE_PASS                # paired phones now need a pass
npx wrangler@4 secret put PLAY_SERVICE_ACCOUNT < <path to the service account json>   # Android: checks Google Play purchases
```

`/v1/pass` takes a StoreKit 2 transaction of `TOPIC`'s app signed by Apple (`{"jws"}`), or a Google Play purchase token (`{"token","product"}`), and answers a pass that runs out with the period paid for. The Android check asks the Play Developer API (`purchases.subscriptionsv2.get`) with `PLAY_SERVICE_ACCOUNT`: the JSON key of a Google service account in the Play Console's users with **View financial data** on the app, for the `androidpublisher` scope. The package is `PLAY_PACKAGE` (in `wrangler.jsonc`; unset: `TOPIC`). Test purchases (Play licence testers) are marked as sandbox and last a day at most. Do not commit the key. The free plan is enough for one person; past its daily quota rooms and notifications stop together.

Key ids, team and bundle id are in `wrangler.jsonc`: a fork with its own app changes them.

A hub learns the deployed address from outside git: [hub, Notifications](../docs/hub/README.md#notifications). Anyone who has a released binary can read it from there; what protects a phone is its ticket, not the secrecy of the address.
