#!/bin/bash
# The image's entrypoint (under tini). A container may run as any UID (IMPERIUM_UID, for a bind
# mounted folder or the SSH path), and the read-only root filesystem has no /etc/passwd entry for
# it, which breaks ssh and some git calls. When the running UID or GID has no entry, write a
# passwd and a group file for it in /tmp and point nss_wrapper at them. Then run the command
# (the daemon by default).
set -eu

uid="$(id -u)"
gid="$(id -g)"

if ! getent passwd "$uid" > /dev/null 2>&1 || ! getent group "$gid" > /dev/null 2>&1; then
  home="${HOME:-/home/imperium}"
  # These two files hold no secrets and the lookup must read them as any user, so they are 0644.
  # The entrypoint creates nothing else; a secret created here would need its own `umask 077`
  # in a subshell so the restriction does not leak into these files.
  (umask 022 && cp /etc/passwd /tmp/passwd && cp /etc/group /tmp/group)
  chmod 644 /tmp/passwd /tmp/group
  if ! getent passwd "$uid" > /dev/null 2>&1; then
    printf 'imperium-%s:x:%s:%s:Imperium:%s:/bin/bash\n' "$uid" "$uid" "$gid" "$home" >> /tmp/passwd
  fi
  if ! getent group "$gid" > /dev/null 2>&1; then
    printf 'imperium-%s:x:%s:\n' "$gid" "$gid" >> /tmp/group
  fi
  export NSS_WRAPPER_PASSWD=/tmp/passwd
  export NSS_WRAPPER_GROUP=/tmp/group
  export LD_PRELOAD=libnss_wrapper.so
fi

exec "$@"
