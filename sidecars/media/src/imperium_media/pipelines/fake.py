"""The `fake` pipelines: deterministic PNG and WAV output, standard library only.

Every test runs against these. The same parameters always produce the same bytes.
"""

import hashlib
import io
import math
import struct
import threading
import wave
import zlib

from imperium_media.errors import INVALID_PARAMS, RpcError

MAX_SIDE = 1024
MAX_STEPS = 1000
MAX_SECONDS = 30.0
SAMPLE_RATE = 16000

# id -> (modality, model, vram_bytes, ram_bytes)
DECLARED = {
    "fake-image": ("image", "fake", 0, 16 * 1024 * 1024),
    "fake-speech": ("speech", "fake", 0, 16 * 1024 * 1024),
}


def _int(params: dict, key: str, default: int, low: int, high: int) -> int:
    value = params.get(key, default)
    if isinstance(value, bool) or not isinstance(value, int) or not low <= value <= high:
        raise RpcError(INVALID_PARAMS, f"{key} must be an integer in {low}..{high}")
    return value


def _chunk(kind: bytes, body: bytes) -> bytes:
    crc = zlib.crc32(kind + body) & 0xFFFFFFFF
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", crc)


def make_png(width: int, height: int, seed: int) -> bytes:
    """A width x height RGB gradient shifted by `seed`."""
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        for x in range(width):
            rows += bytes(((x + seed) % 256, (y + seed * 3) % 256, (x + y + seed * 7) % 256))
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _chunk(b"IHDR", header)
        + _chunk(b"IDAT", zlib.compress(bytes(rows)))
        + _chunk(b"IEND", b"")
    )


def make_wav(text: str, seconds: float, seed: int) -> bytes:
    """A mono 16-bit sine whose pitch comes from the text and seed."""
    digest = hashlib.sha256(f"{seed}:{text}".encode()).digest()
    frequency = 200 + digest[0] * 2
    count = int(SAMPLE_RATE * seconds)
    frames = b"".join(
        struct.pack("<h", int(12000 * math.sin(2 * math.pi * frequency * i / SAMPLE_RATE)))
        for i in range(count)
    )
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(SAMPLE_RATE)
        out.writeframes(frames)
    return buffer.getvalue()


class FakePipelines:
    """Runs `fake-image` and `fake-speech` jobs; `step_delay_ms` slows one enough to cancel."""

    def list(self) -> list[dict]:
        return [
            {
                "id": name,
                "modality": modality,
                "model": model,
                "vram_bytes": vram,
                "ram_bytes": ram,
            }
            for name, (modality, model, vram, ram) in DECLARED.items()
        ]

    def run(self, pipeline: str, params: dict, cancel: threading.Event, progress) -> tuple:
        """Return `(bytes, mime)`. Calls `progress(fraction, stage)`; raises `Cancelled`."""
        steps = _int(params, "steps", 4, 1, MAX_STEPS)
        delay = _int(params, "step_delay_ms", 0, 0, 10_000) / 1000
        seed = _int(params, "seed", 0, 0, 2**31 - 1)
        if pipeline == "fake-image":
            width = _int(params, "width", 64, 1, MAX_SIDE)
            height = _int(params, "height", 64, 1, MAX_SIDE)
        else:
            text = params.get("text")
            if not isinstance(text, str) or not text or len(text) > 10_000:
                raise RpcError(INVALID_PARAMS, "text must be a non-empty string")
            seconds = params.get("seconds", 0.5)
            if (
                isinstance(seconds, bool)
                or not isinstance(seconds, int | float)
                or not 0 < seconds <= MAX_SECONDS
            ):
                raise RpcError(INVALID_PARAMS, f"seconds must be a number in 0..{MAX_SECONDS}")
        for step in range(steps):
            if cancel.wait(delay):
                raise Cancelled
            progress(step / steps, "denoise" if pipeline == "fake-image" else "synthesize")
        if cancel.is_set():
            raise Cancelled
        progress(1.0, "encode")
        if pipeline == "fake-image":
            return make_png(width, height, seed), "image/png"
        return make_wav(text, float(seconds), seed), "audio/wav"


class Cancelled(Exception):
    """The job's cancel flag was set."""


__all__ = ["Cancelled", "FakePipelines", "make_png", "make_wav"]
