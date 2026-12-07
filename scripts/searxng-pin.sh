#!/usr/bin/env bash
# Maintainer script for bumping the SearXNG pin of the managed local search instance
# (runtimes/searxng.env and everything generated from it). Run from a clone of this repository.
#
#   searxng-pin.sh pin <commit> [--security]   check the commit, then regenerate every pinned file
#   searxng-pin.sh check <commit> [--security] only the ancestry and age checks
#   searxng-pin.sh ancestry <commit>           only the ancestry check (CI runs it when the pin changes)
#   searxng-pin.sh engines <src> <outdir>      write engines.txt and engines-refused.txt from an unpacked tree
#   searxng-pin.sh uv <version>                print the UV_SHA256_<target> lines for a uv release
#   searxng-pin.sh review <old> <new> [<src>]  print the review section for the pin pull request
#
# What `pin` does:
#   1. Ancestry: the commit must be an ancestor of upstream `master` as it is now.
#   2. Age: measured from when the commit reached `master` (the merged_at of its pull request, or
#      for a direct push the first time this script saw it, kept in runtimes/searxng/seen.txt),
#      never from an author or committer date. At least AGE_DAYS (3). --security skips only this
#      wait; the ancestry check, the review section and searxng-live still apply.
#   3. Outputs: the archive digest, the hashed lock, UV_SHA256_<target>, engines.txt and
#      engines-refused.txt, and a pip-audit of the lock.
#   4. Review material: the upstream diff stat, then the full diff of searx/network/,
#      searx/webapp.py, the kept engines' modules and requirements.txt, then a checklist.
#
# Upstream answers come from the GitHub API through `gh api` (or curl when gh is missing). Tests set
# SEARXNG_PIN_API_DIR to a folder of recorded answers, so they run offline: the answer for API path
# `repos/o/r/x/y` is `$SEARXNG_PIN_API_DIR/repos_o_r_x_y.json` (a diff answer ends `.diff`).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/.." && pwd)"
UPSTREAM="searxng/searxng"
AGE_DAYS="${AGE_DAYS:-3}"
seen_file="${SEARXNG_SEEN_FILE:-$repo/runtimes/searxng/seen.txt}"
PY="$(command -v python3 || command -v python)"

die() { echo "searxng-pin: $*" >&2; exit 1; }

# api <path> [diff]: one GitHub API answer on stdout.
api() {
  local path="$1" kind="${2:-json}" name
  if [ -n "${SEARXNG_PIN_API_DIR:-}" ]; then
    name="$(printf '%s' "$path" | tr '/?=&:.' '_____')"
    local file="$SEARXNG_PIN_API_DIR/$name.$([ "$kind" = diff ] && echo diff || echo json)"
    [ -f "$file" ] || die "no recorded answer for $path ($file)"
    cat "$file"
    return
  fi
  local accept="application/vnd.github+json"
  [ "$kind" = diff ] && accept="application/vnd.github.diff"
  if command -v gh >/dev/null 2>&1; then
    gh api -H "Accept: $accept" "$path"
  else
    curl -fsSL -H "Accept: $accept" ${GITHUB_TOKEN:+-H "Authorization: Bearer $GITHUB_TOKEN"} "https://api.github.com/$path"
  fi
}

now_epoch() { "$PY" -c 'import os,time;print(int(os.environ.get("SEARXNG_PIN_NOW") or time.time()))'; }

# ancestry <commit>: compare <commit>...master is "ahead" or "identical" with behind_by 0. CI runs
# this alone whenever SEARXNG_COMMIT changes; it never reads seen.txt.
cmd_ancestry() {
  local commit="${1:-}"
  [[ "$commit" =~ ^[0-9a-f]{40}$ ]] || die "give the full 40-hex commit"
  local compare
  compare="$(api "repos/$UPSTREAM/compare/$commit...master")"
  "$PY" - "$commit" "$compare" <<'PYEOF'
import json, sys
commit, body = sys.argv[1], json.loads(sys.argv[2])
status, behind = body.get("status"), body.get("behind_by")
if status not in ("ahead", "identical") or behind != 0:
    sys.exit(f"searxng-pin: {commit} is not an ancestor of upstream master (status={status}, behind_by={behind})")
print(f"ancestry ok: master is {status} of {commit[:12]}")
PYEOF
}

