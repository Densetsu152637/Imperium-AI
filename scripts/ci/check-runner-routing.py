#!/usr/bin/env python3
"""An allowlist for `runs-on` in every `.github/workflows/*.y*ml`: no workflow can reach a
self-hosted runner except an owner pull request that the kill switch has not turned off.

Every job's `runs-on` must be exactly one of:

  (a) a hosted label: `ubuntu-latest`, `windows-latest`, `macos-14`, `ubuntu-24.04-arm`, ...
      (`^(ubuntu|windows|macos)-[A-Za-z0-9.-]+$`);
  (b) `${{ matrix.X }}`, where every value of X in the job's matrix (the axis list and every
      `include` entry) is an (a) label;
  (c) `${{ (GUARD && KILL_SWITCH) && L || F }}`, with GUARD the owner-pull-request condition,
      KILL_SWITCH `vars.IMPERIUM_LOCAL_RUNNERS != 'off'`, L a single `fromJSON('["imperium-local"]')`,
      one quoted local label, or `matrix.X` whose values are local or hosted labels, and F a quoted
      (a) label or a `matrix.X` under rule (b). Nothing else: no other `||`, `&&` or function.

The local labels are `imperium-local` and `imperium-local-linux` only (the runners carry no
default labels). Anything else fails, including format(), toJSON, `vars` and `needs` outputs and
lists. Last, `self-hosted` or a local label anywhere else in the parsed workflow (env, outputs,
inputs, an unused matrix axis, `with:` of a reusable workflow) fails.

A job-level `uses:` must name a workflow of this repository (`./...`), whose own file is checked
here too, and a duplicate mapping key anywhere fails the parse.

Run by ci.yml's `workflows` job (needs PyYAML, which the hosted images have); tested by
test-check-runner-routing.sh.

  check-runner-routing.py [workflow-file ...]    (default: .github/workflows/*.y*ml)
"""
import glob
import json
import os
import re
import sys

import yaml

OWNER_PR = ("github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == "
            "github.repository && github.event.pull_request.user.login == 'Densetsu152637'")
KILL_SWITCH = "vars.IMPERIUM_LOCAL_RUNNERS != 'off'"
PREFIX = "${{ (" + OWNER_PR + " && " + KILL_SWITCH + ") && "
SUFFIX = " }}"
HOSTED = re.compile(r"(ubuntu|windows|macos)-[A-Za-z0-9.-]+")
LOCAL_LABELS = ("imperium-local", "imperium-local-linux")
LOCAL_JSON = re.compile(r"fromJSON\('\[\s*\"(?:imperium-local|imperium-local-linux)\"(?:\s*,\s*\"(?:imperium-local|imperium-local-linux)\")*\s*\]'\)")
LOCAL_QUOTED = re.compile(r"'(?:imperium-local|imperium-local-linux)'")
HOSTED_QUOTED = re.compile(r"'((?:ubuntu|windows|macos)-[A-Za-z0-9.-]+)'")
MATRIX_REF = re.compile(r"matrix\.([A-Za-z_][A-Za-z0-9_-]*)")
SELF_HOSTED = re.compile(r"self-hosted|^\s*imperium-local(?:-linux)?\s*$|[\"']\s*imperium-local(?:-linux)?\s*[\"']", re.I)


class UniqueKeyLoader(yaml.SafeLoader):
    """SafeLoader that rejects a duplicate mapping key anywhere (PyYAML would keep the last)."""

    def construct_mapping(self, node, deep=False):
        seen = set()
        for key_node, _ in node.value:
            key = self.construct_object(key_node, deep=True)
            if key in seen:
                raise yaml.constructor.ConstructorError(None, None, f"duplicate key {key!r}", key_node.start_mark)
            seen.add(key)
        return super().construct_mapping(node, deep)


GENERATED_MATRIX = re.compile(r"\$\{\{ fromJSON\(needs\.([A-Za-z_][A-Za-z0-9_-]*)\.outputs\.matrix\) \}\}")
MATRIX_SCRIPT = "scripts/ci/build-matrix.sh"
MATRIX_ROW = re.compile(r'^\s*"([A-Za-z0-9-]+) (\S+) ')

# Set by check(): the workflow's path and its parsed jobs, to resolve a generated matrix.
CONTEXT = {"path": None, "jobs": {}}


def generated_runners(job):
    """The runner labels of a matrix that a sibling job generates with scripts/ci/build-matrix.sh,
    or None unless the matrix is exactly that, the script is this repository's and every row's
    runner is a hosted label and no local label appears anywhere in the script."""
    matrix = (job.get("strategy") or {}).get("matrix")
    m = GENERATED_MATRIX.fullmatch(matrix) if isinstance(matrix, str) else None
    if not m or m.group(1) not in (job.get("needs") if isinstance(job.get("needs"), list) else [job.get("needs")]):
        return None
    maker = CONTEXT["jobs"].get(m.group(1))
    if not isinstance(maker, dict) or MATRIX_SCRIPT not in str(maker.get("steps")):
        return None
    try:
        # .github/workflows/<file> -> the repository root
        root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(CONTEXT["path"]))))
        text = open(os.path.join(root, MATRIX_SCRIPT), encoding="utf-8").read()
    except OSError:
        return None
    if SELF_HOSTED.search(text) or "self-hosted" in text.lower() or "imperium-local" in text:
        return None
    rows = [r.group(2) for r in map(MATRIX_ROW.match, text.splitlines()) if r]
    return rows or None


CHOICE = re.compile(r"\$\{\{ fromJSON\(\((.*)\) && '(\[[^'\]]*\])' \|\| '(\[[^'\]]*\])'\) \}\}")


