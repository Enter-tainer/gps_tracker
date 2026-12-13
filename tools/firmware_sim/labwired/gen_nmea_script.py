"""Generate a LabWired test script that replays a GPS track into the firmware's
GNSS UART as NMEA, one position per virtual second.

Two sources:
  * `--gpx FILE`  — a real track (the acceptance criterion's comparison case)
  * otherwise      — a synthetic straight line at a constant speed

The script delivers `$GPGGA` + `$GPRMC` per second through the test runner's
`uart_injections:` (schema_version 1.2), which pushes the bytes into the named
UART's RX queue at a virtual-cycle trigger. Cycles are derived from `--cpu-hz`
(the nRF52840 runs at 64 MHz), so one second of track is 64_000_000 cycles.

All sentences are deterministic (fixed 120000.00 UTC time, 150526 date) so the
same GPX always produces the same script bytes.

Usage:
    python gen_nmea_script.py --out track.yaml --seconds 30
    python gen_nmea_script.py --out track.yaml --gpx alpine.gpx --every 1
"""
from __future__ import annotations

import argparse
import datetime as dt
import math
import re
import sys
from pathlib import Path

CPU_HZ_DEFAULT = 64_000_000


def nmea(body: str) -> str:
    """Wrap a payload with `$`, the XOR checksum and CRLF."""
    checksum = 0
    for ch in body:
        checksum ^= ord(ch)
    return f"${body}*{checksum:02X}\r\n"


def ddmm(value: float, pos: str = "N", neg: str = "S") -> tuple[str, str]:
    """Decimal degrees -> (DDMM.MMMM, hemisphere) for NMEA."""
    hemi = pos if value >= 0 else neg
    value = abs(value)
    deg = int(value)
    minutes = (value - deg) * 60.0
    return f"{deg:02d}{minutes:07.4f}", hemi


def date_for(base: str, days: int) -> str:
    """RMC date (`ddmmyy`) `days` after the base date, so a track can cross UTC midnight."""
    y, m, d = int(base[4:6]) + 2000, int(base[2:4]), int(base[0:2])
    shifted = dt.date(y, m, d) + dt.timedelta(days=days)
    return f"{shifted.day:02d}{shifted.month:02d}{shifted.year % 100:02d}"


def utc_hms(seconds: int) -> str:
    """NMEA time-of-day for `seconds` after midnight (UTC)."""
    h, rem = divmod(seconds % 86400, 3600)
    m, s = divmod(rem, 60)
    return f"{h:02d}{m:02d}{s:02d}.00"


def gga(
    lat: float,
    lon: float,
    alt_m: float,
    fix: int,
    sats: int,
    t: int = 43200,
    hdop: float = 1.0,
) -> str:
    lat_s, ns = ddmm(lat, "N", "S")
    lon_s, ew = ddmm(lon, "E", "W")
    body = (
        f"GPGGA,{utc_hms(t)},{lat_s},{ns},{lon_s},{ew},{fix},{sats:02d},{hdop:.1f},"
        f"{alt_m:.1f},M,0.0,M,,"
    )
    return nmea(body)


def pqtmepe(epe_2d: float | None) -> str:
    if epe_2d is not None:
        return nmea(
            f"PQTMEPE,2,{epe_2d:.2f},{epe_2d:.2f},{epe_2d:.2f},{epe_2d:.2f},{epe_2d:.2f}"
        )
    return nmea("PQTMEPE,2,,,,,")


def _parse_ranges(spec: str) -> list[tuple[int, int]]:
    ranges: list[tuple[int, int]] = []
    for part in spec.split(","):
        part = part.strip()
        if not part:
            continue
        start_s, end_s = part.split(":", 1)
        ranges.append((int(start_s), int(end_s)))
    return ranges


def _parse_speed_steps(spec: str) -> list[tuple[int, float]]:
    steps: list[tuple[int, float]] = []
    for part in spec.split(","):
        part = part.strip()
        if not part:
            continue
        idx_s, spd_s = part.split(":", 1)
        steps.append((int(idx_s), float(spd_s)))
    steps.sort(key=lambda item: item[0])
    return steps


