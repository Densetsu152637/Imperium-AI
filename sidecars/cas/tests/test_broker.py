"""The front's broker client (`broker.py`) and `BrokerSpawner`, against a fake broker.

The fake broker speaks the broker's text lines over `os.pipe` pairs, so these tests run on every
OS; the real broker and its AppContainer are tested in `imperium-ipc` and `imperium-tools`
(`cargo test -p imperium-ipc confine`, `cargo test -p imperium-tools --test confine`). Worker
pipe "handles" here are file descriptors, opened by a test opener instead of `msvcrt`.
"""

import os
import subprocess
import threading

import pytest

from imperium_cas.broker import BrokerClient, BrokerWorker
from imperium_cas.pool import BrokerSpawner, Limits, Pool


class FakeBroker:
    """Reads requests from the front, answers them, and can announce a worker's exit."""

    def __init__(self):
        request_read, self.request_write = os.pipe()
        self.reply_read, reply_write = os.pipe()
        self.requests = os.fdopen(request_read, "rb")
        self.replies = os.fdopen(reply_write, "wb", buffering=0)
        self.seen: list[str] = []
        self.next = 1
        self.alive: set[str] = set()
        self.worker_pipes: dict[str, tuple[int, int]] = {}
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()

    def client(self) -> BrokerClient:
        return BrokerClient(
            os.fdopen(self.reply_read, "rb"),
            os.fdopen(self.request_write, "wb"),
            opener=lambda handle, writable: os.fdopen(handle, "wb" if writable else "rb"),
        )

    def say(self, line: str) -> None:
        self.replies.write((line + "\n").encode("ascii"))

    def serve(self) -> None:
        for raw in self.requests:
            line = raw.decode("ascii").rstrip("\n")
            self.seen.append(line)
            if line == "spawn":
                worker = f"w{self.next}"
                self.next += 1
                stdin_read, stdin_write = os.pipe()
                stdout_read, stdout_write = os.pipe()
                self.worker_pipes[worker] = (stdin_read, stdout_write)
                self.alive.add(worker)
                self.say(f"ok spawn {worker} {4000 + self.next} {stdin_write} {stdout_read}")
            elif line.startswith("arm ") and line[4:] in self.alive:
                self.say("ok arm")
            elif line.startswith("kill ") and line[5:] in self.alive:
                self.say("ok kill")
                self.exit(line[5:], 1, "killed")
            else:
                self.say("err no such worker")

    def exit(self, worker: str, code: int, why: str) -> None:
        self.alive.discard(worker)
        stdin_read, stdout_write = self.worker_pipes[worker]
        os.close(stdout_write)  # the worker's end of its stdout closes with it
        os.close(stdin_read)
        self.say(f"exit {worker} {code} {why}")


@pytest.fixture
def broker():
    fake = FakeBroker()
    client = fake.client()
    yield fake, client
    fake.replies.close()


def test_spawn_returns_a_worker_with_the_broker_issued_id_and_pid(broker):
    fake, client = broker
    worker = client.spawn()
    assert isinstance(worker, BrokerWorker)
    assert worker.id == "w1"
    assert worker.pid == 4002
    assert fake.seen == ["spawn"]
    worker.stdin.close()
    worker.stdout.close()


def test_requests_are_exactly_the_three_forms_the_broker_accepts(broker):
    fake, client = broker
    worker = client.spawn()
    client.request(f"arm {worker.id}")
    worker.kill()
    assert fake.seen == ["spawn", "arm w1", "kill w1"]


def test_a_request_over_64_bytes_is_never_sent(broker):
    fake, client = broker
    with pytest.raises(OSError, match="64 bytes"):
        client.request("arm w" + "1" * 80)
    assert fake.seen == []


def test_an_err_reply_is_an_error(broker):
    _, client = broker
    with pytest.raises(OSError, match="no such worker"):
        client.request("arm w99")


def test_an_exit_event_gives_the_code_and_the_reason(broker):
    fake, client = broker
    worker = client.spawn()
    assert worker.poll() is None
    with pytest.raises(subprocess.TimeoutExpired):
        worker.wait(0.05)
    fake.exit(worker.id, 1816, "cpu")
    assert worker.wait(5) == 1816
    assert worker.poll() == 1816
    assert worker.why() == "cpu"


def test_an_exit_event_between_a_request_and_its_reply_is_not_taken_for_the_reply(broker):
    fake, client = broker
    first = client.spawn()
    second = client.spawn()
    fake.exit(first.id, 0, "none")
    client.request(f"arm {second.id}")
    assert first.wait(5) == 0


def test_killing_a_worker_that_has_gone_is_not_an_error(broker):
    fake, client = broker
    worker = client.spawn()
    fake.exit(worker.id, 0, "none")
    worker.wait(5)
    worker.kill()  # the broker answers `err`; the worker is already gone


def test_a_closed_broker_fails_requests_and_waits(broker):
    fake, client = broker
    worker = client.spawn()
    fake.replies.close()
    with pytest.raises(OSError, match="closed"):
        worker.wait(5)
    with pytest.raises(OSError):
        client.request("spawn")


def test_a_timed_out_request_closes_the_client_so_a_late_reply_is_never_misread(
    broker, monkeypatch
):
    fake, client = broker
    monkeypatch.setattr("imperium_cas.broker.REPLY_TIMEOUT", 0.2)
    fake.alive.add("w9")
    fake.worker_pipes["w9"] = tuple(os.pipe())
    # A request the fake never answers: an unparseable form is answered `err`, so stall by
    # making the broker's reply arrive only after the client has given up.
    release = threading.Event()
    original = fake.say

    def late(line):
        release.wait(5)
        original(line)

    fake.say = late
    with pytest.raises(OSError, match="did not answer"):
        client.request("arm w9")
    fake.say = original
    release.set()
    with pytest.raises(OSError, match="closed"):
        client.request("arm w9")
    with pytest.raises(OSError):
        client.spawn()


def test_the_broker_value_in_the_environment_must_be_two_handles():
    for value in (None, "", "7", "a,b", "1,2,3"):
        env = {} if value is None else {"IMPERIUM_CAS_BROKER": value}
        with pytest.raises(OSError):
            BrokerClient.from_environment(env)


def test_the_spawner_arms_by_the_workers_id_and_reports_only_the_limits_it_knows(broker):
    fake, client = broker
    spawner = BrokerSpawner(client)
    worker = spawner.spawn(Limits())
    spawner.arm(worker)
    assert fake.seen == ["spawn", "arm w1"]
    fake.exit(worker.id, 1816, "cpu")
    status = worker.wait(5)
    assert spawner.exceeded(worker, status) == "cpu"
    spawner.release(worker)
    assert client.known_exit(worker.id) is None
    assert spawner.poller() is None
    other = spawner.spawn(Limits())
    fake.exit(other.id, 1, "wall")
    assert spawner.exceeded(other, other.wait(5)) is None  # the front's own wall clock reports it


def test_a_pool_over_the_spawner_maps_a_cpu_exit_to_the_limit_error(broker):
    fake, client = broker
    pool = Pool(BrokerSpawner(client))
    spawner = pool.spawner
    worker = spawner.spawn(Limits())
    fake.exit(worker.id, 1816, "cpu")
    run = pool.outcome(
        run=type("R", (), {"reason": None})(),
        reply=None,
        status=worker.wait(5),
        exceeded=spawner.exceeded(worker, 1816),
    )
    assert run["category"] == "limit" and run["limit"] == "cpu"