cmd_check() {
  local commit="${1:-}" security=0
  [[ "$commit" =~ ^[0-9a-f]{40}$ ]] || die "give the full 40-hex commit"
  [ "${2:-}" = "--security" ] && security=1
  cmd_ancestry "$commit"
  # Age, from when the commit reached master.
  local pulls reached
  pulls="$(api "repos/$UPSTREAM/commits/$commit/pulls")"
  reached="$("$PY" - "$pulls" <<'PYEOF'
import json, sys
from datetime import datetime
best = None
for pr in json.loads(sys.argv[1]):
    # Only a pull request that was merged into master counts.
    if pr.get("base", {}).get("ref") == "master" and pr.get("merged_at"):
        t = datetime.fromisoformat(pr["merged_at"].replace("Z", "+00:00")).timestamp()
        best = t if best is None else min(best, t)
print(int(best) if best is not None else "")
PYEOF
)"
  local now
  now="$(now_epoch)"
  if [ -z "$reached" ]; then
    # A direct push: the first time this script saw the commit on master.
    mkdir -p "$(dirname "$seen_file")"
    touch "$seen_file"
    reached="$(awk -v c="$commit" '$1 == c { print $2 }' "$seen_file" | head -1)"
    if [ -z "$reached" ]; then
      echo "$commit $now" >> "$seen_file"
      reached="$now"
      echo "searxng-pin: $commit has no merged pull request; recorded now in $seen_file" >&2
    fi
  fi
  local age_days=$(( (now - reached) / 86400 ))
  if [ "$security" = 1 ]; then
    echo "age: $age_days days on master; --security skips the ${AGE_DAYS}-day wait"
  elif [ "$age_days" -lt "$AGE_DAYS" ]; then
    die "$commit reached master $age_days days ago; wait until it is $AGE_DAYS days old (or pass --security for a security fix)"
  else
    echo "age ok: $age_days days on master"
  fi
}

# engines <src> <outdir>
cmd_engines() {
  local src="${1:?unpacked searxng tree}" out="${2:?output folder}"
  "$PY" - "$src" "$out" <<'PYEOF'
import ast, os, re, sys
try:
    import yaml
except ImportError:
    sys.exit("searxng-pin: engines needs PyYAML (python3 -m pip install pyyaml)")
src, out = sys.argv[1:3]
settings = yaml.safe_load(open(os.path.join(src, "searx", "settings.yml"), encoding="utf-8"))

def module_source(entry):
    path = os.path.join(src, "searx", "engines", (entry.get("engine") or entry["name"]) + ".py")
    return open(path, encoding="utf-8").read() if os.path.exists(path) else ""

def categories(entry, source):
    cats = entry.get("categories")
    if cats is None:
        m = re.search(r"^categories\s*=\s*(\[[^\]]*\])", source, re.M)
        cats = ast.literal_eval(m.group(1)) if m else ["general"]
    if isinstance(cats, str):
        cats = [c.strip() for c in cats.split(",")]
    return cats

excluded = set()
excluded_path = os.path.join(out, "engines-excluded.txt")
if os.path.exists(excluded_path):
    excluded = {l.strip() for l in open(excluded_path, encoding="utf-8") if l.strip() and not l.startswith("#")}

kept, refused = [], []
for entry in settings["engines"]:
    source = module_source(entry)
    # An engine whose module handles a challenge page (Anubis) is refused, never enabled.
    if re.search(r"anubis", source, re.I):
        refused.append(entry["name"])
        continue
    if "general" in categories(entry, source) and not entry.get("disabled") and not entry.get("inactive"):
        if entry["name"] not in excluded:
            kept.append(entry["name"])

def write(name, header, names):
    with open(os.path.join(out, name), "w", encoding="utf-8", newline="\n") as fh:
        fh.write(header)
        for n in sorted(set(names)):
            fh.write(n + "\n")

write("engines.txt", "# General-category engines upstream enables by default at the pin, minus the refused ones and\n# engines-excluded.txt. Generated by scripts/searxng-pin.sh engines; do not edit.\n", kept)
write("engines-refused.txt", "# Engines whose module handles a proof-of-work challenge page: never enabled.\n# Generated by scripts/searxng-pin.sh engines; do not edit.\n", refused)

# The extras (google, bing, brave) must still exist and must not use the challenge solver.
extras = [l.strip() for l in open(os.path.join(out, "engines-extra.txt"), encoding="utf-8") if l.strip() and not l.startswith("#")]
names = {e["name"]: e for e in settings["engines"]}
for name in extras:
    if name not in names or names[name].get("inactive") or name in refused:
        sys.exit(f"searxng-pin: the extra engine {name!r} is missing, inactive or challenge-solving at this pin; a reviewer decides")
print(f"engines.txt: {len(set(kept))} engines; engines-refused.txt: {len(set(refused))}; extras ok: {', '.join(extras)}")
PYEOF
}

