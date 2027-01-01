// A subscription, checked once and turned into a pass the relay can check on every connect without asking anybody and without keeping
// anything: Apple's StoreKit signed transaction (JWS) or Google Play's purchase token in, checked with Apple's signature or the Play
// Developer API, and a short HMAC of its own out. docs/hub/protocol.md, "Subscription".
import { X509Certificate } from 'node:crypto';
import { b64u, unb64, hash, answer, utf8, readJson, googleToken } from './util.js';

/** What is trusted. Apple Root CA - G3 (https://www.apple.com/certificateauthority/), by its SHA-256. The tests add a root of their own to
 * this set, which nothing outside the process can do. */
export const ROOTS = new Set(['63:34:3A:BF:B8:9A:6A:03:EB:B5:7E:9B:3F:5F:A7:BE:7C:4F:5C:75:6F:30:17:B3:A8:C4:88:C3:65:3E:91:79']);
// Apple's marker extensions, as the certificates carry their names: 1.2.840.113635.100.6.11.1 (a receipt's signer) and .6.2.1 (its issuer)
const LEAF_MARK = '060a2a864886f76364060b01';
const ISSUER_MARK = '060a2a864886f76364060201';
export const PRODUCTS = new Set(['remote.monthly', 'remote.yearly']);
export const GRACE_S = 3 * 24 * 3600;
/** A sandbox subscription renews by the day: its pass lasts no longer. */
export const SANDBOX_S = 24 * 3600;
export const MIN_PASS_KEY = 32;
const MAX_BODY = 16_384;

const json = part => JSON.parse(new TextDecoder().decode(unb64(part)));

/** The transaction Apple signed, or null when any link of the chain or the signature does not hold. */
export async function openTransaction(jws) {
  try {
    const [head, body, signature, extra] = jws.split('.');
    const { alg, x5c } = json(head);
    if (extra !== undefined || alg !== 'ES256' || x5c.length !== 3) return null;
    const [leaf, issuer, root] = x5c.map(c => new X509Certificate(Uint8Array.from(atob(c), x => x.charCodeAt(0))));
    const transaction = json(body);
    if (!ROOTS.has(root.fingerprint256) || !issuer.ca || !issuer.verify(root.publicKey) || !leaf.verify(issuer.publicKey)) return null;
    const marked = (cert, mark) => cert.raw.toString('hex').includes(mark);
    if (!marked(leaf, LEAF_MARK) || !marked(issuer, ISSUER_MARK)) return null;
    // as of the signing: a certificate that ran out since does not unsign what it signed
    const at = Number(transaction.signedDate) || Date.now();
    if (![leaf, issuer, root].every(c => Date.parse(c.validFrom) <= at && at <= Date.parse(c.validTo))) return null;
    const key = await crypto.subtle.importKey('spki', leaf.publicKey.export({ type: 'spki', format: 'der' }), { name: 'ECDSA', namedCurve: 'P-256' }, false, ['verify']);
    const signed = await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, unb64(signature), utf8(head + '.' + body));
    return signed ? transaction : null;
  } catch {
    return null;
  }
}

