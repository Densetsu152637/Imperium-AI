"""Shared setup for the server tests: they need Docker, and fail without it when CI says so."""

import os
import shutil
import subprocess

import pytest


def docker_works() -> bool:
    if shutil.which("docker") is None:
        return False
    return subprocess.run(["docker", "compose", "version"], capture_output=True, check=False).returncode == 0


@pytest.fixture(scope="session")
def docker() -> None:
    if docker_works():
        return
    if os.environ.get("IMPERIUM_REQUIRE_DOCKER") == "1":
        pytest.fail("docker compose is required (IMPERIUM_REQUIRE_DOCKER=1)")
    pytest.skip("docker compose is not available")
