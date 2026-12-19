// node side of the e2e layer (the page has its own copy in web/app.js): NaCl secretbox, nonce = dir(1) | salt(15) | counter(8)
import { createRequire } from 'node:module'; import path from 'node:path'; import { fileURLToPath } from 'node:url';
const require = createRequire(import.meta.url);
const nacl = require(path.join(path.dirname(fileURLToPath(import.meta.url)), '../../crates/master-agent/web/nacl.js'));
export function keyOf(url) { const k = new URLSearchParams(new URL(url).hash.slice(1)).get('k'); return k ? new Uint8Array(Buffer.from(k.replace(/-/g, '+').replace(/_/g, '/'), 'base64')) : null; }
export function sealer(key) {
  const salt = crypto.getRandomValues(new Uint8Array(15)); let c = 0;
  return {
    seal(t) { const n = new Uint8Array(24); n[0] = 2; n.set(salt, 1); new DataView(n.buffer).setUint32(20, c++); const ct = nacl.secretbox(new TextEncoder().encode(t), n, key); const o = new Uint8Array(24 + ct.length); o.set(n); o.set(ct, 24); return Buffer.from(o).toString('base64'); },
    open(s) { const b = Buffer.from(s, 'base64'); const p = nacl.secretbox.open(new Uint8Array(b.subarray(24)), new Uint8Array(b.subarray(0, 24)), key); if (!p) throw new Error('bad key'); return new TextDecoder().decode(p); },
  };
}