const hmacKey = env => crypto.subtle.importKey('raw', utf8(env.PASS_KEY), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign', 'verify']);
export const usable = env => typeof env.PASS_KEY === 'string' && env.PASS_KEY.length >= MIN_PASS_KEY;

export async function makePass(env, claims) {
  const body = b64u(utf8(JSON.stringify(claims)));
  return body + '.' + b64u(await crypto.subtle.sign('HMAC', await hmacKey(env), utf8(body)));
}

/** The claims of a pass of this relay that has not run out, else null. */
export async function openPass(env, pass) {
  try {
    const [body, mac] = pass.split('.');
    if (!usable(env) || !(await crypto.subtle.verify('HMAC', await hmacKey(env), unb64(mac), utf8(body)))) return null;
    const claims = json(body);
    return claims.e > Date.now() / 1000 ? claims : null;
  } catch {
    return null;
  }
}

const PLAY_LIVE = new Set(['SUBSCRIPTION_STATE_ACTIVE', 'SUBSCRIPTION_STATE_IN_GRACE_PERIOD', 'SUBSCRIPTION_STATE_CANCELED']);
const PLAY_API = 'https://androidpublisher.googleapis.com/androidpublisher/v3/applications';
export const PLAY_SCOPE = 'https://www.googleapis.com/auth/androidpublisher';

/** A Google Play subscription: the purchase token is checked with the Play Developer API, never trusted as sent. */
async function playPass(env, v) {
  if (typeof env.PLAY_SERVICE_ACCOUNT !== 'string' || !env.PLAY_SERVICE_ACCOUNT) return answer(501, 'not_configured');
  if (v.product !== undefined && (typeof v.product !== 'string' || !PRODUCTS.has(v.product))) return answer(403, 'invalid');
  if (v.token.length > 4096) return answer(403, 'invalid');
  let account;
  try {
    account = JSON.parse(env.PLAY_SERVICE_ACCOUNT);
  } catch {
    return answer(501, 'not_configured');
  }
  let bearer;
  try {
    bearer = await googleToken(account, PLAY_SCOPE, 'play');
  } catch {
    return answer(501, 'not_configured');
  }
  const pkg = env.PLAY_PACKAGE || env.TOPIC;
  const url = `${PLAY_API}/${encodeURIComponent(pkg)}/purchases/subscriptionsv2/tokens/${encodeURIComponent(v.token)}`;
  const r = await fetch(url, { headers: { authorization: 'Bearer ' + bearer } });
  // the relay's own service account cannot read purchases (or is not allowed to): not the caller's fault, and not a token's
  if (r.status === 401 || r.status === 403) return answer(501, 'not_configured');
  if (r.status === 400 || r.status === 404) return answer(403, 'invalid');
  if (!r.ok) return answer(502, 'upstream');
  const purchase = await r.json().catch(() => null);
  if (!purchase || typeof purchase !== 'object' || !Array.isArray(purchase.lineItems)) return answer(403, 'invalid');
  const items = purchase.lineItems.filter(li => li && PRODUCTS.has(li.productId) && (v.product === undefined || li.productId === v.product));
  let expires = 0;
  for (const item of items) {
    const at = typeof item.expiryTime === 'string' ? Date.parse(item.expiryTime) : NaN;
    if (Number.isFinite(at)) expires = Math.max(expires, at);
  }
  if (!expires) return answer(403, 'invalid');
  const now = Math.floor(Date.now() / 1000);
  const sandbox = purchase.testPurchase !== undefined;
  const until = Math.floor(expires / 1000) + GRACE_S;
  if (until <= now) return answer(402, 'expired');
  if (!PLAY_LIVE.has(purchase.subscriptionState)) return answer(403, 'invalid');
  const claims = { s: await hash('play:' + v.token), e: sandbox ? Math.min(until, now + SANDBOX_S) : until };
  if (sandbox) claims.t = 1;
  return Response.json({ pass: await makePass(env, claims), expires: claims.e });
}

async function applePass(env, jws) {
  const t = await openTransaction(jws);
  if (!t || t.bundleId !== env.TOPIC || !PRODUCTS.has(t.productId) || !['Production', 'Sandbox'].includes(t.environment)
    || typeof t.originalTransactionId !== 'string' || typeof t.expiresDate !== 'number' || t.revocationDate !== undefined) return answer(403, 'invalid');
  const now = Math.floor(Date.now() / 1000);
  const sandbox = t.environment === 'Sandbox';
  const until = Math.floor(t.expiresDate / 1000) + GRACE_S;
  if (until <= now) return answer(402, 'expired');
  const claims = { s: await hash(t.originalTransactionId), e: sandbox ? Math.min(until, now + SANDBOX_S) : until };
  if (sandbox) claims.t = 1;
  return Response.json({ pass: await makePass(env, claims), expires: claims.e });
}

export async function pass(req, env) {
  if (!usable(env)) return answer(501, 'not_configured');
  if (!(await env.PER_IP.limit({ key: 'pass:' + (req.headers.get('cf-connecting-ip') || '?') })).success) return answer(429, 'slow_down');
  const v = await readJson(req, MAX_BODY);
  if (typeof v?.jws === 'string') return applePass(env, v.jws);
  if (typeof v?.token === 'string') return playPass(env, v);
  return answer(400, 'bad_request');
}