def literal_choice(value):
    """The labels of an axis written `${{ fromJSON((CONDITION) && '[..]' || '[..]') }}`: both
    branches are literal JSON lists of strings, so the condition only picks between listed labels
    (the union of both lists is what the checker then requires to be hosted). None otherwise."""
    m = CHOICE.fullmatch(value)
    if not m or "${{" in m.group(1) or "}}" in m.group(1):
        return None
    try:
        lists = [json.loads(m.group(2)), json.loads(m.group(3))]
    except ValueError:
        return None
    if not all(isinstance(v, list) for v in lists):
        return None
    return lists[0] + lists[1]


def matrix_values(job, axis):
    """Every value of `axis` in the job's matrix, or None when it is not a plain list of strings."""
    matrix = (job.get("strategy") or {}).get("matrix")
    if axis == "runner" and isinstance(matrix, str):
        return generated_runners(job)
    if not isinstance(matrix, dict):
        return None
    values = []
    axis_values = matrix.get(axis, [])
    if isinstance(axis_values, str):
        axis_values = literal_choice(axis_values)
        if axis_values is not None and not all(isinstance(x, str) for x in axis_values):
            return None
    if axis in matrix and not isinstance(axis_values, list):
        return None
    values.extend(axis_values)
    include = matrix.get("include", []) or []
    if isinstance(include, str):
        include = literal_choice(include)
    if not isinstance(include, list):
        return None
    for entry in include:
        if not isinstance(entry, dict):
            return None
        if axis in entry:
            values.append(entry[axis])
    if not values or not all(isinstance(v, str) for v in values):
        return None
    return values


def hosted_matrix(job, axis):
    values = matrix_values(job, axis)
    return values is not None and all(HOSTED.fullmatch(v) for v in values)


def local_or_hosted_matrix(job, axis):
    values = matrix_values(job, axis)
    return values is not None and all(HOSTED.fullmatch(v) or v in LOCAL_LABELS for v in values)


def classify(job, value):
    """The set of matrix axes holding local labels if `value` is allowed, else None."""
    if not isinstance(value, str):
        return None
    if HOSTED.fullmatch(value):
        return set()
    m = re.fullmatch(r"\$\{\{ matrix\.([A-Za-z_][A-Za-z0-9_-]*) \}\}", value)
    if m:
        return set() if hosted_matrix(job, m.group(1)) else None
    if not (value.startswith(PREFIX) and value.endswith(SUFFIX)):
        return None
    rest = value[len(PREFIX):-len(SUFFIX)]
    if rest.count(" || ") != 1 or "&&" in rest or "${{" in rest:
        return None
    local, fallback = rest.split(" || ")
    axes = set()
    if not (LOCAL_JSON.fullmatch(local) or LOCAL_QUOTED.fullmatch(local)):
        m = MATRIX_REF.fullmatch(local)
        if not (m and local_or_hosted_matrix(job, m.group(1))):
            return None
        axes.add(m.group(1))
    if not HOSTED_QUOTED.fullmatch(fallback):
        m = MATRIX_REF.fullmatch(fallback)
        if not (m and hosted_matrix(job, m.group(1))):
            return None
    return axes


def walk(node, path=()):
    if isinstance(node, dict):
        for k, v in node.items():
            yield from walk(k, path + ("<key>",))
            yield from walk(v, path + (str(k),))
    elif isinstance(node, list):
        for i, v in enumerate(node):
            yield from walk(v, path + (i,))
    elif isinstance(node, str):
        yield path, node


def check(path):
    bad = []
    try:
        doc = yaml.load(open(path, encoding="utf-8"), Loader=UniqueKeyLoader)
    except Exception as e:  # unparsable: GitHub would reject it too, but do not guess
        return [f"{path}: cannot parse: {e}"]
    jobs = (doc or {}).get("jobs") or {}
    CONTEXT.update(path=path, jobs=jobs)
    allowed = set()
    for name, job in jobs.items():
        if isinstance(job, dict) and "uses" in job:
            # A called workflow has its own runs-on, out of sight here: only this repository's.
            if not (isinstance(job["uses"], str) and job["uses"].startswith("./")):
                bad.append(f"{path}: job {name}: uses {job['uses']!r} is not a workflow of this repository (./...)")
            continue
        if not isinstance(job, dict) or "runs-on" not in job:
            continue
        axes = classify(job, job["runs-on"])
        if axes is None:
            bad.append(f"{path}: job {name}: runs-on {job['runs-on']!r} is not a hosted label, a hosted matrix "
                       f"or the guarded `${{{{ (owner-PR guard && kill switch) && local || hosted }}}}` form")
            continue
        allowed.add(("jobs", name, "runs-on"))
        for axis in axes:
            matrix = job["strategy"]["matrix"]
            for i in range(len(matrix.get(axis, []) or [])):
                allowed.add(("jobs", name, "strategy", "matrix", axis, i))
            for i, entry in enumerate(matrix.get("include", []) or []):
                if axis in entry:
                    allowed.add(("jobs", name, "strategy", "matrix", "include", i, axis))
    for where, text in walk(doc):
        if tuple(where) in allowed:
            continue
        if SELF_HOSTED.search(text):
            bad.append(f"{path}: {'.'.join(map(str, where))}: a self-hosted or local runner label outside a "
                       f"guarded runs-on")
    return bad


def main(argv):
    files = argv or sorted(glob.glob(".github/workflows/*.y*ml"))
    bad = [msg for f in files for msg in check(f)]
    if bad:
        print("\n".join(bad), file=sys.stderr)
        return 1
    print(f"ok: every runs-on is hosted or guarded, and no local label appears elsewhere ({len(files)} workflows)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
