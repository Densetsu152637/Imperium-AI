# 15 — Mobile app and remote sessions

A phone app lets users follow and drive sessions running on their own computers. The computer
does all the work; the phone is a client of its daemon, like the desktop app.

**Implemented (phase 11, first stage):** with `phone.bind` set (for example `127.0.0.1:7681`),
the daemon serves phones on a second listener, separate from the local desktop listener: the
phone web app at `/` (a mobile page that pairs, then shows approvals with Approve and Decline,
live schedule and auto-fix activity, and running sessions), `POST /pair`, and a WebSocket at
`/rpc`. `imperium phone pair` (`phone.pair`) shows a one-time eight-digit code that expires
after two minutes and replaces any earlier one; the phone exchanges it for a random device
token, of which only the SHA-256 is stored in `<data>/devices.json` with the device's name and
scopes. Five wrong codes in total, from anywhere, withdraw the code, so it cannot be guessed by
trying them all; a new one comes from `imperium phone pair`. Anyone who can reach `/pair` can
spend those five tries and so stop a pairing in progress: any device on the tailnet (behind
`tailscale serve`), any process on this computer, and a web page using DNS rebinding, except that
the `Host` check below turns such a page away before its tries count. That costs availability only (the user makes a new code); it
never pairs the attacker. `/pair` and `/rpc` answer only to a `Host` that is an IP address,
`localhost` or a `*.ts.net` name, so a page that rebinds its own domain to the listener gets
error 421. Paired connections are limited to their scopes (`read`: listing sessions,
schedules, approvals, and projects, following sessions, the pet; `approve`: answering approvals
and patting the pet); anything else is refused with error `-32005`. `imperium phone devices`
and `imperium phone revoke <id>` list and unpair phones; a revoked token cannot reconnect.
`phone.pair`, `phone.devices` and `phone.revoke`, and `config.set` of a `phone.…` setting, are
answered only to a process of the user's own on the local socket (the `imperium` command run
from the user's own terminal; never an agent's command, a hook, an MCP server, a loopback TCP
client, a client forwarded over SSH, a paired phone, or anyone on a server), with `-32005`
otherwise: a pairing code is a way into the machine. Pairing therefore needs a local session
on the computer itself: `imperium --remote <host> phone pair` over SSH is refused. A connection
that subscribes to a session again gets its history again but no second stream of its events.

**The phone link is not encrypted yet.** The listener speaks plain HTTP and WebSocket: the
pairing code, the device token (in the `/pair` reply and in every WebSocket upgrade) and
everything the phone is shown cross the network as they are, so anyone who can see that traffic
can read it, and with the token act as the phone (list sessions, follow them, answer approvals).
So `phone.bind` accepts only a loopback address (`127.0.0.1`, `::1`, `localhost`) unless
`phone.allow_lan = true`; a refused address leaves the daemon running without the listener and
says why in its log. Reach a loopback listener from the phone through something that encrypts,
such as `tailscale serve --bg http://127.0.0.1:7681` (HTTPS with a certificate the phone trusts,
on your tailnet only) or an SSH tunnel. `phone.allow_lan` serves the network directly, with
nothing added by the listener; `imperium phone pair` and the phone page warn when it is reachable
that way. The staged fix (TLS from the daemon, then a PAKE-authenticated Noise channel for the
native app) is in the [phone transport plan](plans/phone-transport.md).

Not yet: everything under [Pairing](#pairing) and [Connectivity](#connectivity) below (QR
pairing, key exchange, end-to-end encryption, mDNS, the relay), push notifications, the Tauri
mobile app, replying to sessions from the phone, and per-device scope editing.

## Scope

- List paired computers, their projects, and sessions; see live status and telemetry.
- Read and reply to sessions, start new sessions from a project, stop or steer agents.
- Approve or deny queued permission requests from [project agents](14-projects-and-automation.md#project-agent).
- Receive notifications: session finished, approval needed, schedule failed, budget reached.
- View artefacts (files, diffs, images, audio). Not in scope: running models on the phone, or
  editing large codebases on the phone. The desktop's Files and Terminal panels are not offered to
  a phone: a paired phone cannot read a session's folders through `files.*` or use a terminal
  ([plan](plans/terminal-file-panes.md), decision D8).

## Pairing

Planned, not implemented: today's pairing is the code-for-token exchange above. Pairing is per
computer:

1. In the desktop app, *Settings → Devices → Pair phone* shows a QR code containing the
   computer's public key, a one-time pairing secret, and reachable addresses.
2. The phone scans it, generates its own key pair, and completes a mutually authenticated key
   exchange (Noise `XX` pattern or equivalent).
3. The computer stores the phone's public key; the phone stores the computer's. Either side
   can revoke the pairing. Each paired device gets scoped permissions (read-only, interact,
   approve).

## Connectivity

Planned, not implemented (today only the encryption a private overlay or proxy adds protects the
link): all traffic is end-to-end encrypted between the phone and the daemon, whatever the path.

| Path                    | When                                            | Notes                                  |
| ----------------------- | ----------------------------------------------- | -------------------------------------- |
| Direct (LAN)            | Same network                                    | Discovered via mDNS                    |
| Private overlay network | Tailscale, ZeroTier, WireGuard already in use   | Recommended for away-from-home use     |
| Relay                   | Neither of the above                            | Self-hostable relay forwards encrypted frames only; it cannot read them. A hosted relay is a later, optional decision |

The daemon's remote listener is off until the first phone is paired and only accepts paired
keys. (Today it is off until `phone.bind` is set, and accepts paired device tokens.)

## Notifications

Push notifications need a relay to Apple/Google push services; payloads carry only an opaque ID,
and the phone fetches details over the encrypted channel. Without push, the app shows
notifications while open or via periodic background fetch where the OS allows.

## Technology

- **Tauri 2 mobile** (iOS and Android) reusing the React UI packages and the generated protocol
  types, with a phone-specific layout. React Native is the fallback if Tauri mobile proves
  insufficient (see [decisions](13-decisions.md)).
- Distribution: Android via GitHub Releases (APK) and Google Play; iOS via TestFlight, then the
  App Store. Both stores need developer accounts and signing keys held as CI secrets.
