# Writing

Role: shared. Lane: core. Load when: the deliverable is documentation, a specification or a report rather than code.

[Documentation alignment](${CLAUDE_PLUGIN_ROOT}/skills/coding/SKILL.md#documentation-alignment) still applies when the text describes an implementation; this file adds the rules for the writing itself.

- Name the audience and the task they will do with the text before writing; include what that task needs and leave out the rest.
- Keep one source of truth per fact: link to the owning document, generated reference or code instead of restating it, and update the owner rather than a copy.
- Run every command, code sample and configuration example you include against the current revision, or mark it unverified; copy output from the actual run.
- Check every link and anchor in the changed text with the project's link checker where one exists, else by opening each target.
- For specifications, state requirements as checkable statements, separate requirements from rationale and open questions, and give each open question an owner.
- For reports, lead with the answer, give each claim its evidence locator, and keep confirmed results apart from assumptions and work not done.
