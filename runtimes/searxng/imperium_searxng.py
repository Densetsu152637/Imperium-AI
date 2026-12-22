# SPDX-License-Identifier: MIT
# Stays MIT (see LICENSE-MIT here): it runs in process with AGPL-3.0 code.
"""Imperium's launcher for the managed, loopback-only SearXNG instance.

Run by its absolute path, under the venv's Python in isolated mode:

    <venv python> -I imperium_searxng.py --serve granian|waitress --port <p> --imperium-launch <id>

It wraps ``searx.webapp:app`` in a gate and modifies no SearXNG file. Before SearXNG sees a
request the gate:

* answers 404 to everything but ``GET /healthz``, ``/search``, ``/config`` and its own
  ``GET /imperium/suspensions``;
* answers 403 to a ``Host`` other than exactly ``127.0.0.1:<port>`` and to any request that
  carries an ``Origin`` or ``Sec-Fetch-Site`` header;
* answers 401 to a missing or wrong ``X-Imperium-Search-Token`` (compared in constant time) on
  everything but ``/healthz``.

The environment supplies ``SEARXNG_SETTINGS_PATH``, ``SEARXNG_SECRET`` and
``IMPERIUM_SEARCH_TOKEN``; none is ever written to disk. ``--imperium-launch`` is a marker the
daemon finds in the command line; the launcher accepts it and otherwise ignores it.

Standard library only: it must import before SearXNG does.

Before the real install lands, remove: the `IMPERIUM_SPIKE_NO_WORKING_DIR` switch in `_serve_granian`
(the spike showed which import mechanism a worker needs), and the `pwd` stub once the pinned
commit's `searx/valkeydb.py` no longer imports `pwd` at module level.
"""

import os
import sys

# `-I` puts neither the working folder nor the script's folder on sys.path, so the launcher
# inserts its own folder before it imports anything of its own, in the main process and (because
# this module is imported by name) in every worker the server spawns.
_HERE = os.path.dirname(os.path.abspath(__file__))
if not sys.path or sys.path[0] != _HERE:
    sys.path.insert(0, _HERE)

import argparse  # noqa: E402
import hmac  # noqa: E402
import json  # noqa: E402
import pathlib  # noqa: E402
import threading  # noqa: E402
import types  # noqa: E402

LOOPBACK = "127.0.0.1"
TOKEN_HEADER = "HTTP_X_IMPERIUM_SEARCH_TOKEN"
ALLOWED_PATHS = frozenset({"/healthz", "/search", "/config", "/imperium/suspensions"})
PORT_ENV = "IMPERIUM_SEARCH_PORT"
TOKEN_ENV = "IMPERIUM_SEARCH_TOKEN"


def install_pwd_stub():
    """Stand in a `pwd` module on Windows, where upstream's `searx.valkeydb` imports it.

    It is only called when a Valkey connection fails; with Valkey off it never is. The stub
    raises if used, so a real use fails loudly.
    """
    if sys.platform != "win32" or "pwd" in sys.modules:
        return
    stub = types.ModuleType("pwd")

    def _unavailable(*_args, **_kwargs):
        raise RuntimeError("pwd is not available on Windows (Imperium launcher stub)")

    stub.getpwuid = _unavailable
    stub.getpwnam = _unavailable
    stub.getpwall = _unavailable
    sys.modules["pwd"] = stub


def _respond(start_response, status, body, content_type="text/plain; charset=utf-8"):
    start_response(
        status,
        [
            ("Content-Type", content_type),
            ("Content-Length", str(len(body))),
            ("Cache-Control", "no-store"),
        ],
    )
    return [body]


def _suspensions():
    """Each suspended engine's remaining seconds and upstream's reason text, in-process."""
    from timeit import default_timer

    from searx.search.processors import PROCESSORS

    now = default_timer()
    out = {}
    for name, processor in list(PROCESSORS.items()):
        status = processor.suspended_status
        remaining = status.suspend_end_time - now
        if remaining > 0:
            out[name] = {"remaining_s": int(remaining) + 1, "reason": str(status.suspend_reason)}
    return out


class Gate:
    """A WSGI wrapper that loads `searx.webapp` on first use and guards every request."""

    def __init__(self):
        self._inner = None
        self._lock = threading.Lock()

    def load(self):
        if self._inner is None:
            with self._lock:
                if self._inner is None:
                    install_pwd_stub()
                    from searx.webapp import app as searx_app

                    self._inner = searx_app
        return self._inner

    def __call__(self, environ, start_response):
        path = environ.get("PATH_INFO", "")
        if environ.get("REQUEST_METHOD") != "GET" or path not in ALLOWED_PATHS:
            return _respond(start_response, "404 Not Found", b"not found")

        port = os.environ.get(PORT_ENV, "")
        if (
            not port
            or environ.get("HTTP_HOST") != f"{LOOPBACK}:{port}"
            or "HTTP_ORIGIN" in environ
            or "HTTP_SEC_FETCH_SITE" in environ
        ):
            return _respond(start_response, "403 Forbidden", b"forbidden")

        if path != "/healthz":
            expected = os.environ.get(TOKEN_ENV, "").encode()
            given = environ.get(TOKEN_HEADER, "").encode()
            if not expected or not hmac.compare_digest(expected, given):
                return _respond(start_response, "401 Unauthorized", b"unauthorized")

        if path == "/imperium/suspensions":
            self.load()
            body = json.dumps(_suspensions()).encode()
            return _respond(start_response, "200 OK", body, "application/json")

        return self.load()(environ, start_response)


app = Gate()

# Nothing loads at import: SearXNG loads on the first request (`/healthz` included, so a healthy
# answer means it has loaded), and Granian's parent process never imports it.


def _serve_granian(port):
    from granian import Granian

    try:
        from granian.constants import Interfaces

        interface = Interfaces.WSGI
    except ImportError:  # an older Granian takes the string
        interface = "wsgi"
    Granian(
        "imperium_searxng:app",
        address=LOOPBACK,
        port=port,
        interface=interface,
        workers=1,
        blocking_threads=4,
        # Spike only: to record which mechanism lets a worker import this module under
        # `-I`; the real install removes the switch.
        working_dir=None if os.environ.get("IMPERIUM_SPIKE_NO_WORKING_DIR") else pathlib.Path(_HERE),
    ).serve()


def _serve_waitress(port):
    import waitress

    waitress.serve(app, host=LOOPBACK, port=port, threads=4)


def main(argv=None):
    parser = argparse.ArgumentParser(description="Imperium's SearXNG launcher")
    parser.add_argument("--serve", choices=["granian", "waitress"], required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--imperium-launch", dest="launch_id", default="")
    args = parser.parse_args(argv)

    for name in ("SEARXNG_SETTINGS_PATH", "SEARXNG_SECRET", TOKEN_ENV):
        if not os.environ.get(name):
            parser.error(f"{name} is not set")

    os.environ[PORT_ENV] = str(args.port)
    # The server's workers import this module by name, from this folder.
    os.chdir(_HERE)
    if args.serve == "granian":
        _serve_granian(args.port)
    else:
        _serve_waitress(args.port)


if __name__ == "__main__":
    main()
