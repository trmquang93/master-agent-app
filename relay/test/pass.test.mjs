import test from 'node:test';
import assert from 'node:assert/strict';
import { env, upstream } from './fakes.mjs';
import { chain } from './certs.mjs';
import worker from '../src/worker.js';
import { ROOTS, GRACE_S, SANDBOX_S, PLAY_SCOPE, openPass } from '../src/pass.js';

const PASS_KEY = 'test pass key, at least 32 characters';
const now = () => Math.floor(Date.now() / 1000);
const apple = chain();
ROOTS.add(apple.root);

const bought = over => ({
  bundleId: 'com.example.app', productId: 'remote.monthly', environment: 'Production', originalTransactionId: '2000000000000001',
  signedDate: Date.now(), expiresDate: Date.now() + 30 * 86400_000, ...over,
});

async function post(body, e = Object.assign(env(), { PASS_KEY })) {
  const text = JSON.stringify(body);
  const r = await worker.fetch(new Request('https://relay.example/v1/pass', { method: 'POST', headers: { 'content-length': String(text.length) }, body: text }), e);
  return { status: r.status, ...(await r.json()) };
}

test('a signed subscription becomes a pass that ends three days after its period', async () => {
  const t = bought();
  const r = await post({ jws: apple.jws(t) });
  assert.equal(r.status, 200, r.code);
  assert.equal(r.expires, Math.floor(t.expiresDate / 1000) + GRACE_S);
  const claims = await openPass({ PASS_KEY }, r.pass);
  assert.deepEqual([claims.e, claims.t], [r.expires, undefined]);
  assert.ok(!r.pass.includes(t.originalTransactionId) && !Buffer.from(r.pass.split('.')[0], 'base64url').toString().includes(t.originalTransactionId));
  assert.equal(await openPass({ PASS_KEY: PASS_KEY.toUpperCase() }, r.pass), null);
});

test('the yearly plan becomes a pass as well', async () => {
  const t = bought({ productId: 'remote.yearly', expiresDate: Date.now() + 365 * 86400_000 });
  const r = await post({ jws: apple.jws(t) });
  assert.equal(r.status, 200, r.code);
  assert.equal(r.expires, Math.floor(t.expiresDate / 1000) + GRACE_S);
  const claims = await openPass({ PASS_KEY }, r.pass);
  assert.deepEqual([claims.e, claims.t], [r.expires, undefined]);
});

test('a sandbox one is marked and short', async () => {
  const r = await post({ jws: apple.jws(bought({ environment: 'Sandbox' })) });
  const claims = await openPass({ PASS_KEY }, r.pass);
  assert.equal(claims.t, 1);
  assert.ok(claims.e <= now() + SANDBOX_S);
});

test('nothing Apple did not sign for this app and this product, running, gets a pass', async () => {
  const stranger = chain(), unmarked = chain({ marks: false });
  ROOTS.add(unmarked.root);
  const good = apple.jws(bought());
  const [head, body, sig] = good.split('.');
  const swapped = [head, Buffer.from(JSON.stringify(bought({ originalTransactionId: '1' }))).toString('base64url'), sig].join('.');
  const cases = {
    'a chain to another root': stranger.jws(bought()),
    'certificates without Apple marks': unmarked.jws(bought()),
    'a body that was changed': swapped,
    'another algorithm': apple.jws(bought(), { alg: 'none' }),
    'a short chain': apple.jws(bought(), { x5c: [] }),
    'another app': apple.jws(bought({ bundleId: 'com.other.app' })),
    'another product': apple.jws(bought({ productId: 'remote.weekly' })),
    'an Xcode test': apple.jws(bought({ environment: 'Xcode' })),
    'refunded': apple.jws(bought({ revocationDate: Date.now() })),
    'not a subscription': apple.jws(bought({ expiresDate: undefined })),
    'signed before its certificates': apple.jws(bought({ signedDate: Date.now() - 86400_000 })),
    'junk': 'a.b.c',
  };
  for (const [why, jws] of Object.entries(cases)) assert.deepEqual([(await post({ jws })).code, why], ['invalid', why]);
  assert.equal((await post({ jws: apple.jws(bought({ expiresDate: Date.now() - (GRACE_S + 60) * 1000 })) })).code, 'expired');
  assert.equal((await post({ jws: apple.jws(bought({ expiresDate: Date.now() - 60_000 })) })).status, 200, 'the three days');
  assert.equal((await post({ receipt: good })).status, 400);
  assert.equal((await post({ jws: 'x'.repeat(20_000) })).status, 400);
  assert.equal((await post({ jws: good }, env())).code, 'not_configured');
  assert.ok(head && body);
});

