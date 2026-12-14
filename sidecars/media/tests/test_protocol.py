import hashlib
import struct
import wave

from imperium_media.errors import (
    CANCELLED,
    INVALID_REQUEST,
    NOT_LOADED,
    OUTPUT_OUTSIDE,
    PARSE_ERROR,
    UNKNOWN_PIPELINE,
)


def test_hello_and_list(client):
    hello = client.call("system.hello")["result"]
    assert hello["protocol"] == 1
    assert hello["device"] in {"cuda", "rocm", "mps", "cpu"}
    listed = client.call("pipelines.list")["result"]["pipelines"]
    by_id = {p["id"]: p for p in listed}
    assert by_id["fake-image"]["modality"] == "image"
    assert by_id["fake-speech"]["modality"] == "speech"
    for entry in listed:
        assert entry["vram_bytes"] >= 0 and entry["ram_bytes"] > 0 and entry["model"]


def test_image_job_with_progress(client):
    client.call("pipeline.load", {"pipeline": "fake-image"})
    reply = client.call(
        "job.run",
        {
            "pipeline": "fake-image",
            "job_id": "a",
            "output": "img/a.png",
            "params": {"width": 8, "height": 4, "seed": 3, "steps": 3},
        },
    )
    result = reply["result"]
    data = (client.output_dir / "img" / "a.png").read_bytes()
    assert data.startswith(b"\x89PNG\r\n\x1a\n")
    assert struct.unpack(">II", data[16:24]) == (8, 4)
    assert result["mime"] == "image/png"
    assert result["sha256"] == hashlib.sha256(data).hexdigest()
    progress = [n["params"] for n in client.notifications if n["method"] == "job.progress"]
    assert [p["job_id"] for p in progress] == ["a"] * 4
    fractions = [p["fraction"] for p in progress]
    assert fractions == sorted(fractions) and fractions[-1] == 1.0


def test_image_job_is_deterministic(client):
    client.call("pipeline.load", {"pipeline": "fake-image"})
    hashes = set()
    for n in range(2):
        job = {
            "pipeline": "fake-image",
            "job_id": f"d{n}",
            "output": f"d{n}.png",
            "params": {"seed": 9},
        }
        hashes.add(client.call("job.run", job)["result"]["sha256"])
    assert len(hashes) == 1


def test_wav_job(client):
    client.call("pipeline.load", {"pipeline": "fake-speech"})
    reply = client.call(
        "job.run",
        {
            "pipeline": "fake-speech",
            "job_id": "s",
            "output": "s.wav",
            "params": {"text": "hello", "seconds": 0.25},
        },
    )
    assert reply["result"]["mime"] == "audio/wav"
    with wave.open(str(client.output_dir / "s.wav")) as wav:
        assert wav.getnchannels() == 1 and wav.getframerate() == 16000
        assert wav.getnframes() == 4000


def test_cancel_slow_job(client):
    client.call("pipeline.load", {"pipeline": "fake-image"})
    run = client.send(
        "job.run",
        {
            "pipeline": "fake-image",
            "job_id": "slow",
            "output": "slow.png",
            "params": {"steps": 200, "step_delay_ms": 100},
        },
    )
    # The first progress notification proves the job is running before it is cancelled.
    while not any(n["method"] == "job.progress" for n in client.notifications):
        message = client.read()
        if "method" in message:
            client.notifications.append(message)
    assert client.call("job.cancel", {"job_id": "slow"})["result"] == {"cancelled": True}
    assert client.reply(run)["error"]["code"] == CANCELLED
    assert not (client.output_dir / "slow.png").exists()
    assert client.call("job.cancel", {"job_id": "slow"})["result"] == {"cancelled": False}


def test_output_outside_folder_is_rejected(client, tmp_path):
    client.call("pipeline.load", {"pipeline": "fake-image"})
    outside = tmp_path / "escape.png"
    for target in ("../escape.png", str(outside), "a/../../escape.png", "."):
        reply = client.call("job.run", {"pipeline": "fake-image", "job_id": "x", "output": target})
        assert reply["error"]["code"] == OUTPUT_OUTSIDE, target
    assert not outside.exists()


def test_output_through_symlink_is_rejected(client, tmp_path):
    outside = tmp_path / "elsewhere"
    outside.mkdir()
    link = client.output_dir / "link"
    try:
        link.symlink_to(outside, target_is_directory=True)
    except OSError:
        return  # no symlink privilege on this machine
    client.call("pipeline.load", {"pipeline": "fake-image"})
    reply = client.call(
        "job.run", {"pipeline": "fake-image", "job_id": "x", "output": "link/a.png"}
    )
    assert reply["error"]["code"] == OUTPUT_OUTSIDE
    assert not list(outside.iterdir())


def test_unknown_and_unloaded_pipeline(client):
    job = {"pipeline": "fake-image", "job_id": "u", "output": "u.png"}
    assert client.call("job.run", job)["error"]["code"] == NOT_LOADED
    job["pipeline"] = "nope"
    assert client.call("job.run", job)["error"]["code"] == UNKNOWN_PIPELINE
    client.call("pipeline.load", {"pipeline": "fake-image"})
    client.call("pipeline.unload", {"pipeline": "fake-image"})
    job["pipeline"] = "fake-image"
    assert client.call("job.run", job)["error"]["code"] == NOT_LOADED


def test_survives_malformed_lines(client):
    for bad in (b"{not json\n", b"\xff\xfe\n", b"[1,2]\n", b'{"jsonrpc":"2.0"}\n'):
        client.send_raw(bad)
    codes = [client.read()["error"]["code"] for _ in range(4)]
    assert codes == [PARSE_ERROR, PARSE_ERROR, INVALID_REQUEST, INVALID_REQUEST]
    assert client.call("system.hello")["result"]["protocol"] == 1


def test_survives_oversized_line(client):
    client.send_raw(b"x" * (2 * 1024 * 1024) + b"\n")
    assert client.read()["error"]["code"] == PARSE_ERROR
    assert client.call("pipelines.list")["result"]["pipelines"]


def test_unknown_method_and_bad_params(client):
    assert client.call("nope")["error"]["code"] == -32601
    assert client.call("pipeline.load", {"pipeline": 5})["error"]["code"] == -32602
    client.call("pipeline.load", {"pipeline": "fake-image"})
    bad = {"pipeline": "fake-image", "job_id": "b", "output": "b.png", "params": {"width": 0}}
    assert client.call("job.run", bad)["error"]["code"] == -32602


def test_stdout_carries_only_protocol(client):
    client.call("system.hello")
    client.close()
    assert client.proc.returncode == 0
    assert client.lines.get(timeout=5) is None