def rmc(
    lat: float,
    lon: float,
    speed_kn: float,
    course_deg: float,
    fix: int,
    t: int = 43200,
    date: str = "150526",
) -> str:
    lat_s, ns = ddmm(lat, "N", "S")
    lon_s, ew = ddmm(lon, "E", "W")
    status = "A" if fix else "V"
    body = (
        f"GPRMC,{utc_hms(t)},{status},{lat_s},{ns},{lon_s},{ew},"
        f"{speed_kn:.1f},{course_deg:.1f},{date},,,A"
    )
    return nmea(body)


def gsv(used: int, snr: int = 0) -> str:
    """One GSV sentence with `used` satellites.

    With `snr = 0` the SNRs are comfortably strong (the 8 s sky sniff sees sky).
    A positive `snr` pins the first satellite's SNR and steps down, so the
    sniff sees a weak sky (`snr=10` is below the 22 dB strong threshold).
    """
    if used <= 0:
        # Empty sky: report no satellite at all. Four satellites with a strong
        # SNR still count as "sky visible" and keep a search alive, which is the
        # opposite of what a no-sky dropout must produce.
        return nmea("GPGSV,1,1,00")
    if snr:
        s = [max(0, snr - 2 * i) for i in range(4)]
    else:
        s = [30 + used * 5, 28 + used * 5, 26 + used * 5, 24 + used * 5]
    body = (
        f"GPGSV,1,1,{used:02d},"
        f"01,000,070,{s[0]},"
        f"02,045,068,{s[1]},"
        f"03,060,066,{s[2]},"
        f"04,075,064,{s[3]}"
    )
    return nmea(body)


def synthetic_track(
    seconds: int,
    lat0: float,
    lon0: float,
    speed_ms: float,
    course_deg: float,
    speed_steps: list[tuple[int, float]] | None = None,
):
    rad = math.radians(course_deg)
    dlat_per_m = 1.0 / 111_320.0
    dlon_per_m = 1.0 / (111_320.0 * math.cos(math.radians(lat0)))
    dist = 0.0
    cur_speed = speed_ms
    steps = speed_steps or []
    for i in range(seconds):
        for step_idx, step_speed in steps:
            if i >= step_idx:
                cur_speed = step_speed
        yield (
            i,
            lat0 + dist * math.cos(rad) * dlat_per_m,
            lon0 + dist * math.sin(rad) * dlon_per_m,
            cur_speed,
        )
        dist += cur_speed


_GPX_TRKPT = re.compile(r"<trkpt[^>]*lat=\"([-0-9.]+)\"[^>]*lon=\"([-0-9.]+)\"[^>]*>(?:(?!</trkpt>).)*?</trkpt>", re.S)
_GPX_ELE = re.compile(r"<ele>([-0-9.]+)</ele>")


def gpx_track(path: Path, every: int):
    text = path.read_text(encoding="utf-8", errors="replace")
    idx = 0
    for m in _GPX_TRKPT.finditer(text):
        block = m.group(0)
        ele = _GPX_ELE.search(block)
        if idx % every == 0:
            yield (idx, float(m.group(1)), float(m.group(2)), float(ele.group(1)) if ele else 0.0)
        idx += 1


