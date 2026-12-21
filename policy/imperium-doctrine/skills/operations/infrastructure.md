# Infrastructure as code

Role: shared. Lane: core. Load when: changing or applying Terraform, Pulumi, Kubernetes manifests or similar infrastructure definitions.

Apply the [operations shared rules](${CLAUDE_PLUGIN_ROOT}/skills/operations/SKILL.md#shared-rules); secrets follow [environment configuration](${CLAUDE_PLUGIN_ROOT}/skills/environment-configuration/SKILL.md#secret-handling).

- Plan before apply: run the plan or preview (`terraform plan -out`, `pulumi preview`, `kubectl diff`) and keep its output as the evidence for the change. Apply only that saved plan, or re-plan if the code or state changed.
- Destructive-diff gate: when the plan destroys, replaces or recreates a resource, list each one with its data-loss impact and stop for user authority before applying.
- Never apply to a shared environment (staging, production or anything others use) without user authority through root. The [git guard](${CLAUDE_PLUGIN_ROOT}/hooks/README.md#rules) denies subagents (it does not prompt root) `terraform` or `tofu` apply and destroy, `pulumi` up and destroy, `kubectl` apply, delete, replace, create and patch, and `helm` install, upgrade, uninstall and rollback, whatever the target; nothing enforces root's side, so this rule binds root for every tool.
- Never hand-edit state files or resources managed by code; use the tool's import, move or state commands, and record each.
- Grant the least privilege the change needs, and report any widened permission, network exposure or public endpoint.
- Give a cost estimate for new or resized resources (the tool's estimate or a stated calculation), marked as an estimate.
