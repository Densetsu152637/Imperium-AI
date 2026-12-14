#!/usr/bin/env python3
"""Which Rust packages a pull request affects, as GitHub Actions step outputs.

A changed path inside a workspace package marks it changed; every package that depends on it
(normal, dev or build edges, transitively) is affected too. Anything the script cannot place
runs everything: a change to Cargo.lock, a Cargo.toml at the root, the toolchain, .github/,
scripts/, the protocol crate or any path outside a package that is not known to be Rust-free.

Only pull requests are narrowed. Any other EVENT_NAME (push to experimental, main or train/**,
merge_group, manual) runs everything. Any error also runs everything.

Outputs: rust_affected, rust_scope (full|affected), rust_packages (space-separated crate names,
empty for full), and one flag per specialised job.

  affected.py                      reads EVENT_NAME, DIFF_BASE, runs git and cargo metadata
  affected.py --metadata M --changed C   test mode: M is `cargo metadata --no-deps` JSON, C lists paths
"""
import json
import os
import subprocess
import sys

FULL_FILES = {"Cargo.lock", "Cargo.toml", "rust-toolchain.toml", "rust-toolchain", "clippy.toml",
              "rustfmt.toml", ".rustfmt.toml", "deny.toml"}
FULL_PREFIXES = (".github/", "scripts/", ".cargo/", "crates/imperium-protocol/",
                 "packages/protocol/src/generated/")
# Paths no Rust build or test reads. docs/ counts only for Markdown (other docs files are inputs).
RUST_FREE_PREFIXES = ("apps/desktop/src/", "apps/desktop/e2e/", "apps/desktop/test/",
                      "apps/desktop/public/", "packages/", "pnpm-lock.yaml", "package.json",
                      "pnpm-workspace.yaml")
# Each specialised job and the packages it exercises.
JOBS = {
    "rust_script_worker": {"imperium-script", "imperium-script-worker"},
    "rust_limits": {"imperium-limits", "imperium-sandbox"},
    "rust_confine": {"imperium-tools"},
    "rust_sandbox": {"imperium-sandbox"},
    "rust_dbus": {"imperium-core", "imperium-limits"},
}


def rust_free(path):
    if path.startswith("docs/") and path.endswith(".md"):
        return True
    return path.startswith(RUST_FREE_PREFIXES)


def classify(packages, changed):
    """packages: cargo metadata `packages`; returns (scope, affected-name-set, reason)."""
    dirs = {}
    for p in packages:
        d = os.path.dirname(p["manifest_path"].replace("\\", "/"))
        dirs[p["name"]] = d
    root = os.path.commonpath(list(dirs.values())) if dirs else ""
    # Workspace root = the directory holding the root Cargo.toml: parent of crates/ and apps/.
    root = root.rsplit("/crates", 1)[0] if "/crates" in root else root
    rel = {n: os.path.relpath(d, root).replace("\\", "/") for n, d in dirs.items()}
    names = set(dirs)
    hit = set()
    for path in changed:
        if path in FULL_FILES or path.startswith(FULL_PREFIXES):
            return "full", set(), f"{path} is a global input"
        owner = max((n for n in names if path.startswith(rel[n] + "/")), key=lambda n: len(rel[n]), default=None)
        if owner:
            hit.add(owner)
        elif not rust_free(path):
            return "full", set(), f"{path} is outside every package and not known to be Rust-free"
    reverse = {n: set() for n in names}
    for p in packages:
        for dep in p.get("dependencies", []):
            if dep["name"] in names and dep["name"] != p["name"]:
                reverse[dep["name"]].add(p["name"])
    affected, todo = set(hit), list(hit)
    while todo:
        for r in reverse[todo.pop()]:
            if r not in affected:
                affected.add(r)
                todo.append(r)
    return "affected", affected, f"{len(hit)} changed packages, {len(affected)} with dependents"


def outputs(scope, affected):
    out = {"rust_scope": scope}
    if scope == "full":
        out.update(rust_affected="true", rust_packages="")
        out.update({k: "true" for k in JOBS})
    else:
        out.update(rust_affected="true" if affected else "false", rust_packages=" ".join(sorted(affected)))
        out.update({k: "true" if v & affected else "false" for k, v in JOBS.items()})
    return out


def main(argv):
    event = os.environ.get("EVENT_NAME", "")
    meta = changed = None
    if "--metadata" in argv:
        meta = json.load(open(argv[argv.index("--metadata") + 1]))
        changed = open(argv[argv.index("--changed") + 1]).read().split("\n")
        changed = [c for c in changed if c]
        event = "pull_request"
    try:
        if not os.path.exists("Cargo.toml") and meta is None:
            res = ("full", set(), "no Cargo.toml")
            out = {k: "false" for k in ("rust_affected", *JOBS)}
            out.update(rust_scope="full", rust_packages="")
        else:
            if event != "pull_request":
                raise RuntimeError(f"event {event or 'none'} runs everything")
            if meta is None:
                base = os.environ.get("DIFF_BASE", "")
                if not base or set(base) == {"0"}:
                    raise RuntimeError("no base commit")
                if subprocess.run(["git", "cat-file", "-e", base + "^{commit}"], capture_output=True).returncode:
                    subprocess.run(["git", "fetch", "-q", "--no-tags", "--depth=1", "origin", base], check=True)
                changed = subprocess.run(["git", "diff", "--name-only", "--no-renames", base, "HEAD"],
                                         check=True, capture_output=True, text=True).stdout.split("\n")
                changed = [c for c in changed if c]
                env = dict(os.environ, RUSTUP_TOOLCHAIN=os.environ.get("RUSTUP_TOOLCHAIN", "stable"))
                meta = json.loads(subprocess.run(["cargo", "metadata", "--no-deps", "--format-version", "1"],
                                                 check=True, capture_output=True, text=True, env=env).stdout)
            if not changed:
                raise RuntimeError("empty diff")
            res = classify(meta["packages"], changed)
            out = outputs(res[0], res[1])
    except Exception as e:  # fail open: run everything
        res = ("full", set(), f"fail open: {e}")
        out = outputs("full", set())
    text = "".join(f"{k}={v}\n" for k, v in out.items())
    sink = os.environ.get("GITHUB_OUTPUT")
    if sink:
        open(sink, "a").write(text)
    else:
        sys.stdout.write(text)
    msg = f"Rust scope: {res[0]} ({res[2]}); packages: {out['rust_packages'] or ('all' if out['rust_scope'] == 'full' else 'none')}"
    print(msg, file=sys.stderr)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        open(os.environ["GITHUB_STEP_SUMMARY"], "a").write(msg + "\n")


main(sys.argv[1:])
