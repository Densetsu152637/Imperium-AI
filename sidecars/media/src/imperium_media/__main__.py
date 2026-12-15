"""Entry point: `python -m imperium_media --output-dir DIR`."""

import argparse
import sys

from imperium_media.server import Server


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="imperium_media")
    parser.add_argument(
        "--output-dir",
        required=True,
        help="the only folder jobs may write into; the daemon names it",
    )
    args = parser.parse_args(argv)
    # Stdout carries the protocol and nothing else: a stray print goes to stderr instead.
    out = sys.stdout.buffer
    sys.stdout = sys.stderr
    Server(sys.stdin.buffer, out, args.output_dir).serve()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
