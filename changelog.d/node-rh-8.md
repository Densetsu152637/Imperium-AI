---
section: Added
---

- Ratio profiles can use the typed tool built-ins (`tools.read_file`, `tools.run_command`, `tools.web_search`, `tools.mcp_call`, `tools.plugins` and the others, except `tools.browser_screenshot`), `eval.run_tests`, and in `context.*` pins and stored artefacts with their chunks. Each one is decided as the tool it stands for. An extension a profile installs asks you every time, in every permission mode, is refused where nobody attends, and stays withheld until you approve it in the desktop app. An evaluation runs `eval.run_tests` only in its throwaway sandbox.
- `read_only_tools` of an MCP server in your own configuration (`[mcp.servers.<name>]`) names its tools that only read: a Ratio profile can stop a call to one at once, and call it from a frame with fewer tools. It skips no question, and the same field in a project's file is ignored.
