#!/usr/bin/env bash
# Checks that Docker's default seccomp profile lets a container use Landlock: the server image
# confines agents' commands with it. A tiny static program asks the kernel for its Landlock ABI
# version, first on the runner and then inside `docker run --rm` with the default profile.
#
#   exit 0  Landlock works on the runner and in a default container
#   exit 1  it works on the runner but not in the container (the profile blocks it: the server
#           image then needs deploy/server/seccomp.json, Docker's default plus these calls)
#   exit 2  the runner's own kernel has no Landlock, so nothing can be said about Docker
set -euo pipefail

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cat > "$work/probe.c" <<'C'
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <sys/syscall.h>

#ifndef SYS_landlock_create_ruleset
#define SYS_landlock_create_ruleset 444
#endif

int main(void) {
    /* landlock_create_ruleset(NULL, 0, LANDLOCK_CREATE_RULESET_VERSION) returns the ABI. */
    long abi = syscall(SYS_landlock_create_ruleset, NULL, 0, 1U << 0);
    if (abi < 1) {
        printf("landlock_create_ruleset: %s\n", strerror(errno));
        return 1;
    }
    printf("landlock ABI %ld\n", abi);
    return 0;
}
C
gcc -static -O2 -o "$work/probe" "$work/probe.c"

echo "On the runner:"
if ! "$work/probe"; then
  echo "The runner's kernel does not provide Landlock." >&2
  exit 2
fi

echo "In a container with Docker's default seccomp profile:"
if docker run --rm -v "$work/probe:/probe:ro" alpine:3.20 /probe; then
  echo "Docker's default profile allows the Landlock system calls."
else
  echo "Docker's default seccomp profile blocks Landlock: ship deploy/server/seccomp.json." >&2
  exit 1
fi
