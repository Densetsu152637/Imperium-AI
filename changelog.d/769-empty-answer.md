---
section: Fixed
---

- A model answer with neither text nor a tool call no longer makes the session unusable: it is asked for once more, a second empty answer is reported in a notice, and stored sessions that hold one work again (#769).
