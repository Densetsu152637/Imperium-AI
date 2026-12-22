# Language guide: Terraform and OpenTofu (HCL)

Role: shared. Lane: core. Load when: writing or reviewing Terraform or OpenTofu configuration.

## Paradigm

- Declarative infrastructure as code: resources describe desired state; modules compose reusable units with explicit inputs and outputs. Applying changes also follows skill `doctrine:operations`.

## Conventions

- Standard layout: `main.tf`, `variables.tf`, `outputs.tf`, `versions.tf` (with `required_version` and `required_providers` version constraints), and a committed `.terraform.lock.hcl`.
- `snake_case` names; descriptions and types on every variable and output; `validation` blocks for inputs with constraints.
- Remote state with locking; one state per environment and component to limit blast radius.
- `for_each` over `count` for collections of named resources, because addresses then stay stable when items are removed; `moved` blocks for refactors instead of destroy and recreate.
- Pin module sources to versions or commits.

## Safety

- Mark secrets `sensitive = true`, and remember they are still stored in state; protect state access and encryption.
- Review every plan before apply; watch for `-/+` replacements of stateful resources and use `lifecycle { prevent_destroy = true }` on critical ones.
- `-target` and manual state edits (`terraform state rm`, `import`) are for recovery, recorded and reviewed.
- Least-privilege provider credentials; no credentials in code.

## Performance

- Prefer splitting large configurations into smaller states, because plan and refresh time grow with resource count.
- Prefer few data-source and remote-state lookups, read once and passed down as variables, over per-resource lookups, because Terraform does not cache them between resources.
- Prefer adjusting `-parallelism` only after measuring provider rate limits, because higher values can trigger throttling.
- Prefer module structure that keeps the dependency graph shallow, because Terraform parallelises independent resources.

## Workloads

- Multi-environment: shared modules with per-environment variable files or stacks; promotion of the same module version through environments.

## Tooling

- `terraform fmt -check -recursive` (or `tofu fmt`)
- `terraform validate`
- TFLint with the provider rulesets
- Security scanning: Checkov or Trivy (which includes the former tfsec checks)
- Tests: `terraform test`, or Terratest for integration tests
