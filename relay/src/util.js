export const utf8 = s => new TextEncoder().encode(s);
export const b64 = b => btoa(String.fromCharCode(...new Uint8Array(b)));
export const b64u = b => b64(b).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
export const unb64 = s => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0));
export const hash = async s => b64u(await crypto.subtle.digest('SHA-256', utf8(s)));
export const answer = (status, code, extra) => Response.json(code ? { code, ...extra } : {}, { status });

/** The request's JSON object, or null: too big, not announced, not JSON. */
export async function readJson(req, max) {
  const length = Number(req.headers.get('content-length'));
  if (!(length > 0 && length <= max)) return null;
  try {
    const v = JSON.parse(await req.text());
    return v && typeof v === 'object' ? v : null;
  } catch {
    return null;
  }
}

// ---- Google service accounts (OAuth2 JWT bearer) -------------------------------------------------------------------
// Access tokens live in this isolate's memory only, keyed by the credential that signed them so another account (a test's) never reuses one.
const tokens = new Map();
const now = () => Math.floor(Date.now() / 1000);
const pkcs8 = pem => unb64(pem.replace(/-----[^-]+-----|\s/g, ''));

/** A JWT signed with `pem` (PKCS#8). `algorithm` and `sign` are the WebCrypto import and sign parameters. */
export async function jwt(pem, header, claims, algorithm, sign = algorithm) {
  const key = await crypto.subtle.importKey('pkcs8', pkcs8(pem), algorithm, false, ['sign']);
  const signed = b64u(utf8(JSON.stringify(header))) + '.' + b64u(utf8(JSON.stringify(claims)));
  return signed + '.' + b64u(await crypto.subtle.sign(sign, key, utf8(signed)));
}

/** Kept in the isolate's memory only: Apple refuses a provider token renewed too often, Google's lasts an hour. */
export async function cached(name, seconds, make) {
  const hit = tokens.get(name);
  if (hit && hit.until > now()) return hit.value;
  const value = await make();
  tokens.set(name, { value, until: now() + seconds });
  return value;
}

/** A Google access token for `scope`, from the service account's JSON. */
export async function googleToken(account, scope, name = 'google') {
  if (!account || typeof account.private_key !== 'string' || typeof account.client_email !== 'string' || typeof account.token_uri !== 'string') {
    throw new Error('google account');
  }
  const key = 'google:' + name + ':' + await hash(account.private_key);
  return cached(key, 3000, async () => {
    const iat = now();
    const assertion = await jwt(
      account.private_key,
      { alg: 'RS256', typ: 'JWT' },
      { iss: account.client_email, scope, aud: account.token_uri, iat, exp: iat + 3600 },
      { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' });
    const r = await fetch(account.token_uri, {
      method: 'POST',
      headers: { 'content-type': 'application/x-www-form-urlencoded' },
      body: new URLSearchParams({ grant_type: 'urn:ietf:params:oauth:grant-type:jwt-bearer', assertion }).toString(),
    });
    const token = r.ok && (await r.json()).access_token;
    if (!token) throw new Error('google auth');
    return token;
  });
}
