#!/usr/bin/env bash
# System libraries Imperium needs to build on Ubuntu (Tauri and the Secret Service keychain),
# and bubblewrap, which the OS isolation tier's tests run commands in.
# Extra packages named as arguments are installed with them (the presence end-to-end test's).
set -euo pipefail

# A slow or stuck package mirror must fail fast and retry rather than hang the job until
# its timeout: each attempt is bounded, apt retries its own downloads, and the whole step is
# tried three times.
apt_options=(
  -o Acquire::Retries=3
  -o Acquire::http::Timeout=15
  -o Acquire::https::Timeout=15
  -o Dpkg::Lock::Timeout=120
)
packages=(
  build-essential file patchelf pkg-config libssl-dev libdbus-1-dev
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev bubblewrap
)
packages+=("$@")

# GitHub's runners fetch Ubuntu packages through a mirror list (mirror+file:/etc/apt/apt-mirrors.txt)
# whose first entry, azure.archive.ubuntu.com, sometimes stops answering. After a failed attempt
# the list is replaced with several independent mirrors, which apt tries in order.
use_fallback_mirrors() {
  local list=/etc/apt/apt-mirrors.txt
  [ -f "$list" ] || return 0
  printf '%s\n' \
    'http://archive.ubuntu.com/ubuntu/' \
    'http://mirrors.edge.kernel.org/ubuntu/' \
    'http://mirror.us.leaseweb.net/ubuntu/' |
    sudo tee "$list" >/dev/null
  echo "switched apt to fallback mirrors" >&2
}

# The hosted image carries a packages.microsoft.com source whose Release file is no longer signed,
# which fails every `apt-get update` with a 403. Nothing here installs from it, so drop it.
drop_microsoft_sources() {
  local f
  for f in /etc/apt/sources.list.d/*; do
    [ -f "$f" ] || continue
    if grep -q 'packages\.microsoft\.com' "$f" 2>/dev/null; then
      sudo rm -f "$f"
      echo "removed stale apt source $f" >&2
    fi
  done
  if [ -f /etc/apt/sources.list ] && grep -q 'packages\.microsoft\.com' /etc/apt/sources.list; then
    sudo sed -i '/packages\.microsoft\.com/d' /etc/apt/sources.list
  fi
}
drop_microsoft_sources

for attempt in 1 2 3; do
  if [ "$attempt" -gt 1 ]; then
    use_fallback_mirrors
  fi
  if sudo timeout 300 apt-get "${apt_options[@]}" update &&
    sudo timeout 600 apt-get "${apt_options[@]}" install -y --no-install-recommends "${packages[@]}"; then
    exit 0
  fi
  echo "apt attempt ${attempt} failed or timed out; retrying" >&2
  sleep $((attempt * 10))
done
echo "could not install the Linux build dependencies after 3 attempts" >&2
exit 1
