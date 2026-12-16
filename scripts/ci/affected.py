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
  affected.py --check-readers      fails when a source read across a package boundary is not covered
                                   by EXTRA_READERS or ALWAYS_RUN (run by test-affected.sh)

On a pull request CI runs this file from the base commit (never the change's own copy), so a change
cannot alter how it is classified; when the base has no copy yet, CI runs everything.
"""
import fnmatch
import json
import os
import re
import subprocess
import sys

FULL_FILES = {"Cargo.lock", "Cargo.toml", "rust-toolchain.toml", "rust-toolchain", "clippy.toml",
              "rustfmt.toml", ".rustfmt.toml", "deny.toml"}
FULL_PREFIXES = (".github/", "scripts/", ".cargo/", ".config/", "crates/imperium-protocol/",
                 "packages/protocol/src/generated/")
# Paths no Rust build or test reads. docs/ counts only for Markdown (other docs files are inputs).
RUST_FREE_PREFIXES = ("apps/desktop/src/", "apps/desktop/e2e/", "apps/desktop/test/",
                      "apps/desktop/public/", "packages/", "pnpm-lock.yaml", "package.json",
                      "pnpm-workspace.yaml")
# Tests and build scripts that read files outside their own package: a changed path (a prefix, or a
# glob whose `*` stays within one directory level) also affects these packages. The path may sit
# in another package (the owner is affected as well) or in a Rust-free area.
EXTRA_READERS = {
    "apps/desktop/src-tauri/src/runtime_call.rs": {"imperium-core"},
    "apps/desktop/src/settings/userOnlySettings.ts": {"imperium-core", "imperium-desktop"},
    "apps/desktop/src/": {"imperium-desktop"},
    "docs/*.md": {"imperium-core"},
    "crates/imperium-extensions/tests/fixtures/": {"imperium-cli"},
    "crates/imperium-workflow/tests/fixtures/": {"imperium-cli", "imperium-core"},
    "crates/imperium-policy/src/settings.rs": {"imperium-desktop"},
    "harnesses/": {"imperium-core", "imperium-cli", "imperium-engine", "harness-driver"},
}
# Packages whose tests scan the whole workspace (spawn points, manifests, `cargo metadata`): they
# run whenever any package is affected.
ALWAYS_RUN = {"imperium-tools", "imperium-github-fake", "imperium-cloud-fake"}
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


def extra_readers(path):
    out = set()
    for key, readers in EXTRA_READERS.items():
        if "*" in key:
            if fnmatch.fnmatch(path, key) and path.count("/") == key.count("/"):
                out |= readers
        elif path == key or (key.endswith("/") and path.startswith(key)):
            out |= readers
    return out


def classify(packages, changed):
    """packages: cargo metadata `packages`; returns (scope, affected, reason, direct): `affected`
    is what to test, `direct` the same without the always-run packages (it drives the jobs)."""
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
            return "full", set(), f"{path} is a global input", set()
        readers = extra_readers(path) & names
        hit |= readers
        owner = max((n for n in names if path.startswith(rel[n] + "/")), key=lambda n: len(rel[n]), default=None)
        if owner:
            hit.add(owner)
        elif not rust_free(path):
            if not readers:
                return "full", set(), f"{path} is outside every package and not known to be Rust-free", set()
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
    direct = set(affected)
    if affected:
        affected |= ALWAYS_RUN & names
    return "affected", affected, f"{len(hit)} changed packages, {len(affected)} with dependents", direct


def outputs(scope, affected, direct=None):
    direct = affected if direct is None else direct
    out = {"rust_scope": scope}
    if scope == "full":
        out.update(rust_affected="true", rust_packages="")
        out.update({k: "true" for k in JOBS})
    else:
        out.update(rust_affected="true" if affected else "false", rust_packages=" ".join(sorted(affected)))
        out.update({k: "true" if v & direct else "false" for k, v in JOBS.items()})
    return out


def workspace_packages():
    """name -> directory (relative, forward slashes) of every package, found from the manifests."""
    found = {}
    for base in ("crates", "apps", "harnesses"):
        for dirpath, dirnames, filenames in os.walk(base):
            dirnames[:] = [d for d in dirnames if d not in ("target", "node_modules", ".git")]
            if "Cargo.toml" in filenames:
                text = open(os.path.join(dirpath, "Cargo.toml"), encoding="utf-8").read()
                m = re.search(r'^\[package\][^\[]*?^name\s*=\s*"([^"]+)"', text, re.M | re.S)
                if m:
                    found[m.group(1)] = dirpath.replace("\\", "/")
    return found


def source_reads(pkg_dir):
    """(file, line, target) for each `..` path a package's Rust source reads through include_str!,
    include_bytes! or CARGO_MANIFEST_DIR, resolved against the repository root. A bare `..` join
    or a `current_dir(CARGO_MANIFEST_DIR)` yields the parent directory itself."""
    for dirpath, dirnames, filenames in os.walk(pkg_dir):
        dirnames[:] = [d for d in dirnames if d not in ("target", "node_modules", ".git")]
        for name in filenames:
            if not name.endswith(".rs"):
                continue
            path = os.path.join(dirpath, name).replace("\\", "/")
            lines = open(path, encoding="utf-8", errors="replace").read().split("\n")
            for i, line in enumerate(lines):
                if not re.search(r"include_(str|bytes)!|CARGO_MANIFEST_DIR", line):
                    continue
                context = " ".join(part.strip() for part in lines[i:i + 4])
                for m in re.finditer(r'include_(?:str|bytes)!\(\s*"([^"]+)"', line):
                    target = os.path.normpath(os.path.join(os.path.dirname(path), m.group(1))).replace("\\", "/")
                    yield path, i + 1, target
                if "CARGO_MANIFEST_DIR" in line:
                    for lit in re.findall(r'\.join\("(\.\.[^"]*)"\)', context):
                        yield path, i + 1, os.path.normpath(os.path.join(pkg_dir, lit)).replace("\\", "/")
                    if re.search(r"current_dir\(\s*env!\(\"CARGO_MANIFEST_DIR", line):
                        yield path, i + 1, os.path.dirname(pkg_dir)


def check_readers():
    """Exit 1 listing every cross-package source read that no rule covers."""
    pkgs = workspace_packages()
    bad = []
    for name, pkg_dir in sorted(pkgs.items()):
        for path, line, target in source_reads(pkg_dir):
            if target == pkg_dir or target.startswith(pkg_dir + "/"):
                continue
            if name in ALWAYS_RUN or target in FULL_FILES or (target + "/").startswith(FULL_PREFIXES):
                continue
            in_package = any(target == d or target.startswith(d + "/") for d in pkgs.values())
            holds_package = any(d.startswith(target + "/") for d in pkgs.values())
            if not in_package and not holds_package and not (rust_free(target) or rust_free(target + "/x.md")
                                                             or rust_free(target + "/x")):
                continue  # a change there runs everything
            if any(name in r and (target == k.rstrip("/") or target.startswith(k.rstrip("/") + "/")
                                  or k.rstrip("/").startswith(target + "/") or fnmatch.fnmatch(target, k)
                                  or fnmatch.fnmatch(target + "/x.md", k))
                   for k, r in EXTRA_READERS.items()):
                continue
            bad.append(f"{path}:{line} reads {target}, which neither {name} nor EXTRA_READERS/ALWAYS_RUN covers")
    if bad:
        print("\n".join(bad), file=sys.stderr)
        print("Add the path to EXTRA_READERS (or the package to ALWAYS_RUN) in scripts/ci/affected.py.",
              file=sys.stderr)
        sys.exit(1)
    print(f"ok: every cross-package read is covered ({len(pkgs)} packages)")


def main(argv):
    if "--check-readers" in argv:
        return check_readers()
    event = os.environ.get("EVENT_NAME", "")
    meta = changed = None
    if "--metadata" in argv:
        meta = json.load(open(argv[argv.index("--metadata") + 1]))
        changed = open(argv[argv.index("--changed") + 1]).read().split("\n")
        changed = [c for c in changed if c]
        event = "pull_request"
    try:
        if not os.path.exists("Cargo.toml") and meta is None:
            res = ("full", set(), "no Cargo.toml", set())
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
            out = outputs(res[0], res[1], res[3])
    except Exception as e:  # fail open: run everything
        res = ("full", set(), f"fail open: {e}", set())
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


if __name__ == "__main__":
    main(sys.argv[1:])
