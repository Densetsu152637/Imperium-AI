"""check-compose.py passes on every shipped file and fails on each way of loosening one.

Each failing case is a small override file merged over the shipped base with `docker compose
config`, so the check sees what Compose would run.
"""

import importlib.util
import textwrap
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("check_compose", HERE / "check-compose.py")
check_compose = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_compose)

pytestmark = pytest.mark.usefixtures("docker")


def problems_of(tmp_path: Path, override: str, *extra: str) -> list[str]:
    fixture = tmp_path / "fixture.yml"
    fixture.write_text(textwrap.dedent(override), encoding="utf-8")
    files = [HERE / "docker-compose.yml", *(HERE / name for name in extra), fixture]
    return check_compose.check_files(files)


@pytest.mark.parametrize("files", check_compose.shipped_sets(), ids=lambda f: "+".join(p.name for p in f))
def test_every_shipped_set_passes(files: list[Path]) -> None:
    assert check_compose.check_files(files) == []


CI_SET = [HERE / name for name in ("docker-compose.yml", "docker-compose.tls.yml", "docker-compose.ci.yml")]


def test_the_set_ci_starts_passes() -> None:
    assert check_compose.check_files(CI_SET) == []


@pytest.mark.parametrize("name", ["a public port", "a weaker isolation tier"])
def test_the_set_ci_starts_refuses_an_unsafe_addition(tmp_path: Path, name: str) -> None:
    override, expected = CASES[name]
    problems = problems_of(tmp_path, override, "docker-compose.tls.yml", "docker-compose.ci.yml")
    assert any(expected in problem for problem in problems), problems


def test_main_passes_on_the_shipped_files() -> None:
    assert check_compose.main([]) == 0


