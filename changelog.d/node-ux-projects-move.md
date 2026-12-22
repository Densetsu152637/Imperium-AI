---
section: Added
---

- A session can be moved to another project, or out of all of them, from its own menu ("Move to
  project…") or the project's ("Move the open session here…"). It takes the new project's folders,
  permissions and limits, and nothing you allowed it before comes along; when the new project allows
  more, the app lists what changes and asks first. A busy session is refused with the reason. New
  daemon method `session.move`, for the user only.
- Rewinding files to a checkpoint is refused in a folder the session no longer works in.
