---
section: Added
---

- A subagent can owe a structured report: started with a report schema, it delivers its result with
  `submit_report`, and the engine checks the value against the schema. An invalid report goes back to
  the subagent with what is wrong, a limited number of times; the task then fails with `SchemaMismatch`.
