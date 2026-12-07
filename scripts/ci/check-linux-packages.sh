#!/usr/bin/env bash
# Checks that the Linux packages in dist/ carry the polkit actions of the presence checks (plugin
# approvals and mod trust; docs/06-extensibility.md), byte for byte as in the source tree.
# The .deb is always built; the .rpm only for versions without a pre-release part.
set -euo pipefail

policies=(org.imperium.plugins.approve.policy org.imperium.mods.trust.policy)
source_dir=apps/desktop/src-tauri/linux
packaged_dir=usr/share/polkit-1/actions
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

debs=(dist/*.deb)
[ -e "${debs[0]}" ] || { echo "::error::no .deb was built" >&2; exit 1; }
for deb in "${debs[@]}"; do
  rm -rf "$work/deb" && mkdir "$work/deb"
  dpkg-deb -x "$deb" "$work/deb"
  for policy in "${policies[@]}"; do
    cmp "$source_dir/$policy" "$work/deb/$packaged_dir/$policy" ||
      { echo "::error::$deb does not carry /$packaged_dir/$policy" >&2; exit 1; }
    echo "$deb carries /$packaged_dir/$policy"
  done
done

for rpm in dist/*.rpm; do
  [ -e "$rpm" ] || continue
  command -v rpm2cpio >/dev/null || sudo apt-get install -y --no-install-recommends rpm2cpio cpio
  rm -rf "$work/rpm" && mkdir "$work/rpm"
  (cd "$work/rpm" && rpm2cpio "$OLDPWD/$rpm" | cpio -idm --quiet)
  for policy in "${policies[@]}"; do
    cmp "$source_dir/$policy" "$work/rpm/$packaged_dir/$policy" ||
      { echo "::error::$rpm does not carry /$packaged_dir/$policy" >&2; exit 1; }
    echo "$rpm carries /$packaged_dir/$policy"
  done
done
