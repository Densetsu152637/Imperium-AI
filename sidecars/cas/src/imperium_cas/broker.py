"""The front's side of the Windows broker (`imperium-ipc`'s `confine::Broker`).

Inside the AppContainer the front cannot start processes. The launcher (`imperium-core confine`)
runs a broker outside it and gives the front two pipe handles in `IMPERIUM_CAS_BROKER`
(`<reply handle>,<request handle>`, the values in this process). The wire is text lines:

- requests (at most 64 bytes): `spawn`, `arm <worker>` and `kill <worker>`; nothing in a request
  names a path, an argument, a variable or a limit (the broker decides all of them);
- one reply per request: `ok spawn <worker> <pid> <stdin handle> <stdout handle>`, `ok arm`,
  `ok kill` or `err <reason>`; the handles are the worker's pipe ends, already duplicated into
  this process;
- when a worker exits the broker sends `exit <worker> <code> <cpu|memory|wall|killed|none>`.

Any other request closes the pipe and the broker's launcher kills the server, so this module only
ever writes the three forms above.
"""

import os
import subprocess
import threading
from collections import deque

try:
    import msvcrt  # Windows only: the broker exists only there
except ImportError:  # pragma: no cover - other platforms never start a broker
    msvcrt = None

BROKER_ENV = "IMPERIUM_CAS_BROKER"
REPLY_TIMEOUT = 30.0  # a reply that takes longer means the broker is gone


def open_handle(handle: int, writable: bool):
    """A binary file on a handle value of this process (Windows)."""
    fd = msvcrt.open_osfhandle(handle, os.O_WRONLY if writable else os.O_RDONLY)
    return os.fdopen(fd, "wb" if writable else "rb")


class BrokerClient:
    """One connection to the broker. Requests are one at a time; a thread reads the replies and
    the exit events as they arrive, so a worker's exit is known whenever the broker saw it."""

    def __init__(self, replies, requests, opener=open_handle):
        self.replies = replies
        self.requests = requests
        self.opener = opener
        self.cond = threading.Condition()
        self.request_lock = threading.Lock()
        self.answers: deque[str] = deque()
        self.exits: dict[str, tuple[int, str]] = {}
        self.closed = False
        threading.Thread(target=self.read_loop, name="broker-replies", daemon=True).start()

    @classmethod
    def from_environment(cls, environ=None):
        """The client of the broker that started this process."""
        value = (os.environ if environ is None else environ).get(BROKER_ENV)
        if not value:
            raise OSError("no broker was given (the server is not started by the launcher)")
        try:
            replies, requests = (int(part) for part in value.split(","))
        except ValueError:
            raise OSError("the broker value is invalid") from None
        return cls(open_handle(replies, False), open_handle(requests, True))

    def read_loop(self) -> None:
        try:
            for raw in self.replies:
                line = raw.decode("ascii", "replace").rstrip("\r\n")
                with self.cond:
                    parts = line.split(" ")
                    if len(parts) == 4 and parts[0] == "exit" and parts[2].isdigit():
                        self.exits[parts[1]] = (int(parts[2]), parts[3])
                    else:
                        self.answers.append(line)
                    self.cond.notify_all()
        except (OSError, ValueError):
            pass
        finally:
            with self.cond:
                self.closed = True
                self.cond.notify_all()

    def request(self, line: str) -> list[str]:
        """Send one request and return the fields of its reply; `err` and a closed broker are
        `OSError`."""
        data = (line + "\n").encode("ascii")
        if len(data) > 64:
            raise OSError("a broker request is over 64 bytes")
        with self.request_lock:
            with self.cond:
                if self.closed:
                    raise OSError("the broker closed the pipe")
            try:
                self.requests.write(data)
                self.requests.flush()
            except (OSError, ValueError) as exc:
                raise OSError("the broker pipe is closed") from exc
            with self.cond:
                if not self.cond.wait_for(lambda: self.answers or self.closed, REPLY_TIMEOUT):
                    # A late reply must not be taken for the next request's: the broker is no
                    # longer trusted, so every later request fails.
                    self.closed = True
                    self.cond.notify_all()
                    raise OSError("the broker did not answer")
                if not self.answers:
                    raise OSError("the broker closed the pipe")
                reply = self.answers.popleft()
        fields = reply.split(" ")
        if fields[0] != "ok":
            raise OSError(reply)
        return fields

    def spawn(self) -> "BrokerWorker":
        fields = self.request("spawn")
        if len(fields) != 6 or fields[1] != "spawn":
            raise OSError("an unexpected spawn reply")
        _, _, worker_id, pid, stdin, stdout = fields
        return BrokerWorker(
            self,
            worker_id,
            int(pid),
            self.opener(int(stdin), True),
            self.opener(int(stdout), False),
        )

    def exit_of(self, worker_id: str, timeout: float | None = None):
        """The worker's `(exit code, reason)`, waiting up to `timeout` (`None`: for ever). A
        broker that went away counts as the worker's end with no known code."""
        with self.cond:
            self.cond.wait_for(lambda: worker_id in self.exits or self.closed, timeout)
            return self.exits.get(worker_id)

    def known_exit(self, worker_id: str):
        with self.cond:
            return self.exits.get(worker_id)

    def forget(self, worker_id: str) -> None:
        with self.cond:
            self.exits.pop(worker_id, None)


class BrokerWorker:
    """A worker the broker started, shaped like `subprocess.Popen` for `Pool`."""

    def __init__(self, client: BrokerClient, worker_id: str, pid: int, stdin, stdout):
        self.client = client
        self.id = worker_id
        self.pid = pid
        self.stdin = stdin
        self.stdout = stdout

    def kill(self) -> None:
        """Ask the broker to kill it; a worker that has gone already is not an error."""
        try:
            self.client.request(f"kill {self.id}")
        except OSError:
            pass

    def poll(self) -> int | None:
        known = self.client.known_exit(self.id)
        return None if known is None else known[0]

    def wait(self, timeout: float | None = None) -> int:
        known = self.client.exit_of(self.id, timeout)
        if known is None:
            if self.client.closed:
                raise OSError("the broker closed the pipe before the worker's exit was reported")
            raise subprocess.TimeoutExpired(f"worker {self.id}", timeout)
        return known[0]

    def why(self) -> str | None:
        known = self.client.known_exit(self.id)
        return None if known is None else known[1]
