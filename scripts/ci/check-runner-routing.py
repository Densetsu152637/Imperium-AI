#!/usr/bin/env python3
"""Fails when a `runs-on` that can resolve to a self-hosted runner lacks the owner-PR guard.

A `runs-on` that mentions `self-hosted` or `imperium-local` must contain, exactly, the owner-PR
prefix (a pull request from this repository by its owner) and the kill switch
(`vars.IMPERIUM_LOCAL_RUNNERS != 'off'`), so no fork, bot, push, train or merge group can reach a
local runner. Run by ci.yml's `workflows` job; tested by test-check-runner-routing.sh.

  check-runner-routing.py [workflow-file ...]    (default: .github/workflows/*.yml)
"""
import glob
import re
import sys

OWNER_PR = ("github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == "
            "github.repository && github.event.pull_request.user.login == 'Densetsu152637'")
KILL_SWITCH = "vars.IMPERIUM_LOCAL_RUNNERS != 'off'"
LOCAL = re.compile(r"self-hosted|imperium-local")


def runs_on_blocks(lines):
    """(line number, text) of each `runs-on:` value, including a value continued on later lines."""
    for i, line in enumerate(lines):
        m = re.match(r"^(\s*)runs-on:(.*)$", line)
        if not m:
            continue
        indent, text = len(m.group(1)), m.group(2)
        j = i + 1
        while j < len(lines) and (not lines[j].strip() or len(lines[j]) - len(lines[j].lstrip()) > indent):
            text += " " + lines[j].strip()
            j += 1
        yield i + 1, text


def check(path):
    bad = []
    lines = open(path, encoding="utf-8").read().split("\n")
    for number, text in runs_on_blocks(lines):
        if not LOCAL.search(text):
            continue
        # The guard must be a conjunct of the whole condition: `(OWNER_PR && KILL_SWITCH) && local || ...`.
        guard = "(" + OWNER_PR + " && " + KILL_SWITCH + ")"
        if guard not in text or text.index(guard) > text.index("self-hosted" if "self-hosted" in text else "imperium-local"):
            bad.append(f"{path}:{number}: a runs-on that can resolve to a self-hosted runner lacks the exact "
                       f"owner-PR guard and kill switch")
    return bad


def main(argv):
    files = argv or sorted(glob.glob(".github/workflows/*.yml"))
    bad = [msg for f in files for msg in check(f)]
    if bad:
        print("\n".join(bad), file=sys.stderr)
        print("Use: runs-on: ${{ (<owner-PR guard> && vars.IMPERIUM_LOCAL_RUNNERS != 'off') && "
              "fromJSON('[\"self-hosted\",...]') || '<hosted label>' }}", file=sys.stderr)
        return 1
    print(f"ok: every self-hosted runs-on carries the owner-PR guard ({len(files)} workflows)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
