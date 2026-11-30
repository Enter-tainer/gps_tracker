"""Verify what the firmware stored against the track the emulator injected.

`extract_gpz.py` pulls the GPZ file off the emulated microSD card; this script
decodes it with the project's own GPZ decoder and compares every point with the
synthetic track `gen_nmea_script.py` replays (a straight line at 45 degrees from
(30.9074, 101.0) at 8 m/s, one sample per second).

Run:
    python verify_gpz.py out-110/track.gpz            # injected track default
    python verify_gpz.py out-110/track.gpz --count 108
"""

from __future__ import annotations

import argparse
import math
import re
import sys
from pathlib import Path

TOOLS_SRC = Path(__file__).resolve().parents[3] / "tools" / "src"
sys.path.insert(0, str(TOOLS_SRC))
from gps_tracker_tools import gps_format  # noqa: E402

LAT0, LON0 = 30.9074, 101.0
SPEED_MS = 8.0
COURSE = math.radians(45.0)
# The first NMEA sample reaches the firmware at t+2 s, and the fix tracker needs
# a GGA+RMC pair before the first point is logged.
FIRST_POINT_SAMPLE = 2


def injected(i: int) -> tuple[float, float]:
    dist = SPEED_MS * i
    lat = LAT0 + dist * math.cos(COURSE) / 111_320.0
    lon = LON0 + dist * math.sin(COURSE) / (111_320.0 * math.cos(math.radians(LAT0)))
    return lat, lon


_TRKPT = re.compile(r'<trkpt[^>]*lat="([-0-9.]+)"[^>]*lon="([-0-9.]+)"')


def gpx_track(path: Path) -> list[tuple[float, float]]:
    text = path.read_text(encoding="utf-8", errors="replace")
    return [(float(m.group(1)), float(m.group(2))) for m in _TRKPT.finditer(text)]


def metres(a: tuple[float, float], b: tuple[float, float]) -> float:
    dlat = (b[0] - a[0]) * 111_320.0
    dlon = (b[1] - a[1]) * 111_320.0 * math.cos(math.radians(a[0]))
    return math.hypot(dlat, dlon)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("gpz", type=Path)
    ap.add_argument("--count", type=int, default=0, help="injected sample count (0 = from the file)")
    ap.add_argument("--max-metres", type=float, default=3.0, help="allowed distance to the injected point")
    ap.add_argument("--gpx", type=Path, help="compare against this GPX track instead of the synthetic line")
    ap.add_argument("--skip", type=int, default=FIRST_POINT_SAMPLE,
                    help="GPX samples before the first logged point")
    args = ap.parse_args()

    track = gpx_track(args.gpx) if args.gpx else None
    records = gps_format.GpsFormatDecoder().decode_file(args.gpz.read_bytes())
    if not records:
        raise SystemExit("GPZ file decoded to no points")
    if track is not None and len(records) + args.skip > len(track):
        raise SystemExit(f"GPZ has {len(records)} points but the GPX only {len(track)}")

    worst = 0.0
    worst_at = 0
    for n, record in enumerate(records):
        data = record["data"]
        lat, lon = track[args.skip + n] if track is not None else injected(FIRST_POINT_SAMPLE + n)
        d = metres((lat, lon), (data["latitude"], data["longitude"]))
        if d > worst:
            worst, worst_at = d, n
        if n < 3 or n == len(records) - 1:
            print(
                f"#{n} ts={data['timestamp']} lat={data['latitude']:.5f} lon={data['longitude']:.5f} "
                f"alt={data['altitude']:.1f} dist={d:.2f} m"
            )

    print(f"{len(records)} points, worst offset {worst:.2f} m at #{worst_at}")
    if worst > args.max_metres:
        print("FAIL: stored track drifts from the injected track", file=sys.stderr)
        return 1
    print("PASS: stored GPZ matches the injected track")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())


