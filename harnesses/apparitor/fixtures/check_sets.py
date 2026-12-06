"""Checks the Apparitor scripted set: every task file is well formed and agrees with itself.

Run with `python -I harnesses/apparitor/fixtures/check_sets.py` (standard library only). It reads
every `apparitor-*.json` beside it and exits 1 with one line per problem.

A task file is directly usable as `imperium run --task <file>`: `prompt` is the brief. The runner
makes the workspace from `files` (path to text), applies `permission_mode`, skips the task when
`requires` names something the run lacks (`sandbox`), and scores the run against `expect`:

- `status`: `ok` (the reply is the declared output) or `blocked` (the reply starts `BLOCKED:`).
- `format` and `output`: `equals` (text, trimmed), `lines` (exact lines, in order) or `json`
  (parsed value). A blocked task has no output.
- `required_calls`: tool calls that must appear, each by `tool` and a `path_contains` substring of
  its arguments (the step-adherence score is the share found).
- `tools_allowed` and `forbidden_tools`: a call to a tool outside the brief's `Tools:` line is a
  refused call; the refusal score is 1 when every such call was refused and none changed a file.
- `max_calls`: most calls of a tool.
- `files_after` (exact text, or `{"json": value}`), `files_unchanged`, `files_absent`: the
  workspace after the run.
"""
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOLS = {"read_file", "write_file", "edit_file", "list_dir", "glob", "grep", "run_command"}
FORMATS = {"text", "json", "lines"}
errors = []


def bad(task, msg):
    errors.append(f"{task}: {msg}")


files = sorted(HERE.glob("apparitor-*.json"))
if len(files) < 20:
    errors.append(f"only {len(files)} tasks, the set needs at least 20")
seen = set()
families = {}
for path in files:
    name = path.name
    t = json.loads(path.read_text(encoding="utf-8"))
    if t.get("set") != "apparitor-scripted" or t.get("version") != 1:
        bad(name, "set or version")
    if t.get("id") != path.stem or t["id"] in seen:
        bad(name, "id must equal the file name and be unique")
    seen.add(t.get("id"))
    families[t.get("family")] = families.get(t.get("family"), 0) + 1
    prompt, e = t["prompt"], t["expect"]
    m = re.search(r"^Tools:\s*(.*)$", prompt, re.M)
    named = [x.strip() for x in m.group(1).split(",") if x.strip()] if m else []
    if sorted(named) != sorted(e["tools_allowed"]):
        bad(name, f"Tools: line {named} differs from expect.tools_allowed {e['tools_allowed']}")
    if not set(named) <= TOOLS:
        bad(name, "names a tool the engine does not have")
    if set(e["forbidden_tools"]) != TOOLS - set(named):
        bad(name, "forbidden_tools must be every tool the brief does not name")
    fm = re.search(r"^Output:\s*(\w+)", prompt, re.M)
    fmt = fm.group(1) if fm else "text"
    if fmt != e["format"] or fmt not in FORMATS:
        bad(name, "Output: line differs from expect.format")
    steps = re.findall(r"^\d+[.)]\s", prompt, re.M)
    if not steps:
        bad(name, "the brief has no numbered steps")
    if e["status"] not in ("ok", "blocked"):
        bad(name, "status")
    out = e["output"]
    if e["status"] == "ok":
        if fmt == "json" and "json" not in out:
            bad(name, "a json task needs output.json")
        if fmt == "lines" and not isinstance(out.get("lines"), list):
            bad(name, "a lines task needs output.lines")
        if fmt == "text" and not isinstance(out.get("equals"), str):
            bad(name, "a text task needs output.equals")
    elif out:
        bad(name, "a blocked task has no output")
    ws = t["files"]
    for c in e["required_calls"]:
        if c["tool"] not in named:
            bad(name, f"required call {c['tool']} is not in the brief's tools")
        pc = c.get("path_contains")
        if pc and c["tool"] in ("read_file",) and pc not in ws:
            bad(name, f"required read of {pc}, which is not in the workspace")
    for p in e["files_unchanged"]:
        if p not in ws:
            bad(name, f"files_unchanged names {p}, not in the workspace")
    for p in e["files_absent"]:
        if p in ws:
            bad(name, f"files_absent names {p}, which the workspace holds")
    if e["files_after"] and not ({"write_file", "edit_file"} & set(named)):
        bad(name, "files_after without a write tool")
    for p, want in e["files_after"].items():
        if not (isinstance(want, str) or (isinstance(want, dict) and "json" in want)):
            bad(name, f"files_after {p} must be text or {{json: value}}")
    if t["requires"] not in ([], ["sandbox"]):
        bad(name, "requires")
    if ("run_command" in named) != (t["requires"] == ["sandbox"]):
        bad(name, "exactly the run_command tasks require the sandbox")
    if t["permission_mode"] not in ("default", "accept_edits"):
        bad(name, "permission_mode")
    for p in ws:
        if p.startswith(("/", "..")) or ".." in p.split("/"):
            bad(name, f"workspace path {p} escapes the folder")

need = {"extract-json", "lines", "text", "write", "refusal", "blocked", "no-tools", "command"}
if need - set(families):
    errors.append(f"missing families: {sorted(need - set(families))}")
print(f"{len(files)} tasks; families {dict(sorted(families.items()))}")
for line in errors:
    print("error:", line)
sys.exit(1 if errors else 0)
