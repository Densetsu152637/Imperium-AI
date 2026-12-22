# changelog-assemble

`node scripts/changelog-assemble.mjs --version <x.y.z> [--root <repo>] [--dry-run]` merges the node fragments in `changelog.d` into the version's section of `CHANGELOG-<x.y>.md` and deletes the fragments it consumed. Fragment format and the train procedure are in [release](../../skills/operations/release.md#changelog-fragments).

Exit codes: 0 assembled or nothing to assemble; 1 a bad fragment, nothing written, every bad fragment listed; 2 a usage or I/O error.

Tests: `node --test tests/changelog`.
