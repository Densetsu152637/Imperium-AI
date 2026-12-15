import json
import os
import queue
import subprocess
import sys
import threading
from pathlib import Path

import pytest

SRC = str(Path(__file__).resolve().parent.parent / "src")


class Client:
    """Drives `python -m imperium_media` over real pipes; notifications queue up separately."""

    def __init__(self, output_dir: Path):
        self.output_dir = output_dir
        self.proc = subprocess.Popen(
            [sys.executable, "-B", "-m", "imperium_media", "--output-dir", str(output_dir)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env={"PYTHONPATH": SRC, "SYSTEMROOT": _systemroot()},
        )
        self.lines: queue.Queue = queue.Queue()
        self.notifications: list[dict] = []
        self.responses: dict = {}
        self._next = 0
        threading.Thread(target=self._pump, daemon=True).start()

    def _pump(self):
        for raw in self.proc.stdout:
            self.lines.put(json.loads(raw))
        self.lines.put(None)

    def send_raw(self, data: bytes):
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def send(self, method, params=None, *, notify=False):
        message = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        if not notify:
            self._next += 1
            message["id"] = self._next
        self.send_raw(json.dumps(message).encode() + b"\n")
        return message.get("id")

    def read(self, timeout=10):
        message = self.lines.get(timeout=timeout)
        assert message is not None, "the sidecar closed stdout"
        return message

    def reply(self, request_id, timeout=10):
        """The response to `request_id`; notifications met on the way are kept."""
        while request_id not in self.responses:
            message = self.read(timeout)
            if "method" in message:
                self.notifications.append(message)
            else:
                self.responses[message["id"]] = message
        return self.responses.pop(request_id)

    def call(self, method, params=None):
        return self.reply(self.send(method, params))

    def close(self):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=10)
        finally:
            if self.proc.poll() is None:
                self.proc.kill()
            self.proc.stdout.close()
            self.proc.stderr.close()


def _systemroot() -> str:
    return os.environ.get("SYSTEMROOT", "")


@pytest.fixture
def client(tmp_path):
    out = tmp_path / "out"
    out.mkdir()
    c = Client(out)
    yield c
    c.close()