def build_script(
    *,
    out: Path,
    firmware: str,
    system: str,
    cpu_hz: int,
    seconds: int | None,
    gpx: Path | None,
    every: int,
    lat0: float,
    lon0: float,
    speed_ms: float,
    course_deg: float,
    alt_m: float,
    fix_from_s: int,
    sats: int,
    hdop: float = 1.0,
    start_s: int = 43200,
    date: str = "150526",
    force_fix: int | None = None,
    snr: int = 0,
    indoor_until: int = -1,
    pqtmepe_good_until: int = -1,
    pqtmepe_bad_from: int = -1,
    dropout_ranges: str = "",
    speed_after: str = "",
    jump_at: int = -1,
    jump_s: int = 0,
    tail_s: int = 0,
) -> int:
    lines: list[str] = [
        'schema_version: "1.2"',
        "# Generated by gen_nmea_script.py — do not edit by hand.",
        "inputs:",
        f'  firmware: "{firmware}"',
        f'  system: "{system}"',
        "limits:",
        "  max_steps: 5000000000",
        f"  max_cycles: {0}  # filled in below",
        "  wall_time_ms: 600000",
        "uart_injections:",
    ]

    dropouts = _parse_ranges(dropout_ranges)
    speed_steps = _parse_speed_steps(speed_after)

    samples = 0
    if gpx is not None:
        points = [
            (idx, lat, lon, alt, speed_ms)
            for idx, lat, lon, alt in gpx_track(gpx, every)
        ]
    else:
        points = [
            (i, lat, lon, alt_m, spd)
            for i, lat, lon, spd in synthetic_track(
                seconds or 30, lat0, lon0, speed_ms, course_deg, speed_steps
            )
        ]
    if not points:
        raise SystemExit("no track points")

    for i, entry in enumerate(points):
        _, lat, lon, alt, sample_speed = entry
        cycle = (i + 2) * cpu_hz  # let the L76K baud upgrade finish first
        absolute_s = start_s + i + (jump_s if jump_at >= 0 and i >= jump_at else 0)
        day, tod = divmod(absolute_s, 86400)

        sample_snr = snr
        sample_sats = sats
        if indoor_until >= 0:
            if i < indoor_until:
                fix_flag = 0
                sample_snr = snr
            else:
                fix_flag = 1
                sample_snr = 0
        else:
            fix_flag = force_fix if force_fix is not None else (1 if i >= fix_from_s else 0)

        if any(lo <= i < hi for lo, hi in dropouts):
            fix_flag = 0
            sample_sats = 0

        payload = gga(lat, lon, alt, fix_flag, sample_sats, tod, hdop=hdop)
        payload += rmc(
            lat,
            lon,
            sample_speed * 1.94384,
            course_deg,
            fix_flag,
            tod,
            date_for(date, day),
        )
        if pqtmepe_good_until >= 0 and i < pqtmepe_good_until:
            payload += pqtmepe(5.0)
        elif pqtmepe_bad_from >= 0 and i >= pqtmepe_bad_from:
            payload += pqtmepe(25.0 if i < pqtmepe_bad_from + 5 else None)
        if i % 5 == 0:
            payload += gsv(sample_sats, sample_snr)
        # Fill the UARTE EasyDMA RX buffer exactly: a full buffer raises ENDRX on
        # real silicon, whereas a short burst relies on the RXTO timeout that the
        # driver produces through PPI + TIMER1. Padding with real (parseable)
        # GSV sentences keeps every byte valid NMEA.
        while len(payload) < 512:
            payload += gsv(sample_sats, sample_snr)
        escaped = payload.replace("\\", "\\\\").replace('"', '\\"').replace("\r", "\\r").replace("\n", "\\n")
        lines.append("  - uart: \"uart0\"")
        lines.append(f'    bytes: "{escaped}"')
        lines.append(f"    trigger: !after_cycles {{ cycles: {cycle} }}")
        samples += 1

    # `tail_s` keeps emulated time running after the last sentence: the GNSS
    # session ends when the fix goes stale, and that is what flushes the GPZ
    # cache to the card (and rotates the log file at a date change).
    total_cycles = (max(1, samples) + 2 + tail_s) * cpu_hz
    lines[lines.index(f"  max_cycles: {0}  # filled in below")] = (
        f"  max_cycles: {total_cycles + cpu_hz}"
    )
    lines += [
        "assertions:",
        "  - expected_stop_reason: max_cycles",
        "  - fidelity_clean: true",
        "",
    ]
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(lines), encoding="utf-8", newline="\n")
    print(f"{out}: {samples} seconds of track, {total_cycles} cycles")
    return samples


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--firmware", default="../../../firmware/target-sim/thumbv7em-none-eabihf/release/gps-tracker-firmware")
    ap.add_argument("--system", default="traceveil-v2.yaml")
    ap.add_argument("--cpu-hz", type=int, default=CPU_HZ_DEFAULT)
    ap.add_argument("--seconds", type=int, default=30)
    ap.add_argument("--gpx", type=Path)
    ap.add_argument("--every", type=int, default=1, help="use every Nth GPX point")
    ap.add_argument("--lat0", type=float, default=30.9074)
    ap.add_argument("--lon0", type=float, default=101.0)
    ap.add_argument("--speed-ms", type=float, default=8.0)
    ap.add_argument("--course-deg", type=float, default=45.0)
    ap.add_argument("--alt-m", type=float, default=3600.0)
    ap.add_argument("--fix-from-s", type=int, default=2)
    ap.add_argument("--sats", type=int, default=8)
    ap.add_argument("--hdop", type=float, default=1.0, help="GGA HDOP value")
    ap.add_argument("--only", choices=["all", "gga", "rmc", "gsv", "gga+rmc"], default="all",
                    help="which sentence families to inject (bisect aid)")
    ap.add_argument("--count", type=int, default=0, help="limit the number of samples (0 = all)")
    ap.add_argument("--start-s", type=int, default=43200, help="UTC seconds of day for the first sample")
    ap.add_argument("--date", default="150526", help="RMC date, ddmmyy")
    ap.add_argument("--fix", choices=["auto", "valid", "invalid"], default="auto",
                    help="force fix validity instead of --fix-from-s")
    ap.add_argument("--snr", type=int, default=0,
                    help="pin the GSV SNR base (0 = strong sky); weak values exercise the indoor path")
    ap.add_argument("--indoor-until", type=int, default=-1,
                    help="keep fix invalid with --snr until sample index N, then switch to strong sky + valid fix")
    ap.add_argument("--pqtmepe-good-until", type=int, default=-1,
                    help="append good $PQTMEPE (2D=5.0m) for sample indices < N")
    ap.add_argument("--pqtmepe-bad-from", type=int, default=-1,
                    help="append degraded/empty $PQTMEPE from sample index N onward")
    ap.add_argument("--dropout-ranges", default="",
                    help="comma-separated start:end sample intervals with fix=0, sats=0")
    ap.add_argument("--speed-after", default="",
                    help="comma-separated idx:speed_ms steps overriding speed from sample idx")
    ap.add_argument("--jump-at", type=int, default=-1,
                    help="from this sample on, shift the NMEA time-of-day (see --jump-s)")
    ap.add_argument("--jump-s", type=int, default=0, help="seconds to shift for --jump-at")
    ap.add_argument("--tail-s", type=int, default=0,
                    help="extra emulated seconds after the last sentence (lets the session end and flush)")
    args = ap.parse_args()

    build_script(
        out=args.out,
        firmware=args.firmware,
        system=args.system,
        cpu_hz=args.cpu_hz,
        seconds=args.seconds,
        gpx=args.gpx,
        every=args.every,
        lat0=args.lat0,
        lon0=args.lon0,
        speed_ms=args.speed_ms,
        course_deg=args.course_deg,
        alt_m=args.alt_m,
        fix_from_s=args.fix_from_s,
        sats=args.sats,
        hdop=args.hdop,
        start_s=args.start_s,
        date=args.date,
        force_fix=None if args.fix == "auto" else (1 if args.fix == "valid" else 0),
        snr=args.snr,
        indoor_until=args.indoor_until,
        pqtmepe_good_until=args.pqtmepe_good_until,
        pqtmepe_bad_from=args.pqtmepe_bad_from,
        dropout_ranges=args.dropout_ranges,
        speed_after=args.speed_after,
        jump_at=args.jump_at,
        jump_s=args.jump_s,
        tail_s=args.tail_s,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())







