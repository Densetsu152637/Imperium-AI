---
section: Added
---

- Permission prompts offer Claude Code's answers: save a rule for each command that needed approval (at most five, and only for a short list of known programs and subcommands such as `git status`, `cargo test` or `npm run`; any other command keeps asking), allow file edits in the working folder for the session, allow and switch to auto mode, or deny with a comment the agent reads. A plain No to the main agent now stops its turn. Only file edits in the working folder and model cards keep a session allowance: commands, web fetches, MCP tools, media tools, pull requests, browser tools and memory saves no longer have one. A web fetch is not offered a rule for every site. Saved allow rules that name `source`, `eval`, `parallel`, `poetry run`, `bundle exec`, `conda run`, `nix run` and the like are no longer applied, as those for `sudo` or `npx` already were not, and a call that must ask every time offers this call or no (PP/4).
