---
section: Added
---

- The phone app pairs with your computers from a pairing link or typed details, answers their
  requests, follows sessions read-only and shows schedule, auto-fix and pull request activity, with
  a switcher between computers. The connection and its key stay in the app's native part: the device
  token is kept in the Android Keystore or the iOS Keychain and never reaches the page. A computer
  whose certificate changed must be paired again, and a revoked phone deletes its token (PH/5).
- `imperium phone revoke` also ends the phone's open connections; until now a connected phone kept its
  access until its connection dropped (PH/5).
