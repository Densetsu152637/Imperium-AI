# Skill corpus fixtures

Fixtures for the Claude skill conformance tests (`tests/skill_conformance.rs`).

- `doctrine/` holds the skills of the Imperium Doctrine plugin, copied unchanged from its
  repository (MIT, see `doctrine/LICENSE`), with its plugin manifest.
- `synthetic/feature-kit/` holds skills written for this repository that use the front matter
  fields and the bundled-file layout of public Claude skills: block-scalar descriptions, list and
  inline `allowed-tools`, nested `metadata`, fields Imperium does not act on, scripts, references,
  deeply nested helper scripts and a binary asset.

Public skills whose licence does not allow redistribution are not copied here; the
`skill-corpus-network` CI job runs the same checks over a fresh checkout of the public skills
repository.
