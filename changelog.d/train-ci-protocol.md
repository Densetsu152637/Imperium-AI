---
section: Changed
---

- A pull request into a release train that changes Rust code or the generated protocol types also
  runs the tests of the `imperium-protocol` crate on Linux and fails when the checked-in types differ,
  so stale generated types are caught on the pull request that caused them.
