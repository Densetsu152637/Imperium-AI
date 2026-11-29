# Plan: an encrypted, pinned phone link

Revision: 2026-11-29, revision 1 (first draft). Written against `experimental` at `e8c370a0`.
Status: stage 1 in progress (the interim); stages 2 to 4 planned.

[Mobile and remote](../15-mobile-and-remote.md) promises a phone link that is end-to-end
encrypted, with keys exchanged at pairing (Noise `XX` or equivalent). The phone listener that
shipped in phase 11 does not do that. This plan records what it does, the interim that makes it
safe by default, and the staged path to what the design promises.

## What the listener does today

Read from `crates/imperium-core/src/phone.rs`, `phone.html`, `state.rs` (`start_phone`) and
`rpc/access.rs` at `e8c370a0`:

- **Bind.** Off unless `phone.bind` is set. Any address was accepted, `0.0.0.0` included; the
  docs suggested a Tailscale address.
- **Transport.** Plain HTTP (`GET /`, `POST /pair`) and plain WebSocket (`GET /rpc`) through
  axum. No TLS, no Noise, no message authentication.
- **Pairing.** `phone.pair` makes an eight-digit decimal code (about 26.6 bits) valid for five
  minutes, several of which may be live at once. `POST /pair` exchanges a code for a fresh
  32-byte random token, sent back in the JSON reply. There was no limit on wrong tries: at a few
  thousand requests a second, a code could be found within its lifetime with a real chance.
- **Token.** Stored by the daemon as SHA-256 only (`<data>/devices.json`), compared in constant
  time. The phone keeps it in `localStorage` and sends it on every connection, as
  `Authorization: Bearer` or as the `imperium.token.<token>` WebSocket subprotocol. The daemon
  answers with the `imperium.v0` subprotocol and never echoes the token.
- **Scopes.** A paired connection may call only the `read` and `approve` methods listed in
  `phone.rs` (session lists and history, schedules, approvals, projects, pull-request status, the
  pet; answering approvals). Phone management and the `api.*` methods are gated separately (not
  part of this plan).

So whoever can see the traffic between the phone and the computer reads everything the phone is
shown, including session histories, and can take the token from the pairing reply or any
connection and then act as the phone: follow every session and approve whatever is waiting.
On a private overlay network (Tailscale, ZeroTier, WireGuard) the overlay encrypts the path; on a
shared LAN nothing does.

### `session.subscribe`

It returns the session's whole history and starts forwarding later events. Two problems:

1. **Duplicate forwarders (fixed in stage 1).** Each call started another forwarder on the same
   connection, so a client that rereads a history (the CLI's MCP bridge does, once per
   transcript read) received every later event once per read. A paired phone could multiply the
   daemon's outgoing traffic at will. Now a connection follows a session once; subscribing again
   returns the history and starts nothing.
2. **Full history on every call (stage 2b).** A phone that reconnects downloads the whole history
   again. It is the phone's to read (`read` scope), so it is not an exposure beyond the transport
   problem above, but on a mobile link it is slow and, unencrypted, it puts the whole session on
   the wire each time. An optional `after` cursor (history from an index on) fixes it without
   breaking callers.

## Threat model

- **Assets:** session contents (code, tool output, anything an agent read), the approval queue,
  the device token (which grants the phone's scopes), the pairing code.
- **Attackers:** a passive observer of the phone's network path (shared Wi-Fi, a compromised
  router, an ISP for CGNAT addresses); an active one who can also change traffic; a web page in
  the desktop's browser that reaches loopback (DNS rebinding); a stolen or lost phone.
- **Trust boundary:** the phone listener's socket. Everything that crosses it today is cleartext.

## Decision

Stage 1 ships now; the full fix needs a native client and is staged after it.

