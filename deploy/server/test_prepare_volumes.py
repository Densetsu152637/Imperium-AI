"""prepare-volumes in a throwaway root container: a link out of a volume leaves its target alone,
and roots already owned by the target UID are not walked.

The script's roots are fixed paths, so the test creates them inside `docker run` (as root, with
the three capabilities `prepare` has) and checks owners there. Nothing is mounted from the host
except the script, read-only.
"""

import subprocess
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
# The base image the Dockerfile uses, by the same digest.
BASE_IMAGE = next(
    line.split()[1]
    for line in (HERE / "Dockerfile").read_text(encoding="utf-8").splitlines()
    if line.startswith("FROM debian")
)

pytestmark = pytest.mark.usefixtures("docker")

SETUP = r"""
set -eu
mkdir -p /var/lib/imperium/data /workspaces /outside /run/imperium
echo secret > /outside/file
mkdir -p /var/lib/imperium/data/sub
echo x > /var/lib/imperium/data/sub/note
ln -s /outside/file /var/lib/imperium/data/link-to-file
ln -s /outside /var/lib/imperium/data/link-to-dir
"""


def run_in_container(script: str, uid: str = "2000") -> subprocess.CompletedProcess:
    command = [
        "docker", "run", "--rm", "--network", "none", "--read-only", "--tmpfs", "/tmp:exec",
        "--cap-drop", "ALL", "--cap-add", "CHOWN", "--cap-add", "FOWNER", "--cap-add", "DAC_OVERRIDE",
        "--tmpfs", "/var/lib/imperium", "--tmpfs", "/workspaces", "--tmpfs", "/outside",
        "--tmpfs", "/run/imperium:mode=0755", "--user", "0:0",
        "-e", f"IMPERIUM_UID={uid}", "-e", f"IMPERIUM_GID={uid}",
        "-v", f"{HERE / 'prepare-volumes'}:/prepare-volumes:ro",
        "--entrypoint", "bash", BASE_IMAGE, "-c", script,
    ]
    return subprocess.run(command, capture_output=True, text=True, check=False)


def test_a_link_to_a_file_outside_the_volume_keeps_its_target_owner() -> None:
    done = run_in_container(
        SETUP
        + r"""
        bash /prepare-volumes
        echo "target=$(stat -c %u:%g /outside/file)"
        echo "dirlink_target=$(stat -c %u:%g /outside)"
        echo "link=$(stat -c %u:%g /var/lib/imperium/data/link-to-file)"
        echo "sub=$(stat -c %u:%g /var/lib/imperium/data/sub/note)"
        echo "root=$(stat -c %u:%g /var/lib/imperium/data)"
        echo "socket=$(stat -c %a /run/imperium)"
        """
    )
    assert done.returncode == 0, done.stderr
    lines = dict(line.split("=", 1) for line in done.stdout.splitlines() if "=" in line and not line.startswith("prepare"))
    assert lines["target"] == "0:0"
    assert lines["dirlink_target"] == "0:0"
    assert lines["link"] == "2000:2000"
    assert lines["sub"] == "2000:2000"
    assert lines["root"] == "2000:2000"
    assert lines["socket"] == "700"


def test_roots_already_owned_by_the_target_are_not_walked() -> None:
    done = run_in_container(
        SETUP
        + r"""
        chown 2000:2000 /var/lib/imperium/data /workspaces /run/imperium
        mkdir -p /tmp/shim
        printf '#!/bin/bash\necho "$@" >> /tmp/chown.log\n' > /tmp/shim/chown
        chmod +x /tmp/shim/chown
        PATH=/tmp/shim:$PATH bash /prepare-volumes
        if [ -e /tmp/chown.log ]; then echo "chown ran: $(cat /tmp/chown.log)"; else echo "no chown"; fi
        """
    )
    assert done.returncode == 0, done.stderr
    assert "no chown" in done.stdout, done.stdout


def test_a_root_owned_by_someone_else_is_walked_with_the_safe_flags() -> None:
    done = run_in_container(
        SETUP
        + r"""
        mkdir -p /tmp/shim
        printf '#!/bin/bash\necho "$@" >> /tmp/chown.log\n' > /tmp/shim/chown
        chmod +x /tmp/shim/chown
        PATH=/tmp/shim:$PATH bash /prepare-volumes
        cat /tmp/chown.log
        """
    )
    assert done.returncode == 0, done.stderr
    assert "-R -P -h 2000:2000 -- /var/lib/imperium/data" in done.stdout, done.stdout


@pytest.mark.parametrize("uid", ["0", "abc"])
def test_a_root_or_non_numeric_uid_is_refused(uid: str) -> None:
    done = run_in_container("bash /prepare-volumes", uid=uid)
    assert done.returncode == 1
