---
name: manual-only
description: Deploy the site. Only when the user asks for it by name.
disable-model-invocation: true
user-invocable: true
argument-hint: "[environment]"
model: sonnet
context: fork
agent: Explore
hooks:
  PreToolUse:
    - matcher: Bash
      hooks:
        - type: command
          command: echo check
---

Deploy to $ARGUMENTS.
