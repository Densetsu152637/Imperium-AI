---
description: Reload the newest installed Doctrine (workflow, skills index, persona) into this session after a plugin update
---

Refresh Doctrine in this session.

Run this command with the Bash tool and read its whole output:

```bash
node "${CLAUDE_PLUGIN_ROOT}/scripts/refresh.mjs" "${CLAUDE_SESSION_ID}"
```

If `${CLAUDE_SESSION_ID}` arrives as literal text, run the command without that argument.

Treat the output as the Doctrine now loaded: it supersedes every earlier Doctrine workflow, skills index and persona text in this conversation. Follow its notes: intake is reset, so read the delegation default before editing; until a restart, load Doctrine skills by reading the `SKILL.md` paths it names rather than through the Skill tool. Then tell the user the version you refreshed to, and that hooks and agent definitions change only after a restart. If the output says nothing was loaded (no install found, or the loader failed), tell the user that and suggest restarting the session.
