#!/usr/bin/env bash
# Tests that a Linux package makes `imperium` resolve in a new shell and that removing it undoes
# that: test-installer-path.sh <package.deb | package.rpm>. Needs Docker; installs only inside a
# throwaway container. macOS has no install step to test yet.
set -euo pipefail

package="$(realpath "${1:?usage: test-installer-path.sh <package.deb | package.rpm>}")"
case "$package" in
  *.deb)
    image=ubuntu:22.04
    target=/pkg.deb
    install='apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq /pkg.deb'
    reinstall='DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --reinstall /pkg.deb'
    remove='DEBIAN_FRONTEND=noninteractive apt-get remove -y -qq "$(dpkg-deb -f /pkg.deb Package)"'
    ;;
  *.rpm)
    image=fedora:latest
    target=/pkg.rpm
    install='dnf install -y -q /pkg.rpm'
    reinstall='dnf reinstall -y -q /pkg.rpm'
    remove='dnf remove -y -q "$(rpm -qp --qf "%{NAME}" /pkg.rpm)"'
    ;;
  *)
    echo "::error::not a .deb or .rpm: $package" >&2
    exit 1
    ;;
esac

docker run --rm -i -v "$package:$target:ro" "$image" bash -s <<CONTAINER
set -euo pipefail
new_shell() { env -i HOME=/root IMPERIUM_HOME=/tmp/imperium-home bash -lc "\$1"; }
startup_files() {
  find /etc/profile /etc/profile.d /etc/environment /etc/bash.bashrc /etc/bashrc \\
    /root/.profile /root/.bash_profile /root/.bashrc -type f -exec sha256sum {} + 2>/dev/null | sort || true
}
path_before="\$(new_shell 'echo "\$PATH"')"

# Package tools must not read the rest of this script from stdin.
{ $install; } </dev/null
files_before="\$(startup_files)"
{ $reinstall; } </dev/null
{ $reinstall; } </dev/null

found="\$(new_shell 'command -v imperium')"
echo "a new shell resolves \$found"
new_shell 'imperium --version'
[ "\$(new_shell 'echo "\$PATH"')" = "\$path_before" ] || { echo '::error::the install changed PATH' >&2; exit 1; }

new_shell 'imperium config set daemon.port 4567'
for key in daemon.port policy.personality no.such.key; do
  get_status=0 explain_status=0
  get="\$(new_shell "imperium config get \$key 2>&1")" || get_status=\$?
  explain="\$(new_shell "imperium config explain \$key 2>&1")" || explain_status=\$?
  [ "\$get" = "\$explain" ] && [ "\$get_status" = "\$explain_status" ] ||
    { echo "::error::config get \$key differs from config explain" >&2; exit 1; }
done

{ $remove; } </dev/null
if new_shell 'command -v imperium'; then
  echo '::error::imperium still resolves after removal' >&2
  exit 1
fi
[ "\$(startup_files)" = "\$files_before" ] || { echo '::error::shell start-up files differ after removal' >&2; exit 1; }
[ "\$(new_shell 'echo "\$PATH"')" = "\$path_before" ] || { echo '::error::PATH differs after removal' >&2; exit 1; }
echo 'installer PATH test passed'
CONTAINER
