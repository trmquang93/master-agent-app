import test from 'node:test';
import assert from 'node:assert/strict';
import { env } from './fakes.mjs';
import { chain } from './certs.mjs';
import worker from '../src/worker.js';
import { ROOTS, GRACE_S, SANDBOX_S, openPass } from '../src/pass.js';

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
