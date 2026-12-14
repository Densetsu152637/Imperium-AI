# imperium-remote-proto

The wire protocol of the remote relay, and the end-to-end Noise channel between a phone and its
computer's daemon. It has no app dependency: the daemon, the phone app, the hosted relay and a
self-hosted relay all link it. `imperium-relay-fake` beside it is an in-process relay for tests.

Status (relay-R0): the types, checks and channel exist and are tested. Nothing in the daemon or
the phone app uses them yet; the daemon link, pairing changes and the relay service are later
stages (R1 to R4 of the remote relay plan). The phone transport (PT/3) reuses the Noise channel
on the LAN and overlay paths.

## Keys

| Key | Type | Purpose |
| --- | --- | --- |
| Daemon and phone Noise static | X25519 (`NoiseKeypair`) | End-to-end identity |
| Daemon and phone relay key | Ed25519 (`RelaySigningKey`) | Registration, connect, tickets, revocation, push |
| Pairing secret | 32 random bytes (`PairingSecret`) | QR code only; HKDF input, never a key |

Relay keys and Noise keys are separate types, so a relay identity is never an end-to-end
identity. Private keys, the pairing secret, the PSK and the proof are zeroized on drop and print
as `<redacted>`; public keys print a six-byte fingerprint. Errors carry no key or message bytes.

- **Address.** `addr = BLAKE2s-256(daemon relay public key)[..16]`.
- **Key derivation.** HKDF-SHA-256, `ikm = pairing secret`,
  `salt = "imperium-remote/v1/pairing" || addr`; `psk = HKDF(info = "noise-psk1")` and
  `proof = HKDF(info = "relay-pairing-proof")`, 32 bytes each.

## Signatures

Every Ed25519 signature covers `"imperium-relay/v1/<type>" || 0x00 || fields`, verified with the
strict rules (`verify_strict`, weak public keys refused). `<type>` and its fields:

| Type | Fields |
| --- | --- |
| `register` | `relay_challenge (32) \|\| daemon_nonce (32) \|\| host_len (1) \|\| host \|\| addr (16)` |
| `connect` | `relay_challenge (32) \|\| phone_nonce (32) \|\| host_len (1) \|\| host \|\| addr (16)` |
| `ticket-pairing` | `addr (16) \|\| SHA-256(proof) (32) \|\| not_after (u64) \|\| ticket_id (16)` |
| `ticket-bound` | `addr (16) \|\| phone relay public key (32) \|\| not_after (u64) \|\| ticket_id (16)` |
| `revoke` | `addr (16) \|\| phone relay public key (32) \|\| issued_at (u64)` |
| `push` | `addr (16) \|\| push_handle (16) \|\| kind (1) \|\| opaque_id (16) \|\| sealed_len (u16) \|\| sealed` |

All integers are big-endian; times are Unix seconds. The host is 1 to 253 bytes of printable
ASCII (it may carry a port).

## Link messages

Each WebSocket binary message is one link message of at most 65 542 bytes. The first byte tells
a frame (kinds 1 to 6) from a control message (tags `0x10` and up). Account authentication
happens in the WebSocket upgrade, outside this crate.

**Frames:** `kind (1) || peer_id (u32) || len (u16) || body (len)`; the body is at most 65 535
bytes and `len` must match the bytes that follow exactly.

| Kind | Name | Body |
| --- | --- | --- |
| 1 | `open` | peer kind: 1 pairing, 2 bound (relay to daemon) |
| 2 | `data` | one Noise message, not empty |
| 3 | `close` | `code (u16)`, plus `reconnect_after_ms (u32)` for code 2 |
| 4 | `credit` | `bytes (u32)`, 1 to 1 MiB |
| 5 | `ping` | empty |
| 6 | `push` | a push request (peer id 0): its signed fields, then the signature (64) |

Close codes: 0 normal, 1 error, 2 reconnect, 3 fair use, 4 subscription ended, 5 revoked,
6 integrity, 7 timeout. Peer id 0 addresses the link itself.

**Control messages:**

| Tag | Name | Body |
| --- | --- | --- |
| `0x10` | challenge | `relay_challenge (32)` |
| `0x11` | register | `daemon relay public key (32) \|\| daemon_nonce (32) \|\| signature (64)` |
| `0x12` | connect | `addr (16) \|\| ticket (137) \|\| auth` |
| `0x13` | accepted | empty |
| `0x14` | refused | empty; the relay then closes the link and never says why |
| `0x15` | revoke | the `revoke` fields, then the signature (64) |

A ticket is `kind (1: pairing, 2: bound) || fields || signature (64)`. `auth` is
`1 || proof (32)` for a pairing ticket or `2 || phone_nonce (32) || signature (64)` (type
`connect`, by the phone's relay key) for a bound ticket.

**Ticket checks** (`Ticket::verify`, `Connect::verify`): the ticket names the address the
relay looked up, its signature verifies under the registered daemon key and its own type, it
has not expired, and its `not_after` is no more than its kind's lifetime (5 minutes pairing,
30 days bound) plus 5 minutes of clock skew away. The pairing proof is compared with the
ticket's hash in constant time. Single use of pairing tickets, revocation and the account rule
are relay state, not part of the crate.

## Noise channel

- Pairing: `Noise_IKpsk1_25519_ChaChaPoly_BLAKE2s` with the derived PSK. The PSK is mixed in at
  the end of message 1, so the daemon rejects a message 1 made without it before it keeps state
  or answers. Bound: `Noise_IK_25519_ChaChaPoly_BLAKE2s`.
- Prologue: `"imperium-remote/v1" || protocol_version (u16, now 1) || addr (16) || peer kind (1)`.
- Handshake payloads must be empty; nothing is acted on before the handshake completes.
  `Responder::read` returns the initiator's static key for the daemon to check before
  `Responder::accept` sends message 2.
- Transport: each application message (at most 4 MiB) is split into chunks whose plaintext is
  `flag (1: 0x01 more, 0x00 last) || up to 65 518 bytes`, one Noise transport message each, one
  `data` frame each. Noise's implicit nonces make a flipped, dropped, reordered or replayed
  message fail; the first failure poisons the `Channel`, and the caller closes the peer.

## Limits

`limits.rs` holds every limit: frame body 65 535, Noise message 65 535, reassembled message
4 MiB, sealed push 256, relay host 253, credit grant 1 MiB, handshake timeout 10 s, idle
timeout 120 s.

## Tests and vectors

- `cargo test -p imperium-remote-proto -p imperium-relay-fake`: round trips of every frame,
  control message and ticket; size limits; cross-type signature refusal; ticket expiry and
  lifetime caps; both handshakes; wrong PSK, wrong key, mismatched prologue, tampered handshake
  and transport messages; property tests that no decoder panics on random or mutated input; and
  pairing, bound, refusal and tampering scenarios through the fake relay.
- `tests/vectors/v1.txt` publishes vectors for the address, both HKDF outputs, both prologues,
  one signature of every type and both ticket encodings, from fixed inputs. Another
  implementation must reproduce every line.
- `fuzz/` holds a `cargo fuzz` target over every decoder (`cargo +nightly fuzz run decode`).
