"""entrypoint.sh in a throwaway container with a UID that has no passwd entry: the generated
passwd and group files must be world-readable (0644) for the runtime user lookup. The entrypoint
creates no secret files, so none are asserted here.
"""

import subprocess
from pathlib import Path

import pytest

from test_prepare_volumes import BASE_IMAGE

HERE = Path(__file__).resolve().parent

pytestmark = pytest.mark.usefixtures("docker")


def test_generated_passwd_and_group_files_are_world_readable() -> None:
    command = [
        "docker", "run", "--rm", "--network", "none", "--read-only", "--tmpfs", "/tmp:exec",
        "--cap-drop", "ALL", "--user", "34567:34567",
        "-v", f"{HERE / 'entrypoint.sh'}:/entrypoint.sh:ro",
        "--entrypoint", "bash", BASE_IMAGE, "/entrypoint.sh",
        "stat", "-c", "%n=%a", "/tmp/passwd", "/tmp/group",
    ]
    done = subprocess.run(command, capture_output=True, text=True, check=False)
    assert done.returncode == 0, done.stderr
    modes = dict(line.split("=", 1) for line in done.stdout.splitlines() if "=" in line)
    assert modes == {"/tmp/passwd": "644", "/tmp/group": "644"}
