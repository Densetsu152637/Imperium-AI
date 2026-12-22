---
section: Fixed
---

- Allow rules, skills' file limits and the `glob` and `grep` tools match whole file and folder names:
  `**/test.mjs` finds `test.mjs` in any folder. To match every name that ends the same way, start the
  name with a star: `**/*test.mjs`. If an allow rule relied on such an ending, Imperium now asks.
- Deny rules, ask rules and `--sandbox-exclude` cover everything they covered before. On macOS, deny
  and ask rules for files now ignore case, as on Windows.
