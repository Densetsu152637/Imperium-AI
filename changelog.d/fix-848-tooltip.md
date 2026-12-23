---
section: Fixed
---

- A tooltip no longer takes a click meant for what it covers: in the session list the tooltip of one
  row could stay over the next row and swallow its click. A tooltip still stays while the pointer is
  over it, closes on a press anywhere, and only one shows at a time (#848).
- A tooltip under the pointer is no longer replaced by the tooltip of the control it covers.
