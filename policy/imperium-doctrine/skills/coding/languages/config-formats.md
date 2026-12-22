# Language guide: YAML, JSON and TOML

Role: shared. Lane: core. Load when: writing or reviewing YAML, JSON or TOML configuration or data files.

## Paradigm

- Declarative data: configuration describes values, not logic. Validate it against a schema at load time, and keep computation in code or a dedicated configuration language. Configuration and secrets wiring also follows skill `doctrine:environment-configuration`.

## Conventions

- YAML: two-space indentation, no tabs; quote strings that could be read as other types (`"no"`, `"on"`, `"1.0"`, `"0755"`, times such as `"12:30"`); anchors and aliases sparingly; one document per file unless the consumer expects streams.
- JSON: no comments or trailing commas (use JSONC or JSON5 only where the consumer supports them); stable key order for diffs; JSON Schema for validation.
- TOML: TOML 1.0; tables for sections, arrays of tables for repeated records; explicit date and time types.
- Format with Prettier (YAML, JSON) or Taplo (TOML); lint YAML with yamllint.

## Safety

- YAML 1.1 parsers convert `yes`, `no`, `on` and `off` to booleans and some numbers to octal or sexagesimal; quote such values or use a YAML 1.2 parser.
- Load untrusted YAML only with safe loaders (`yaml.safe_load` and equivalents), because full loaders can construct arbitrary objects.
- JSON numbers beyond 2^53 lose precision in JavaScript; encode large IDs as strings.
- Never commit secrets in configuration files; reference them from the environment or a secret store.

## Performance

- Prefer streaming parsers (incremental JSON readers, JSON Lines) over loading very large documents whole, because memory stays bounded.
- Prefer JSON Lines over one large JSON array for logs and records, because it streams, appends and splits cheaply.
- Prefer binary or columnar formats (Protocol Buffers, MessagePack, Parquet) over JSON or YAML for large or hot data exchange, because parsing text dominates.
- Prefer parsing configuration once at startup and passing typed values over re-reading files on each use.
- Prefer JSON or TOML over YAML for large machine-generated files, because YAML parsing is slower and more ambiguous.

## Workloads

- CI and deployment manifests: schema validation in CI (for example check-jsonschema with the published schema), and templating tools the project already uses rather than string substitution.

## Tooling

- `yamllint .`
- `prettier --check "**/*.{json,yaml,yml}"`
- `taplo fmt --check` and `taplo lint` (TOML)
- Schema validation: check-jsonschema, ajv-cli, or the consumer's validator
