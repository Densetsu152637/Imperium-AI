#!/usr/bin/env bash
# graph.sh <target>: informational only. Reports whether ring and aws-lc-rs are in the app's
# dependency graph for <target>. Output goes to a file first: piping cargo tree into head made
# cargo hit a broken pipe (exit 101) under pipefail, which failed the (f) step in run 49085466912.
set -u
target="$1"
f="${RUNNER_TEMP:-/tmp}/ph0-tree-$target.txt"
for crate in ring aws-lc-rs; do
  cargo tree -p ph0-spike --target "$target" -e normal -i "$crate" > "$f" 2>&1
  if grep -q "^$crate v" "$f"; then
    echo "$crate in the app graph for $target: yes"; sed -n '1,8p' "$f"
  else
    echo "$crate in the app graph for $target: no"
  fi
done
exit 0
