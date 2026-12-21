"""Line-delimited JSON-RPC 2.0 framing: one JSON object per line, UTF-8, `\\n` terminated.

Writes are ASCII-escaped, so a message never contains a raw newline. Reads are capped before
parsing: a line over `LINE_CAP` is discarded to its newline and reported as a framing error, so a
hostile or broken peer costs bounded memory.
"""

import json
import threading

LINE_CAP = 1024 * 1024


class FrameError(Exception):
    """A line that is over the cap, not UTF-8, or not JSON."""


def read_message(stream):
    """Return the next parsed line, `None` at end of stream; raise `FrameError` for a bad line.

    Blank lines are skipped. After a `FrameError` the stream is positioned at the next line.
    """
    while True:
        line = stream.readline(LINE_CAP + 1)
        if not line:
            return None
        if not line.endswith(b"\n") and len(line) > LINE_CAP:
            while line and not line.endswith(b"\n"):
                line = stream.readline(LINE_CAP)
            raise FrameError(f"a line is over the cap of {LINE_CAP} bytes")
        if not line.strip():
            continue
        try:
            return json.loads(line.decode("utf-8"))
        except (UnicodeDecodeError, ValueError, RecursionError) as exc:
            raise FrameError(f"a line is not valid JSON: {exc}") from None


class Writer:
    """Serialises whole lines from several threads onto one stream."""

    def __init__(self, stream):
        self._stream = stream
        self._lock = threading.Lock()

    def send(self, message: dict) -> None:
        data = json.dumps(message, ensure_ascii=True, separators=(",", ":")).encode("ascii")
        with self._lock:
            self._stream.write(data + b"\n")
            self._stream.flush()
