#!/usr/bin/env python3
"""Fails when a workflow can reach a self-hosted runner outside the owner-PR guard.

Two rules, over every `.github/workflows/*.y*ml`:

1. A `runs-on` that mentions `self-hosted` or `imperium-local` must have exactly this shape, on one
   line: `${{ (GUARD && KILL_SWITCH) && <labels> || <fallback> }}`, where GUARD is the owner-PR
   condition (a pull request from this repository by its owner), KILL_SWITCH is
   `vars.IMPERIUM_LOCAL_RUNNERS != 'off'`, `<labels>` holds the local labels, and `<fallback>` is a
   quoted hosted label without local words, or `matrix.os`.
2. Those words appear nowhere else in a workflow file outside comments: not in a matrix, env,
   outputs or fromJSON, and not in another `runs-on`.

Run by ci.yml's `workflows` job; tested by test-check-runner-routing.sh.

  check-runner-routing.py [workflow-file ...]    (default: .github/workflows/*.y*ml)
"""
import glob
import re
import sys

OWNER_PR = ("github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == "
            "github.repository && github.event.pull_request.user.login == 'Densetsu152637'")
KILL_SWITCH = "vars.IMPERIUM_LOCAL_RUNNERS != 'off'"
LOCAL = re.compile(r"self-hosted|imperium-local")
# Outside runs-on, `imperium-local` is also a crate and a path, so only the words as a runner label
# count there: `self-hosted`, or the label as a quoted string or list item.
LABEL = re.compile(r"self-hosted|[\"'\[,]\s*imperium-local(?:-[a-z]+)*\s*[\"',\]]")
PREFIX = "${{ (" + OWNER_PR + " && " + KILL_SWITCH + ") && "
SUFFIX = " }}"


def runs_on_blocks(lines):
    """(first line index, last line index, text) of each `runs-on:` value, with continuation lines."""
    for i, line in enumerate(lines):
        m = re.match(r"^(\s*)runs-on:(.*)$", line)
        if not m:
            continue
        indent, text = len(m.group(1)), m.group(2).strip()
        j = i + 1
        while j < len(lines) and (not lines[j].strip() or len(lines[j]) - len(lines[j].lstrip()) > indent):
            text += " " + lines[j].strip()
            j += 1
        yield i, j - 1, text.strip()


def shape_ok(text):
    if not (text.startswith(PREFIX) and text.endswith(SUFFIX)):
        return False
    rest = text[len(PREFIX):-len(SUFFIX)]
    labels, sep, fallback = rest.rpartition(" || ")
    if not sep or not labels:
        return False
    hosted_literal = re.fullmatch(r"'[^']*'", fallback) and not LOCAL.search(fallback)
    return bool(hosted_literal or fallback == "matrix.os")


def check(path):
    bad = []
    lines = open(path, encoding="utf-8").read().split("\n")
    covered = set()
    for first, last, text in runs_on_blocks(lines):
        covered.update(range(first, last + 1))
        if LOCAL.search(text) and not shape_ok(text):
            bad.append(f"{path}:{first + 1}: a runs-on that can reach a self-hosted runner is not exactly "
                       f"`${{{{ (owner-PR guard && kill switch) && labels || 'hosted' | matrix.os }}}}`")
    for i, line in enumerate(lines):
        if i in covered:
            continue
        code = re.sub(r"(^|\s)#.*$", "", line)
        if LABEL.search(code):
            bad.append(f"{path}:{i + 1}: a self-hosted label outside a guarded runs-on (matrix, env, "
                       f"outputs or fromJSON)")
    return bad


def main(argv):
    files = argv or sorted(glob.glob(".github/workflows/*.y*ml"))
    bad = [msg for f in files for msg in check(f)]
    if bad:
        print("\n".join(bad), file=sys.stderr)
        return 1
    print(f"ok: self-hosted labels appear only in guarded runs-on lines ({len(files)} workflows)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
