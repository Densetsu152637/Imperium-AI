#!/usr/bin/env python3
"""An allowlist for `runs-on` in every `.github/workflows/*.y*ml`: no workflow can reach a
self-hosted runner except an owner pull request that the kill switch has not turned off.

Every job's `runs-on` must be exactly one of:

  (a) a label of the explicit HOSTED_LABELS set (`ubuntu-latest`, `windows-latest`, `macos-14`,
      `ubuntu-24.04-arm`, ...);
  (b) `${{ matrix.X }}`, where every value of X in the job's matrix (the axis list and every
      `include` entry) is an (a) label;
  (d) `${{ fromJSON('{"id":"label",...}')[matrix.X] }}`: a literal JSON object whose every value is
      an (a) label. Generated data (a matrix from a script) can then only name an id, never a runner.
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
import re
import sys

import yaml

OWNER_PR = ("github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == "
            "github.repository && github.event.pull_request.user.login == 'Densetsu152637'")
KILL_SWITCH = "vars.IMPERIUM_LOCAL_RUNNERS != 'off'"
PREFIX = "${{ (" + OWNER_PR + " && " + KILL_SWITCH + ") && "
SUFFIX = " }}"
# The GitHub-hosted labels this repository may use: an explicit set, not a pattern.
HOSTED_LABELS = frozenset({
    "ubuntu-22.04", "ubuntu-24.04", "ubuntu-latest", "ubuntu-22.04-arm", "ubuntu-24.04-arm",
    "windows-latest", "windows-2022", "windows-2025", "windows-11-arm",
    "macos-latest", "macos-13", "macos-14", "macos-15",
})
# A runner chosen by a literal id-to-label map: `fromJSON('{"id":"label",...}')[matrix.X]`.
LABEL_MAP = re.compile(r"\$\{\{ fromJSON\('(\{[^']*\})'\)\[matrix\.([A-Za-z_][A-Za-z0-9_-]*)\] \}\}")
LOCAL_LABELS = ("imperium-local", "imperium-local-linux")
LOCAL_JSON = re.compile(r"fromJSON\('\[\s*\"(?:imperium-local|imperium-local-linux)\"(?:\s*,\s*\"(?:imperium-local|imperium-local-linux)\")*\s*\]'\)")
LOCAL_QUOTED = re.compile(r"'(?:imperium-local|imperium-local-linux)'")
HOSTED_QUOTED = re.compile(r"'([A-Za-z0-9.-]+)'")
MATRIX_REF = re.compile(r"matrix\.([A-Za-z_][A-Za-z0-9_-]*)")
SELF_HOSTED = re.compile(r"self-hosted|^\s*imperium-local(?:-linux)?\s*$|[\"']\s*imperium-local(?:-linux)?\s*[\"']", re.I)


def load_json(text):
    """json.loads that refuses a duplicate object key (the last one would silently win)."""
    def pairs(items):
        keys = [k for k, _ in items]
        if len(keys) != len(set(keys)):
            raise ValueError("duplicate key")
        return dict(items)
    return json.loads(text, object_pairs_hook=pairs)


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


# The one condition ci.yml and presence-e2e.yml use to add macOS legs on main only. Only this exact
# text is accepted: it cannot close its own parenthesis or build a label.
CHOICE_CONDITION = ("github.base_ref == 'main' || github.ref == 'refs/heads/main' || "
                    "startsWith(github.ref, 'refs/tags/') || startsWith(github.ref, 'refs/heads/gh-readonly-queue/main/')")
CHOICE = re.compile(r"\$\{\{ fromJSON\(\((.*?)\) && '(\[[^'\]]*\])' \|\| '(\[[^'\]]*\])'\) \}\}")


def literal_choice(value):
    """The labels of an axis written `${{ fromJSON((CHOICE_CONDITION) && '[..]' || '[..]') }}`: both
    branches are literal JSON lists, so the condition only picks between listed labels (the checker
    requires the union of both lists to be hosted). None otherwise."""
    m = CHOICE.fullmatch(value)
    if not m or m.group(1) != CHOICE_CONDITION:
        return None
    try:
        lists = [load_json(m.group(2)), load_json(m.group(3))]
    except ValueError:
        return None
    if not all(isinstance(v, list) for v in lists):
        return None
    return lists[0] + lists[1]


def matrix_values(job, axis):
    """Every value of `axis` in the job's matrix, or None when it is not a plain list of strings."""
    matrix = (job.get("strategy") or {}).get("matrix")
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
    return values is not None and all(v in HOSTED_LABELS for v in values)


def local_or_hosted_matrix(job, axis):
    values = matrix_values(job, axis)
    return values is not None and all(v in HOSTED_LABELS or v in LOCAL_LABELS for v in values)


def hosted_map(text):
    """Whether `text` is a JSON object whose every value is a hosted label (its keys are free: an
    id the matrix does not know gives null, and a job with no runner fails, it does not run)."""
    try:
        mapping = load_json(text)
    except ValueError:
        return False
    return isinstance(mapping, dict) and bool(mapping) and all(v in HOSTED_LABELS for v in mapping.values())


def classify(job, value):
    """The set of matrix axes holding local labels if `value` is allowed, else None."""
    if not isinstance(value, str):
        return None
    if value in HOSTED_LABELS:
        return set()
    m = LABEL_MAP.fullmatch(value)
    if m:
        return set() if hosted_map(m.group(1)) else None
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
    q = HOSTED_QUOTED.fullmatch(fallback)
    if not (q and q.group(1) in HOSTED_LABELS):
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