cmd_uv() {
  local version="${1:?uv version}" target ext line asset
  for target in x86_64-pc-windows-msvc aarch64-pc-windows-msvc x86_64-apple-darwin aarch64-apple-darwin x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu; do
    case "$target" in *windows*) ext=zip ;; *) ext=tar.gz ;; esac
    asset="uv-$target.$ext"
    line="$(curl -fsSL "https://github.com/astral-sh/uv/releases/download/$version/$asset.sha256")"
    # The release's own digest must agree with the published .sha256 file.
    local theirs mine
    mine="${line%% *}"
    theirs="$(api "repos/astral-sh/uv/releases/tags/$version" | "$PY" -c '
import json,sys
name=sys.argv[1]
for a in json.load(sys.stdin)["assets"]:
    if a["name"]==name: print(a.get("digest","").removeprefix("sha256:"))' "$asset")"
    [ "$mine" = "$theirs" ] || die "uv $version $asset: the .sha256 file ($mine) and GitHub's digest ($theirs) differ"
    echo "UV_SHA256_${target//-/_}=$mine"
  done
}

# fetch_archive <commit> <dest>: GitHub's archive; prints its SHA-256.
fetch_archive() {
  curl -fsSL --retry 3 -o "$2" "https://api.github.com/repos/$UPSTREAM/tarball/$1"
  "$PY" -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$2"
}

# review <old> <new> [<src of new>]
cmd_review() {
  local old="${1:?old commit}" new="${2:?new commit}" src="${3:-}"
  local compare diff
  compare="$(api "repos/$UPSTREAM/compare/$old...$new")"
  diff="$(api "repos/$UPSTREAM/compare/$old...$new" diff)"
  local kept=""
  if [ -f "$repo/runtimes/searxng/engines.txt" ]; then
    kept="$(cat "$repo/runtimes/searxng/engines.txt" "$repo/runtimes/searxng/engines-extra.txt" 2>/dev/null || true)"
  fi
  "$PY" - "$old" "$new" "$compare" "$diff" "$kept" "$src" <<'PYEOF'
import json, os, re, sys
old, new, compare, diff, kept, src = sys.argv[1:7]
data = json.loads(compare)
print(f"## SearXNG pin review: {old[:12]}..{new[:12]}\n")
print("### Upstream diff stat\n")
print(f"{data.get('total_commits', '?')} commits, {len(data.get('files', []))} files changed\n")
print("```")
for f in data.get("files", []):
    print(f"{f['filename']} | +{f.get('additions', 0)} -{f.get('deletions', 0)}")
print("```\n")
modules = set()
names = [l.strip() for l in kept.splitlines() if l.strip() and not l.startswith("#")]
settings_path = os.path.join(src, "searx", "settings.yml") if src else ""
by_name = {}
if settings_path and os.path.exists(settings_path):
    import yaml
    for e in yaml.safe_load(open(settings_path, encoding="utf-8"))["engines"]:
        by_name[e["name"]] = e.get("engine") or e["name"]
for n in names:
    modules.add(f"searx/engines/{by_name.get(n, n)}.py")
groups = [
    ("searx/network/", lambda p: p.startswith("searx/network/")),
    ("searx/webapp.py", lambda p: p == "searx/webapp.py"),
    ("the kept engines' modules", lambda p: p in modules),
    ("requirements.txt", lambda p: p == "requirements.txt"),
]
# Split the unified diff into per-file chunks.
chunks = re.split(r"(?m)^(?=diff --git )", diff)
for title, match in groups:
    print(f"### Full diff: {title}\n")
    shown = False
    for chunk in chunks:
        m = re.match(r"diff --git a/(\S+) b/(\S+)", chunk)
        if m and match(m.group(2)):
            print("```diff\n" + chunk.rstrip("\n") + "\n```\n")
            shown = True
    if not shown:
        print("No change.\n")
print("""### Reviewer checklist (sign in the pull request)

- [ ] No new outgoing destinations or proxying in the network layer.
- [ ] No new routes reachable through the launcher's gate.
- [ ] No new challenge solving in a kept engine.
- [ ] No dependency added without a wheel.
- [ ] searxng-live passes on Linux, macOS and Windows.""")
PYEOF
}

