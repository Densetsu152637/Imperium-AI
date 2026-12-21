# Plan tool

`node scripts/plan.mjs <command> --plan <dir> [--json]` keeps a plan as data: `plan.json` plus one `nodes/<id-slug>.json` per node. Commands: `init`, `add`, `set`, `dep`, `merge`, `split`, `move-to-issue`, `gate`, `show`, `list`, `ready`, `oversplit` (proposes, changes nothing), `check`, `render` (Markdown, Mermaid, DOT), `import-md`. Writes take a lock, stage temp files and rename, all or nothing; exit 1 on an error or failed check, 2 on usage. Guide: [plan tool](../../guides/plan-tool.md). Library: `scripts/plan/`. Tests: `node --test tests/plan`.