CASES = {
    "a bind mount of /etc": (
        """
        services:
          imperium:
            volumes:
              - /etc:/host-etc:ro
        """,
        "bind-mounts the host path /etc",
    ),
    "seccomp unconfined": (
        """
        services:
          imperium:
            security_opt: !override ["no-new-privileges:true", "seccomp=unconfined"]
        """,
        # The checker normalises `=` to `:` and reports the colon form for either spelling.
        "seccomp:unconfined",
    ),
    "a host device on imperium": (
        """
        services:
          imperium:
            devices: ["/dev/kvm:/dev/kvm"]
        """,
        "maps host devices",
    ),
    "a public port": (
        """
        services:
          imperium:
            ports: ["0.0.0.0:7443:7443"]
        """,
        "publishes port",
    ),
    "a weaker isolation tier": (
        """
        services:
          imperium:
            environment:
              IMPERIUM_ISOLATION__TIER: policy
        """,
        "isolation tier must stay 'os'",
    ),
    "a weaker isolation tier in another case": (
        """
        services:
          imperium:
            environment:
              IMPERIUM_Isolation__Tier: policy
        """,
        "isolation tier must stay 'os'",
    ),
    "a port with no host address": (
        """
        services:
          imperium:
            ports: ["7443:7443"]
        """,
        "publishes port",
    ),
    "a Docker socket mount": (
        """
        services:
          imperium:
            volumes:
              - /var/run/docker.sock:/var/run/docker.sock
        """,
        "Docker socket",
    ),
    "a secret in environment": (
        """
        services:
          imperium:
            environment:
              IMPERIUM_REMOTE_TOKEN: hunter2
        """,
        "looks like a secret",
    ),
    "a secret-looking value": (
        """
        services:
          imperium:
            environment:
              SOMETHING: ghp_abcdefghijklmnopqrstuvwxyz0123456789
        """,
        "secret-looking value",
    ),
    "a missing read_only": (
        """
        services:
          imperium:
            read_only: false
        """,
        "imperium: read_only is not true",
    ),
    "a missing cap_drop": (
        """
        services:
          imperium:
            cap_drop: !override []
        """,
        "imperium: cap_drop is not [ALL]",
    ),
    "a second root service": (
        """
        services:
          second:
            image: example/second@sha256:0000000000000000000000000000000000000000000000000000000000000000
            read_only: true
            cap_drop: [ALL]
            security_opt: ["no-new-privileges:true"]
        """,
        "second: runs as root or sets no user",
    ),
    "a second service as root by name": (
        """
        services:
          second:
            image: example/second@sha256:0000000000000000000000000000000000000000000000000000000000000000
            user: root
            read_only: true
            cap_drop: [ALL]
            security_opt: ["no-new-privileges:true"]
        """,
        "second: runs as root or sets no user",
    ),
    "an extra capability on prepare": (
        """
        services:
          prepare:
            cap_add: [SYS_ADMIN]
        """,
        "prepare: cap_add",
    ),
    "prepare given a network": (
        """
        services:
          prepare:
            network_mode: bridge
        """,
        "prepare: network_mode is not none",
    ),
    "prepare given a secret": (
        """
        services:
          prepare:
            secrets: [token]
        secrets:
          token:
            file: ./token
        """,
        "prepare: is given a secret",
    ),
    "prepare given another command": (
        """
        services:
          prepare:
            command: ["sh", "-c", "id"]
        """,
        "prepare: is given a command",
    ),
    "an override that changes prepare's entrypoint": (
        """
        services:
          prepare:
            entrypoint: !override ["/bin/sh"]
        """,
        "prepare: entrypoint",
    ),
    "an override that changes prepare's user": (
        """
        services:
          prepare:
            user: "10001:10001"
        """,
        "prepare: user is not root",
    ),
    "an override that adds a mount to prepare": (
        """
        services:
          prepare:
            volumes:
              - /etc:/host-etc
        """,
        "prepare: mounts /host-etc",
    ),
    "pid: host": (
        """
        services:
          imperium:
            pid: host
        """,
        "pid: host",
    ),
    "privileged: true": (
        """
        services:
          imperium:
            privileged: true
        """,
        "privileged: true",
    ),
    "network_mode: host": (
        """
        services:
          imperium:
            network_mode: host
            networks: !reset []
        """,
        "network_mode: host",
    ),
    "userns_mode: host": (
        """
        services:
          imperium:
            userns_mode: host
        """,
        "userns_mode: host",
    ),
    "ipc: host": (
        """
        services:
          imperium:
            ipc: host
        """,
        "ipc: host",
    ),
    "an image with no digest": (
        """
        services:
          model:
            image: example/model:1
            user: "10001:10001"
            read_only: true
            cap_drop: [ALL]
            security_opt: ["no-new-privileges:true"]
        """,
        "not pinned by digest",
    ),
}


@pytest.mark.parametrize("name", CASES)
def test_a_fixture_fails(tmp_path: Path, name: str) -> None:
    override, expected = CASES[name]
    problems = problems_of(tmp_path, override)
    assert any(expected in problem for problem in problems), problems


def test_the_llama_cpp_image_must_match_its_pin(tmp_path: Path) -> None:
    problems = problems_of(
        tmp_path,
        """
        services:
          llamacpp:
            image: ghcr.io/ggml-org/llama.cpp:server-cuda-b1@sha256:0000000000000000000000000000000000000000000000000000000000000000
        """,
        "docker-compose.llamacpp.yml",
    )
    assert any("image tag is not server-cuda-" in problem for problem in problems), problems


def test_the_vllm_image_must_match_its_pin(tmp_path: Path) -> None:
    problems = problems_of(
        tmp_path,
        """
        services:
          vllm:
            image: vllm/vllm-openai:v0.0.1@sha256:0000000000000000000000000000000000000000000000000000000000000000
        """,
        "docker-compose.vllm.yml",
    )
    assert any("VLLM_DOCKER_IMAGE" in problem for problem in problems), problems


def test_interpolating_a_secret_variable_fails(tmp_path: Path) -> None:
    problems = problems_of(
        tmp_path,
        """
        services:
          imperium:
            labels:
              note: ${IMPERIUM_API_TOKEN:-none}
        """,
    )
    assert any("interpolates IMPERIUM_API_TOKEN" in problem for problem in problems), problems