// ---- Google Play -----------------------------------------------------------------------------------------------

/** The relay env with a Play service account (the stand-in key of `env()`), and the Play API stubbed to answer `purchase`. */
function play(purchase, { status = 200, over = {} } = {}) {
  const e = env();
  e.PASS_KEY = PASS_KEY;
  e.PLAY_SERVICE_ACCOUNT = e.FCM_SERVICE_ACCOUNT;
  Object.assign(e, over);
  const calls = upstream(url => {
    if (url.includes('/purchases/subscriptionsv2/tokens/')) {
      return purchase instanceof Response ? purchase : Response.json(purchase, { status });
    }
    return null;
  });
  return { e, calls };
}

const later = (seconds = 3600) => new Date(Date.now() + seconds * 1000).toISOString();

const playBought = over => ({
  kind: 'androidpublisher#subscriptionPurchaseV2',
  subscriptionState: 'SUBSCRIPTION_STATE_ACTIVE',
  acknowledgementState: 'ACKNOWLEDGEMENT_STATE_ACKNOWLEDGED',
  lineItems: [{ productId: 'remote.monthly', expiryTime: later(), autoRenewingPlan: { autoRenewEnabled: true } }],
  ...over,
});

test('a Google Play purchase is checked with the Play Developer API and becomes a pass', async () => {
  let p = play(playBought());
  const r = await post({ token: 'play-token-1', product: 'remote.monthly' }, p.e);
  assert.equal(r.status, 200, r.code);
  const claims = await openPass({ PASS_KEY }, r.pass);
  assert.equal(claims.e, r.expires);
  assert.equal(claims.t, undefined);
  assert.ok(!r.pass.includes('play-token-1') && !Buffer.from(r.pass.split('.')[0], 'base64url').toString().includes('play-token-1'));
  assert.equal(await openPass({ PASS_KEY: PASS_KEY.toUpperCase() }, r.pass), null);
  const api = p.calls.find(c => c.url.includes('androidpublisher'));
  assert.equal(api.url, 'https://androidpublisher.googleapis.com/androidpublisher/v3/applications/com.example.app/purchases/subscriptionsv2/tokens/play-token-1');
  assert.equal(api.headers.authorization, 'Bearer ya29.fake');
  const auth = p.calls.find(c => c.url.includes('oauth2'));
  const c = claimsOf(new URLSearchParams(auth.body).get('assertion'), p.e.keys.google);
  assert.equal(c.scope, PLAY_SCOPE);

  // the yearly plan, and a token without naming its plan
  p = play(playBought({ lineItems: [{ productId: 'remote.yearly', expiryTime: later(365 * 86400) }] }));
  const yearly = await post({ token: 'play-token-2', product: 'remote.yearly' }, p.e);
  assert.equal(yearly.status, 200, yearly.code);
  const any = await post({ token: 'play-token-2' }, p.e);
  assert.equal(any.status, 200, any.code);

  // PLAY_PACKAGE wins over TOPIC for the app whose purchase is asked for
  p = play(playBought(), { over: { PLAY_PACKAGE: 'com.other.android' } });
  assert.equal((await post({ token: 'play-token-3' }, p.e)).status, 200);
  assert.ok(p.calls.find(c => c.url.includes('/applications/com.other.android/')));

  // canceled but not expired yet: the paid days run to the end
  p = play(playBought({ subscriptionState: 'SUBSCRIPTION_STATE_CANCELED' }));
  assert.equal((await post({ token: 'play-token-4' }, p.e)).status, 200);
});

function claimsOf(jwt, key) {
  const [head, body] = jwt.split('.');
  return { ...JSON.parse(Buffer.from(head, 'base64url')), ...JSON.parse(Buffer.from(body, 'base64url')) };
}

