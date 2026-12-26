#!/usr/bin/env python3
"""Write a small deterministic color pattern for the isolated CI frame check."""

from __future__ import annotations

import hashlib
import os
import sys
from pathlib import Path

WIDTH = 640
HEIGHT = 360


def main() -> int:
    if len(sys.argv) != 2:
        raise SystemExit("usage: make_synthetic_ppm.py <output-under-RUNNER_TEMP>")
    runner_temp = os.environ.get("RUNNER_TEMP")
    if not runner_temp or not Path(runner_temp).is_dir():
        raise SystemExit("fixture generation is restricted to a GitHub runner temp directory")

    output = Path(sys.argv[1]).resolve()
    allowed_root = Path(runner_temp).resolve()
    if not output.is_relative_to(allowed_root) or output.exists():
        raise SystemExit("refusing a fixture path outside RUNNER_TEMP or an existing file")

    # The gradient repeats every 48 pixels. Rotate one period per half-row.
    colors = ((235, 45, 35), (25, 170, 235), (40, 210, 100), (235, 190, 25))
    period = 48
    ramps = [
        bytes(
            min(255, base + phase // divisor)
            for phase in range(period)
            for base, divisor in zip(color, (3, 4, 5))
        ) * (WIDTH // period + 2)
        for color in colors
    ]
    pixels = bytearray()
    for y in range(HEIGHT):
        pair = 2 if y >= HEIGHT // 2 else 0
        for side, (start, end) in enumerate(((0, WIDTH // 2), (WIDTH // 2, WIDTH))):
            offset = ((start + y) % period) * 3
            pixels.extend(ramps[pair + side][offset : offset + (end - start) * 3])

    payload = f"P6\n{WIDTH} {HEIGHT}\n255\n".encode("ascii") + pixels
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(payload)
    print(f"synthetic_fixture_size_bytes={len(payload)}")
    print(f"synthetic_fixture_sha256={hashlib.sha256(payload).hexdigest()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
