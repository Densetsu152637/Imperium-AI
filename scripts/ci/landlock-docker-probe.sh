#!/usr/bin/env bash
# Checks that Docker's default seccomp profile lets a container use Landlock the way the server
# image does: create a ruleset, add a rule, set no_new_privs and restrict itself. A tiny static
# program makes those calls, first on the runner and then inside `docker run --rm` with the
# default profile.
#
#   exit 0  Landlock works on the runner and in a default container
#   exit 1  it works on the runner but not in the container: the default profile blocks one of
#           the calls, and the server image would need a seccomp profile that adds it
#   exit 2  the runner's own kernel has no Landlock, so nothing can be said about Docker
set -euo pipefail

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cat > "$work/probe.c" <<'C'
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <sys/prctl.h>
#include <sys/syscall.h>

#ifndef SYS_landlock_create_ruleset
#define SYS_landlock_create_ruleset 444
#define SYS_landlock_add_rule 445
#define SYS_landlock_restrict_self 446
#endif

#define ACCESS_FS_READ_FILE (1ULL << 2)

struct ruleset_attr { uint64_t handled_access_fs; };
struct path_beneath_attr { uint64_t allowed_access; int32_t parent_fd; } __attribute__((packed));

static int fail(const char *step) {
    printf("%s: %s\n", step, strerror(errno));
    return 1;
}

int main(void) {
    long abi = syscall(SYS_landlock_create_ruleset, NULL, 0, 1U << 0);
    if (abi < 1) return fail("landlock_create_ruleset (version)");
    struct ruleset_attr attr = { ACCESS_FS_READ_FILE };
    int ruleset = (int)syscall(SYS_landlock_create_ruleset, &attr, sizeof(attr), 0);
    if (ruleset < 0) return fail("landlock_create_ruleset");
    int root = open("/", O_PATH | O_CLOEXEC);
    if (root < 0) return fail("open /");
    struct path_beneath_attr rule = { ACCESS_FS_READ_FILE, root };
    if (syscall(SYS_landlock_add_rule, ruleset, 1 /* LANDLOCK_RULE_PATH_BENEATH */, &rule, 0))
        return fail("landlock_add_rule");
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)) return fail("prctl(PR_SET_NO_NEW_PRIVS)");
    if (syscall(SYS_landlock_restrict_self, ruleset, 0)) return fail("landlock_restrict_self");
    printf("landlock ABI %ld: ruleset created, rule added, restricted\n", abi);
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
  echo "Docker's default profile allows the Landlock calls the server image makes."
else
  echo "Docker's default seccomp profile blocks a Landlock call the server image makes." >&2
  exit 1
fi