test('a Google Play test purchase is marked sandbox and lasts a day at most', async () => {
  const p = play(playBought({ testPurchase: {}, lineItems: [{ productId: 'remote.monthly', expiryTime: later(30 * 86400) }] }));
  const r = await post({ token: 'play-test-token', product: 'remote.monthly' }, p.e);
  assert.equal(r.status, 200, r.code);
  const claims = await openPass({ PASS_KEY }, r.pass);
  assert.equal(claims.t, 1);
  assert.ok(claims.e <= now() + SANDBOX_S);
  assert.equal(claims.e, r.expires);
});

test('nothing Google Play did not confirm for this app and plan, running, gets a pass', async () => {
  const invalid = [
    ['not a subscription', { lineItems: [] }],
    ['no line items', { lineItems: undefined }],
    ['a line item without an expiry', { lineItems: [{ productId: 'remote.monthly' }] }],
    ['a bad expiry', { lineItems: [{ productId: 'remote.monthly', expiryTime: 'soon' }] }],
    ['pending', { subscriptionState: 'SUBSCRIPTION_STATE_PENDING' }],
    ['paused', { subscriptionState: 'SUBSCRIPTION_STATE_PAUSED' }],
    ['on hold', { subscriptionState: 'SUBSCRIPTION_STATE_ON_HOLD' }],
    ['pending and canceled', { subscriptionState: 'SUBSCRIPTION_STATE_PENDING_PURCHASE_CANCELED' }],
    ['expired state with time left', { subscriptionState: 'SUBSCRIPTION_STATE_EXPIRED' }],
    ['another product only', { lineItems: [{ productId: 'remote.weekly', expiryTime: later() }] }],
  ];
  for (const [why, over] of invalid) {
    const p = play(playBought(over));
    assert.deepEqual([(await post({ token: 't' }, p.e)).code, why], ['invalid', why]);
  }
  // the plan named must be one this relay sells, and must be the one bought
  let p = play(playBought());
  assert.equal((await post({ token: 't', product: 'remote.weekly' }, p.e)).code, 'invalid');
  assert.equal(p.calls.filter(c => c.url.includes('androidpublisher')).length, 0, 'a made-up plan never reaches Google');
  p = play(playBought());
  assert.equal((await post({ token: 't', product: 'remote.yearly' }, p.e)).code, 'invalid');
  // past its period: the three day grace still counts, after it no pass
  p = play(playBought({ lineItems: [{ productId: 'remote.monthly', expiryTime: later(-60) }] }));
  assert.equal((await post({ token: 't' }, p.e)).status, 200, 'the three days');
  p = play(playBought({ lineItems: [{ productId: 'remote.monthly', expiryTime: later(-(GRACE_S + 60)) }] }));
  assert.equal((await post({ token: 't' }, p.e)).code, 'expired');
  // Google's own answers
  for (const status of [400, 404]) {
    p = play(new Response('{}', { status }));
    assert.deepEqual([(await post({ token: 't' }, p.e)).status, status], [403, status]);
  }
  for (const status of [401, 403]) {
    p = play(new Response('{}', { status }));
    assert.equal((await post({ token: 't' }, p.e)).status, 501, 'the relay is misconfigured, not the caller');
  }
  p = play(new Response('{}', { status: 500 }));
  assert.equal((await post({ token: 't' }, p.e)).status, 502);
  p = play(new Response('not json', { status: 200 }));
  assert.equal((await post({ token: 't' }, p.e)).code, 'invalid');
  // a token not a string, or too long
  assert.equal((await post({ token: 123 }, play(playBought()).e)).status, 400);
  p = play(playBought());
  assert.equal((await post({ token: 'x'.repeat(4097) }, p.e)).code, 'invalid');
});

test('without a Play service account the relay refuses Google Play passes and asks nobody', async () => {
  const e = Object.assign(env(), { PASS_KEY });
  const calls = upstream();
  assert.equal((await post({ token: 't' }, e)).code, 'not_configured');
  assert.equal(calls.length, 0);
  const bad = Object.assign(env(), { PASS_KEY, PLAY_SERVICE_ACCOUNT: 'not json' });
  assert.equal((await post({ token: 't' }, bad)).code, 'not_configured');
  const wrong = Object.assign(env(), { PASS_KEY, PLAY_SERVICE_ACCOUNT: JSON.stringify({ client_email: 'x@y' }) });
  assert.equal((await post({ token: 't' }, wrong)).code, 'not_configured');
});
