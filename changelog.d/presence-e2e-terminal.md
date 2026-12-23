---
section: Fixed
---

- The Linux end-to-end check opens a terminal in the app as a user starts it, and tries a mod frame and a Preview page against it. Under WebDriver the app turns terminals off, so the check could not pass there.
