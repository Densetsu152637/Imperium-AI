---
section: Added
---

- The redaction pass that sharing a session will use, with a dry-run report. It replaces every secret the daemon can reach (as written, URL-encoded or in base64), credentials in URLs and `Authorization` headers, this computer's folders, personal names and saved memories, and never adds or drops an event or message. Nothing uses it yet: `session.export` is still verbatim.