| Option | Confidentiality and integrity | Works in the browser phone app | Cost |
| --- | --- | --- | --- |
| A. Keep plain HTTP, any bind | none | yes | none (rejected: unsafe default) |
| B. Loopback by default, encrypting proxy (`tailscale serve`, SSH tunnel) in front | the proxy's: with `tailscale serve`, WireGuard plus a publicly trusted HTTPS certificate | yes | config only (**stage 1**) |
| C. Noise in the browser (JavaScript or WebCrypto) | none against an active attacker: the page that does the crypto arrives over the same unauthenticated HTTP and can be replaced; WebCrypto (`crypto.subtle`) is not even available on a plain-HTTP origin other than localhost | partly | a hand-written crypto stack in `phone.html` (rejected) |
| D. TLS from the daemon, self-signed certificate, fingerprint shown at pairing | passive attackers see nothing; active ones only if the user accepts a substituted certificate at first visit (the browser cannot pin, it only remembers an accepted exception) | yes, after a certificate warning | `rcgen` plus a TLS accept loop (`rustls`, `tokio-rustls` and `hyper-util` are already in the lock file) (**stage 2**) |
| E. Noise `XXpsk3` at pairing, `IK` after, static keys pinned (the `snow` crate), in a native app | full, end to end, relay-safe | no: needs the Tauri mobile app | new crate, framing, the app (**stage 3**) |

