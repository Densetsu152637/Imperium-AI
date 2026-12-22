# Owner overrides O6 evidence

Run the offline reporter from the repository root with an explicit synthetic input file. This command is unverified.

```sh
node scripts/evidence/owner-overrides.mjs scripts/evidence/fixtures/owner-overrides.json
```

Use the fixture as the input contract. Record one row per Edit or Write attempt and classify its outcome as applied, denied, or failed. Use redacted paths that preserve their suffixes. The report counts root attempts against non-documentation paths and separately counts applied edits.

Use the dispatch repository key consistently across worktrees. Supply one interval per continuous writer activation, with a stable writer ID across resumes and integer timestamps on one clock. Endpoints use the half-open convention, so a stop at the same time as another start is sequential. The report counts overlapping interval pairs for distinct writers in the same repository. Include implementers, testers, and local fixers. Missing activation boundaries need to be resolved when preparing the input.

The fixture is designed to yield two root code edit attempts, one applied root code edit, and one overlapping same-repository writer pair. Actual transcript counts remain unverified. O6 still needs an authorized recent transcript review and actual counts in the PR.