cmd_pin() {
  local commit="${1:-}" security="${2:-}" tmp old
  [ -n "$commit" ] || die "usage: searxng-pin.sh pin <commit> [--security]"
  cmd_check "$commit" "$security"
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  # shellcheck disable=SC1091
  old="$(. "$repo/runtimes/searxng.env"; echo "$SEARXNG_COMMIT")"
  local digest
  digest="$(fetch_archive "$commit" "$tmp/src.tar.gz")"
  mkdir -p "$tmp/src"
  tar -xzf "$tmp/src.tar.gz" -C "$tmp/src" --strip-components=1
  sed -i.bak -E "s/^SEARXNG_COMMIT=.*/SEARXNG_COMMIT=$commit/; s/^SEARXNG_ARCHIVE_SHA256=.*/SEARXNG_ARCHIVE_SHA256=$digest/" "$repo/runtimes/searxng.env"
  rm -f "$repo/runtimes/searxng.env.bak"
  # shellcheck disable=SC1091
  . "$repo/runtimes/searxng.env"
  # uv's digests, when UV_VERSION moved.
  local uvlines
  uvlines="$(cmd_uv "$UV_VERSION")"
  "$PY" - "$repo/runtimes/searxng.env" "$uvlines" <<'PYEOF'
import sys
path, lines = sys.argv[1], sys.argv[2].splitlines()
keep = [l for l in open(path, encoding="utf-8").read().splitlines() if not l.startswith("UV_SHA256_")]
open(path, "w", encoding="utf-8", newline="\n").write("\n".join(keep + lines) + "\n")
PYEOF
  cmd_engines "$tmp/src" "$repo/runtimes/searxng"
  # The lock, then the audit.
  SPIKE_DIR="$tmp/lock" bash "$here/searxng-spike.sh" lock | sed -n '/BEGIN requirements.lock/,/END requirements.lock/p' | sed '1d;$d' > "$tmp/new.lock"
  [ -s "$tmp/new.lock" ] || die "the lock compile produced nothing"
  cp "$tmp/new.lock" "$repo/runtimes/searxng/requirements.lock"
  if command -v uvx >/dev/null 2>&1; then
    uvx pip-audit --require-hashes --disable-pip -r "$repo/runtimes/searxng/requirements.lock" || die "pip-audit reports an advisory in the lock"
  else
    die "pip-audit needs uv on PATH (uvx pip-audit); the pin is not complete without it"
  fi
  cmd_review "$old" "$commit" "$tmp/src" > "$repo/searxng-pin-review.md"
  echo "pinned $commit (archive $digest). Review section: searxng-pin-review.md (paste it in the pull request; do not commit it)."
}

case "${1:-}" in
  pin) shift; cmd_pin "$@" ;;
  check) shift; cmd_check "$@" ;;
  ancestry) shift; cmd_ancestry "$@" ;;
  engines) shift; cmd_engines "$@" ;;
  uv) shift; cmd_uv "$@" ;;
  review) shift; cmd_review "$@" ;;
  *) sed -n '2,12p' "$0"; exit 2 ;;
esac