Reasons: a browser page cannot pin a key or certificate, and any in-page crypto is only as
trustworthy as the channel that delivered the page, so true pinning needs either a trusted
certificate (B with `tailscale serve`, or D with the user's check of the fingerprint) or a native
client (E). B is safe today with no code; D removes the plaintext fallback for users without an
overlay; E is what [15](../15-mobile-and-remote.md#pairing) describes.

Revisit when: the Tauri mobile app starts (bring stage 3 forward); a browser API for pinned
certificates or channel binding becomes usable from page script (reconsider C).

## Stages

Each stage is one pull request against `experimental`.

### Stage 1: loopback only unless allowed, guessing cut short, the truth in the docs (this PR)

- `phone.bind` must be a loopback address (`127.0.0.1`, `::1`, `localhost:<port>`) unless the
  new `phone.allow_lan = true` (`phone::listen_address`). A refused address leaves the daemon
  running without the listener and logs why; `imperium phone pair` says the listener is off.
  With `allow_lan` and a reachable address the daemon logs a warning.
- `imperium phone pair` tells a loopback user to put an encrypting proxy in front
  (`tailscale serve --bg http://127.0.0.1:<port>`), and warns when the listener is reachable
  unencrypted. The phone page shows a warning when it is loaded over plain HTTP from anything but
  the phone itself.
- Pairing: one live code at a time (a new code replaces the old one), valid for two minutes
  instead of five. Five wrong codes in total (`MAX_PAIR_FAILURES`, counted across all sources,
  which is stricter than a per-source count) withdraw it, so a guesser gets at most five tries per
  code issued, odds of 5 in 10^8. Codes are compared in constant time. The withdrawal that
  reaches the limit is logged with the peer address, the `Host` header and `X-Forwarded-For`
  (behind `tailscale serve` the peer is loopback, so the forwarded header, when the proxy sets
  it, is what points at the tailnet device).
- Who can block pairing by spending those five tries (availability only: it never pairs the
  attacker, and the user makes a new code): any device on the tailnet when the listener is behind
  `tailscale serve`; any process on this computer, which can reach loopback; a web page in the
  desktop's browser using DNS rebinding, which the `Host` check below now refuses before its
  tries count; and, with `allow_lan`, anyone on that network.
- `Host` check: `/pair` and `/rpc` answer only to a `Host` that is an IP literal, `localhost` or
  a `*.ts.net` name (what `tailscale serve` forwards), and refuse anything else with 421 before a
  code or token is looked at. That turns away DNS rebinding; a MagicDNS short name without
  `.ts.net` is refused too.
- Warnings are milder for Tailscale addresses (100.64.0.0/10, fd7a:115c:a1e0::/48), where
  WireGuard encrypts the link; the IPv4 range is also carrier-grade NAT, so the note says the
  listener itself still adds nothing.
- `session.subscribe`: one forwarder per session per connection; forwarders stop with the
  connection.
- Docs: [15](../15-mobile-and-remote.md) states that the link is unencrypted and how to protect
  it; the planned Pairing and Connectivity sections are marked as planned.
- Tests (`crates/imperium-core/tests/phone.rs`, unit tests in `phone.rs`): a reachable bind is
  refused by default and accepted with `allow_lan`; guessing over `POST /pair` withdraws the code;
  the bytes the daemon sends on a phone connection (upgrade response and first frames) never
  contain the token; a session subscribed three times delivers an event once; a rebound `Host`
  gets 421 on `/pair` and `/rpc` and spends none of the five tries.

Residual after stage 1: with `allow_lan` on a shared LAN everything is still cleartext (the
user opted in, warned twice). Behind `tailscale serve`, the token still travels as a bearer
credential, but only inside HTTPS.

### Stage 2: TLS from the daemon for network binds

- With `allow_lan`, the listener serves HTTPS and WSS only: a self-signed certificate (ECDSA
  P-256, made with `rcgen`, kept under `<data>/phone-tls/` with the key readable by the user
  only, regenerated on request) and a `tokio-rustls` accept loop feeding axum through
  `hyper-util` with upgrades. Plain HTTP on a network address is then refused outright.
- `phone.pair` returns the certificate's SHA-256 fingerprint (a new optional
  `PhonePairResult.fingerprint`, protocol-visible: root numbers the version at merge), and
  `imperium phone pair` prints it next to the code for the user to compare with the browser's
  certificate details before accepting the warning.
- Open before landing: check on a real iPhone (Safari) and Android phone (Chrome) that a WSS
  connection works after the page's certificate exception is accepted. If Safari refuses it,
  stage 2 documents `tailscale serve` as the only supported path on iOS.
- Tests: a TLS client that pins the fingerprint pairs and connects; a plain-HTTP request to a
  network bind is refused; the token appears nowhere in the captured ciphertext.

### Stage 2b: history once, then deltas

- `SessionSubscribeParams.after: Option<u64>`: the history from that index on (default: all).
  The phone app and the desktop pass the count they hold when they reconnect. Additive and
  protocol-visible: root numbers it.

### Stage 3: Noise for the native phone app

- Daemon static X25519 key in the secret store; the `snow` crate (Apache-2.0 or MIT; check
  `cargo deny` before adding). The pairing QR carries the daemon's public key, its addresses and a
  128-bit random pairing secret.
- Pairing: Noise `XXpsk3` with the pairing secret as the PSK; the daemon stores the phone's
  static public key in `devices.json` in place of a token hash, the phone pins the daemon's.
  Without a camera, the eight-digit code cannot be the PSK (a recorded handshake could be
  brute-forced offline). Nor can pairing run plain `XX` and have both screens show a short
  check derived from the handshake hash: nothing is committed first, so a man in the middle
  tries about 10^6 ephemeral keys offline until one of its two handshakes yields the same
  six digits, and the user's comparison passes. Instead the code goes through a PAKE:
  **CPace** (the CFRG's recommended balanced PAKE) over the eight-digit code, whose output key
  is then the PSK of `XXpsk3`. A PAKE gives an active attacker exactly one online guess per
  run (here, one in 10^8, and a failed run withdraws the code as in stage 1) and a passive one
  nothing to brute-force offline, with no extra step for the user. Commit-then-reveal (as ZRTP
  and Bluetooth numeric comparison do: one side commits to its key before seeing the other's,
  then both compare a short string) would also defeat the search, but it needs the user to
  compare strings on two screens and an extra round trip, and it protects only when the user
  really compares; the PAKE needs only the code the user already types. CPace over
  Ristretto255 needs a vetted crate (for example `pake-cpace`, or SPAKE2 via the RustCrypto
  `spake2` crate if CPace has none acceptable to `cargo deny`); the choice is made when stage 3
  starts.
- Reconnects: Noise `IK`. Transport messages ride in WebSocket binary frames, each at most 65535
  bytes, so larger replies are split. A relay ([15](../15-mobile-and-remote.md#connectivity))
  then forwards ciphertext only.
- Revocation removes the static key; scopes stay as they are.

### Stage 4: retire the bearer token

Once the native app ships, the browser page stays for loopback and stage-2 use only, and tokens
are no longer issued to clients that can do Noise.

## Also noted

- DNS rebinding is handled in stage 1 by the `Host` check. Names other than `*.ts.net`
  (another proxy's name, a MagicDNS short name) are refused; a `phone.allowed_hosts` setting can
  add them if anyone needs one.
- The phone keeps its token in `localStorage`; an injection into the phone page would expose it.
  The page escapes everything it renders.
