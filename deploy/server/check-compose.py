#!/usr/bin/env python3
"""Check the server compose files against the server plan's rules.

    check-compose.py                         every shipped file: the base alone, then the base
                                             with each override, then with all of them
    check-compose.py -f BASE [-f OVERRIDE]   one set of files, as `docker compose -f` takes them
    check-compose.py --config rendered.json  a rendered `docker compose config --format json`

Each set is rendered with `docker compose config --format json` and every rule below is applied to
the result, so an override is checked as merged into the base, not on its own:

* no published port whose host address is not loopback (a port with no host address is public);
* no mount of the Docker socket, and no bind mount of /, /var/run, /run, /proc, /sys or /etc
  outside `prepare`;
* no secret in `environment`, no `env_file`, and no interpolation of a secret-looking variable;
* every service has `read_only: true`, `cap_drop: [ALL]`, a `user`, and
  `no-new-privileges`; no service but `prepare` runs as root or adds a capability;
* no service has `pid: host`, `privileged: true`, `network_mode: host`, `userns_mode: host` or
  `ipc: host`; no `seccomp=unconfined` or `apparmor=unconfined`; no `devices` on `imperium`;
* `imperium` does not change the isolation tier the image sets: `IMPERIUM_ISOLATION__TIER`, if set
  at all, is `os`;
* `prepare` keeps its fixed shape: the daemon's image, root with exactly CHOWN, FOWNER and
  DAC_OVERRIDE after dropping all, `network_mode: none`, a read-only root, no secrets, no ports,
  no network, the one script as entrypoint, no command, only the daemon's own volumes and the
  environment IMPERIUM_UID and IMPERIUM_GID; `imperium` waits for it to complete;
* every image except the daemon's carries a digest, and the llama.cpp and vLLM images match the
  pins in runtimes/llama-cpp.env, runtimes/vllm.env and pins.env.

Exit status: 0 clean, 1 a rule failed, 2 the files could not be rendered.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent

BASE = "docker-compose.yml"
OVERRIDES = [
    "docker-compose.tls.yml",
    "docker-compose.llamacpp.yml",
    "docker-compose.vllm.yml",
    "docker-compose.gpu.yml",
]

# Host paths no service but prepare may bind-mount ("" is "/" with its slash stripped).
SYSTEM_MOUNTS = {"", "/var/run", "/run", "/proc", "/sys", "/etc"}
LOOPBACK = {"127.0.0.1", "::1", "localhost"}
SECRET_WORDS = re.compile(r"(TOKEN|SECRET|PASSWORD|PASSWD|PASSPHRASE|CREDENTIAL|PRIVATE_KEY|API_KEY|_KEY$)", re.I)
# Names that hold no secret: they name a backend or a source.
NOT_SECRETS = {"IMPERIUM_SECRETS__STORE", "IMPERIUM_GITHUB__TOKEN_SOURCE"}
# Values that are a secret whatever the variable is called.
SECRET_VALUES = re.compile(
    r"(-----BEGIN [A-Z ]*PRIVATE KEY-----|\bgh[pousr]_[A-Za-z0-9]{20,}|\bsk-[A-Za-z0-9_-]{20,}|\bAKIA[0-9A-Z]{16}\b)"
)
INTERPOLATION = re.compile(r"\$\{?([A-Za-z_][A-Za-z0-9_]*)")

PREPARE = "prepare"
DAEMON = "imperium"
PREPARE_ENTRYPOINT = ["/usr/local/lib/imperium/prepare-volumes"]
PREPARE_CAPS = {"CHOWN", "FOWNER", "DAC_OVERRIDE"}
PREPARE_ENV = {"IMPERIUM_UID", "IMPERIUM_GID"}
# The setting an override could lower (the daemon reads the part after the prefix in any case) and
# the only value the check accepts for it.
TIER_VARIABLE = "IMPERIUM_ISOLATION__TIER"
TIER = "os"
# What `prepare` may mount: the daemon's own volumes and its socket folder.
PREPARE_TARGETS = {
    "/var/lib/imperium/config",
    "/var/lib/imperium/data",
    "/var/lib/imperium/cache",
    "/workspaces",
    "/models",
    "/home/imperium",
    "/run/imperium",
}
HOST_MODES = [
    ("pid", "host"),
    ("network_mode", "host"),
    ("userns_mode", "host"),
    ("ipc", "host"),
]
# Defaults for the variables the overrides require, so a file can be rendered with none set.
RENDER_ENV = {"LLAMACPP_MODEL": "model.gguf", "VLLM_MODEL": "model"}


def read_env(path: Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line and not line.startswith("#") and "=" in line:
            key, _, value = line.partition("=")
            values[key.strip()] = value.strip()
    return values


def render(files: list[Path]) -> dict:
    args = ["docker", "compose"]
    for path in files:
        args += ["-f", str(path)]
    args += ["config", "--format", "json"]
    env = {**RENDER_ENV, **os.environ}
    try:
        done = subprocess.run(args, capture_output=True, text=True, env=env, check=False)
    except FileNotFoundError as error:
        raise SystemExit(f"check-compose: docker is needed to render the files: {error}") from error
    if done.returncode != 0:
        print(f"check-compose: could not render {[p.name for p in files]}:\n{done.stderr}", file=sys.stderr)
        raise SystemExit(2)
    return json.loads(done.stdout)


def split_user(user: object) -> tuple[str, str]:
    text = "" if user is None else str(user)
    uid, _, gid = text.partition(":")
    return uid, gid


def is_root(user: object) -> bool:
    uid, _ = split_user(user)
    return uid in ("", "0", "root")


def environment_of(service: dict) -> dict[str, str]:
    env = service.get("environment") or {}
    if isinstance(env, list):
        return {item.partition("=")[0]: item.partition("=")[2] for item in env}
    return {key: "" if value is None else str(value) for key, value in env.items()}


def check_ports(name: str, service: dict, problems: list[str]) -> None:
    for port in service.get("ports") or []:
        host_ip = port.get("host_ip") if isinstance(port, dict) else None
        if host_ip not in LOOPBACK:
            published = port.get("published") if isinstance(port, dict) else port
            problems.append(
                f"{name}: publishes port {published} on {host_ip or 'every address'}; "
                "only a loopback host address is allowed"
            )


def check_mounts(name: str, service: dict, problems: list[str]) -> None:
    for volume in service.get("volumes") or []:
        source = str(volume.get("source", "")) if isinstance(volume, dict) else str(volume)
        target = str(volume.get("target", "")) if isinstance(volume, dict) else ""
        if "docker.sock" in source or "docker.sock" in target or re.search(r"/(var/)?run/docker\b", source):
            problems.append(f"{name}: mounts the Docker socket ({source or target})")
        kind = volume.get("type", "bind") if isinstance(volume, dict) else "bind"
        if name != PREPARE and kind == "bind" and source.rstrip("/") in SYSTEM_MOUNTS:
            problems.append(f"{name}: bind-mounts the host path {source}")


def check_secrets(name: str, service: dict, problems: list[str]) -> None:
    if service.get("env_file"):
        problems.append(f"{name}: uses env_file; secrets come only from Docker secrets files")
    for key, value in environment_of(service).items():
        if key in NOT_SECRETS:
            continue
        if SECRET_WORDS.search(key) and not key.endswith("_FILE"):
            problems.append(f"{name}: environment variable {key} looks like a secret; use a Docker secret")
        elif SECRET_VALUES.search(value):
            problems.append(f"{name}: environment variable {key} holds a secret-looking value")


def check_hardening(name: str, service: dict, problems: list[str]) -> None:
    if service.get("read_only") is not True:
        problems.append(f"{name}: read_only is not true")
    if [str(cap).upper() for cap in service.get("cap_drop") or []] != ["ALL"]:
        problems.append(f"{name}: cap_drop is not [ALL]")
    options = [str(option).replace("=", ":") for option in service.get("security_opt") or []]
    if "no-new-privileges:true" not in options:
        problems.append(f"{name}: security_opt lacks no-new-privileges:true")
    if service.get("privileged"):
        problems.append(f"{name}: privileged: true")
    for option in options:
        if option.startswith(("seccomp:unconfined", "apparmor:unconfined")):
            problems.append(f"{name}: security_opt {option} disables a confinement profile")
    if name == DAEMON and service.get("devices"):
        problems.append(f"{name}: maps host devices {service['devices']}")
    for key, bad in HOST_MODES:
        if service.get(key) == bad:
            problems.append(f"{name}: {key}: {bad}")
    if name != PREPARE:
        if is_root(service.get("user")):
            problems.append(f"{name}: runs as root or sets no user; only {PREPARE} may")
        if service.get("cap_add"):
            problems.append(f"{name}: adds capabilities {service['cap_add']}; only {PREPARE} may")


def check_isolation(name: str, service: dict, problems: list[str]) -> None:
    if name != DAEMON:
        return
    for key, value in environment_of(service).items():
        if key.upper() == TIER_VARIABLE and value != TIER:
            problems.append(f"{name}: {key} is {value!r}; the server's isolation tier must stay {TIER!r}")


def check_prepare(config: dict, problems: list[str]) -> None:
    services = config.get("services", {})
    prepare = services.get(PREPARE)
    daemon = services.get(DAEMON)
    if prepare is None:
        problems.append(f"{PREPARE}: the service is missing")
        return
    fixed = f"{PREPARE}:"
    if daemon is None:
        problems.append(f"{DAEMON}: the service is missing")
    else:
        if prepare.get("image") != daemon.get("image"):
            problems.append(f"{fixed} image differs from {DAEMON}'s")
        waits = (daemon.get("depends_on") or {}).get(PREPARE, {})
        if waits.get("condition") != "service_completed_successfully":
            problems.append(f"{DAEMON}: does not wait for {PREPARE} to complete successfully")
    uid, gid = split_user(prepare.get("user"))
    if uid not in ("0", "root") or gid not in ("", "0", "root"):
        problems.append(f"{fixed} user is not root (0:0)")
    if [str(cap).upper() for cap in prepare.get("cap_drop") or []] != ["ALL"]:
        problems.append(f"{fixed} cap_drop is not [ALL]")
    if {str(cap).upper() for cap in prepare.get("cap_add") or []} != PREPARE_CAPS:
        problems.append(f"{fixed} cap_add is not exactly {sorted(PREPARE_CAPS)}")
    if len(prepare.get("cap_add") or []) != len(PREPARE_CAPS):
        problems.append(f"{fixed} cap_add repeats or adds a capability")
    if prepare.get("network_mode") != "none":
        problems.append(f"{fixed} network_mode is not none")
    if prepare.get("networks"):
        problems.append(f"{fixed} is attached to a network")
    if prepare.get("secrets"):
        problems.append(f"{fixed} is given a secret")
    if prepare.get("ports"):
        problems.append(f"{fixed} publishes a port")
    if prepare.get("entrypoint") != PREPARE_ENTRYPOINT:
        problems.append(f"{fixed} entrypoint is not {PREPARE_ENTRYPOINT}")
    if prepare.get("command"):
        problems.append(f"{fixed} is given a command")
    if prepare.get("restart", "no") not in ("no", ""):
        problems.append(f"{fixed} restarts")
    extra_env = set(environment_of(prepare)) - PREPARE_ENV
    if extra_env:
        problems.append(f"{fixed} environment has {sorted(extra_env)} besides {sorted(PREPARE_ENV)}")
    for volume in prepare.get("volumes") or []:
        target = volume.get("target") if isinstance(volume, dict) else None
        if target not in PREPARE_TARGETS:
            problems.append(f"{fixed} mounts {target}, which is not one of the daemon's own volumes")
    for key in ("tmpfs", "devices", "extra_hosts", "dns", "sysctls", "cgroup_parent", "volumes_from"):
        if prepare.get(key):
            problems.append(f"{fixed} sets {key}")


def check_images(config: dict, pins: dict[str, str], problems: list[str]) -> None:
    runtimes = REPO / "runtimes"
    llama_ref = read_env(runtimes / "llama-cpp.env").get("LLAMA_CPP_REF", "")
    vllm_image = read_env(runtimes / "vllm.env").get("VLLM_DOCKER_IMAGE", "")
    image_build = pins.get("LLAMA_CPP_IMAGE_BUILD", "")
    for name, service in config.get("services", {}).items():
        image = str(service.get("image", ""))
        if name not in (DAEMON, PREPARE) and "@sha256:" not in image:
            problems.append(f"{name}: image {image} is not pinned by digest")
        base = image.split("@", 1)[0]
        if "ggml-org/llama.cpp" in base:
            want = f"server-cuda-{image_build}"
            if not base.endswith(f":{want}"):
                problems.append(f"{name}: image tag is not {want} (pins.env LLAMA_CPP_IMAGE_BUILD)")
            if not (llama_ref and image_build == llama_ref or build_number(image_build) >= build_number(llama_ref) > 0):
                problems.append(
                    f"{name}: LLAMA_CPP_IMAGE_BUILD {image_build} is not LLAMA_CPP_REF {llama_ref} or a later build"
                )
        if "vllm/vllm-openai" in base and base != vllm_image:
            problems.append(f"{name}: image {base} is not VLLM_DOCKER_IMAGE {vllm_image} in runtimes/vllm.env")


def build_number(ref: str) -> int:
    match = re.fullmatch(r"b(\d+)", ref)
    return int(match.group(1)) if match else 0


def check_sources(files: list[Path], problems: list[str]) -> None:
    for path in files:
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
            code = line.split("#", 1)[0]
            for name in INTERPOLATION.findall(code):
                if SECRET_WORDS.search(name) and name not in NOT_SECRETS:
                    problems.append(f"{path.name}:{number}: interpolates {name}, which looks like a secret")


def check_config(config: dict, pins: dict[str, str]) -> list[str]:
    problems: list[str] = []
    for name, service in config.get("services", {}).items():
        check_ports(name, service, problems)
        check_mounts(name, service, problems)
        check_secrets(name, service, problems)
        check_hardening(name, service, problems)
        check_isolation(name, service, problems)
    check_prepare(config, problems)
    check_images(config, pins, problems)
    return problems


def check_files(files: list[Path]) -> list[str]:
    problems = check_config(render(files), read_env(HERE / "pins.env"))
    check_sources(files, problems)
    return problems


def shipped_sets() -> list[list[Path]]:
    base = HERE / BASE
    sets = [[base]] + [[base, HERE / name] for name in OVERRIDES]
    sets.append([base] + [HERE / name for name in OVERRIDES])
    return sets


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("-f", dest="files", action="append", default=[], help="a compose file (repeatable)")
    parser.add_argument("--config", help="a rendered `docker compose config --format json` file")
    args = parser.parse_args(argv)

    failed = False
    if args.config:
        sets: list[tuple[str, list[str]]] = [
            (args.config, check_config(json.loads(Path(args.config).read_text("utf-8")), read_env(HERE / "pins.env")))
        ]
    else:
        file_sets = [[Path(f) for f in args.files]] if args.files else shipped_sets()
        sets = [(" + ".join(p.name for p in files), check_files(files)) for files in file_sets]
    for label, problems in sets:
        if problems:
            failed = True
            print(f"FAIL {label}")
            for problem in problems:
                print(f"  - {problem}")
        else:
            print(f"ok   {label}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
