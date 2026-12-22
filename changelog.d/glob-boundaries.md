---
section: Fixed
---

- File patterns match whole folder and file names. `**/test.mjs` finds `test.mjs` in any folder, and
  `src/**` in a deny or ask rule covers folders called `src`. This applies to the `glob` and `grep`
  tools, to allow, ask and deny rules for files and folders, to skills' file limits and to
  `--sandbox-exclude`.
- **Check your own deny and ask rules, and `--sandbox-exclude` patterns.** A name on its own or after
  `**/` covers exactly that name: `.env` and `**/.env` cover `.env`, not `prod.env`. To cover every
  name that ends the same way, start it with a star: `*.env` or `**/*.env`. The built-in list of
  secret files covers the same files as before.
