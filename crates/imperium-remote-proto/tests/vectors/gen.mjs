// The single source of the published v1 vectors (v1.txt beside this file). It builds every line
// from the layouts in the crate's README alone, with Node's own crypto (OpenSSL: Ed25519, BLAKE2s,
// HKDF-SHA-256, SHA-256), not from the Rust code, so the Rust test that compares the crate's
// output against v1.txt is an independent cross-check. Regenerate only for a deliberate protocol
// change (and bump PROTOCOL_VERSION with it), from the repository root:
//   node crates/imperium-remote-proto/tests/vectors/gen.mjs > crates/imperium-remote-proto/tests/vectors/v1.txt
import crypto from 'node:crypto';

const b = (n, v) => Buffer.alloc(n, v);
const hex = (x) => Buffer.from(x).toString('hex');
const u64 = (n) => { const o = Buffer.alloc(8); o.writeBigUInt64BE(BigInt(n)); return o; };
const u16 = (n) => { const o = Buffer.alloc(2); o.writeUInt16BE(n); return o; };
const cat = (...p) => Buffer.concat(p.map((x) => Buffer.from(x)));

function key(seed) {
  const der = cat(Buffer.from('302e020100300506032b657004220420', 'hex'), seed);
  const priv = crypto.createPrivateKey({ key: der, format: 'der', type: 'pkcs8' });
  const pub = crypto.createPublicKey(priv).export({ format: 'der', type: 'spki' }).subarray(-32);
  return { priv, pub, sign: (m) => crypto.sign(null, m, priv) };
}
const dsig = (k, type, fields) => {
  const msg = cat(Buffer.from(`imperium-relay/v1/${type}`), [0], fields);
  return { msg, sig: k.sign(msg) };
};

const daemon = key(b(32, 0x11));
const phone = key(b(32, 0x22));
const addr = crypto.createHash('blake2s256').update(daemon.pub).digest().subarray(0, 16);
const secret = b(32, 0x33);
const hkdf = (salt, info) => Buffer.from(crypto.hkdfSync('sha256', secret, salt, Buffer.from(info), 32));
const salt = cat(Buffer.from('imperium-remote/v1/pairing'), addr);
const psk = hkdf(salt, 'noise-psk1');
const proof = hkdf(salt, 'relay-pairing-proof');
const proofHash = crypto.createHash('sha256').update(proof).digest();
const pskDirect = hkdf(Buffer.from('imperium-remote/v1/pairing-direct'), 'noise-psk1');
const ver = u16(1);
const prologue = (kind) => cat(Buffer.from('imperium-remote/v1'), ver, addr, [kind]);
const prologueDirect = (kind) => cat(Buffer.from('imperium-remote/v1/direct'), ver, [kind]);

const challenge = b(32, 0x66), nonce = b(32, 0x77), host = Buffer.from('relay.example.test');
const lines = [
  ['daemon_relay_seed', hex(b(32, 0x11))], ['daemon_relay_public', hex(daemon.pub)],
  ['phone_relay_seed', hex(b(32, 0x22))], ['phone_relay_public', hex(phone.pub)],
  ['addr', hex(addr)], ['pairing_secret', hex(secret)], ['psk', hex(psk)],
  ['pairing_proof', hex(proof)], ['pairing_proof_sha256', hex(proofHash)],
  ['psk_direct', hex(pskDirect)],
  ['prologue_pairing', hex(prologue(1))], ['prologue_bound', hex(prologue(2))],
  ['prologue_pairing_direct', hex(prologueDirect(1))], ['prologue_bound_direct', hex(prologueDirect(2))],
  ['relay_host', hex(host)], ['challenge', hex(challenge)], ['nonce', hex(nonce)],
];
const push3 = (name, type, s, enc) => {
  lines.push([`${name}_signed`, hex(s.msg)], [`signature_${type}`, hex(s.sig)], [`${name}_encoding`, hex(enc)]);
};
const chFields = cat(challenge, nonce, [host.length], host, addr);

const reg = dsig(daemon, 'register', chFields);
push3('register', 'register', reg, cat([0x11], daemon.pub, nonce, reg.sig));

const tpFields = cat(addr, proofHash, u64(1_800_000_300), b(16, 0x44));
const tp = dsig(daemon, 'ticket-pairing', tpFields);
const ticketPairing = cat([1], tpFields, tp.sig);
push3('ticket_pairing', 'ticket-pairing', tp, ticketPairing);

const tbFields = cat(addr, phone.pub, u64(1_802_592_000), b(16, 0x55));
const tb = dsig(daemon, 'ticket-bound', tbFields);
const ticketBound = cat([2], tbFields, tb.sig);
push3('ticket_bound', 'ticket-bound', tb, ticketBound);

const cb = dsig(phone, 'connect', chFields);
push3('connect_bound', 'connect', cb, cat([0x12], addr, ticketBound, [2], nonce, cb.sig));
lines.push(['connect_pairing_encoding', hex(cat([0x12], addr, ticketPairing, [1], proof))]);

const rvFields = cat(addr, phone.pub, u64(1_800_000_000));
const rv = dsig(daemon, 'revoke', rvFields);
push3('revoke', 'revoke', rv, cat([0x15], rvFields, rv.sig));

const sealed = Buffer.from([0xaa, 0xbb, 0xcc]);
const puFields = cat(addr, b(16, 0x88), [1], b(16, 0x99), u16(sealed.length), sealed);
const pu = dsig(daemon, 'push', puFields);
push3('push', 'push', pu, cat(puFields, pu.sig));

process.stdout.write(lines.map(([k, v]) => `${k} = ${v}\n`).join(''));
