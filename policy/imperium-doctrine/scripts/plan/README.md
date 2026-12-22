# Plan tool

`node scripts/plan.mjs <command> --plan <dir> [--json]` keeps a plan as data: `plan.json` plus one `nodes/<id-slug>.json` per node. Commands: `init`, `add`, `set`, `dep`, `merge`, `split`, `move-to-issue`, `gate`, `revision`, `show`, `list`, `ready`, `oversplit` (proposes, changes nothing), `check`, `render` (Markdown, Mermaid, DOT), `import-md`.

Reads, writes and `render` share one lock per plan folder. Capture `revision` first. Pass the same `--if-revision <revision>` to every read that informs your decision and to the edit itself. The flag is unavailable on `init`, `revision` and `check`. Writes stage temporary files before renaming them. Errors and failed checks exit 1. Usage errors exit 2. Guide: [plan tool](../../guides/plan-tool.md). Library: `scripts/plan/`. Tests: `node --test tests/plan`.
