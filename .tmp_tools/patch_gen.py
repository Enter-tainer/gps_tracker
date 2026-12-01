from pathlib import Path

p = Path("tools/firmware_sim/labwired/gen_nmea_script.py")
src = p.read_text(encoding="utf-8")


def sub(old: str, new: str) -> None:
    global src
    assert old in src, old[:80]
    src = src.replace(old, new, 1)


# --- gsv: optional fixed SNR base (weak sky for indoor scenarios) -------------
sub(
    '''def gsv(used: int) -> str:
    """One GSV sentence with `used` strong satellites, so the 8 s sky sniff sees sky."""
    body = f"GPGSV,1,1,{used:02d},01,000,{30 + used * 5},02,090,{28 + used * 5},03,180,{26 + used * 5},04,270,{24 + used * 5}"
    return nmea(body)''',
    '''def gsv(used: int, snr: int = 0) -> str:
    """One GSV sentence with `used` satellites.

    With `snr = 0` the SNRs are comfortably strong (the 8 s sky sniff sees sky).
    A positive `snr` pins the first satellite's SNR and steps down, so the
    sniff sees a weak sky (`snr=10` is below the 22 dB strong threshold).
    """
    if snr:
        s = [max(0, snr - 2 * i) for i in range(4)]
    else:
        s = [30 + used * 5, 28 + used * 5, 26 + used * 5, 24 + used * 5]
    body = (
        f"GPGSV,1,1,{used:02d},01,000,{s[0]},02,090,{s[1]},"
        f"03,180,{s[2]},04,270,{s[3]}"
    )
    return nmea(body)''',
)

# --- rmc: date parameter ------------------------------------------------------
sub(
    '''def rmc(lat: float, lon: float, speed_kn: float, course_deg: float, fix: int, t: int = 43200) -> str:''',
    '''def rmc(
    lat: float,
    lon: float,
    speed_kn: float,
    course_deg: float,
    fix: int,
    t: int = 43200,
    date: str = "150526",
) -> str:''',
)
sub(
    '''        f"{speed_kn:.1f},{course_deg:.1f},150526,,,A"''',
    '''        f"{speed_kn:.1f},{course_deg:.1f},{date},,,A"''',
)

# --- build_script: new knobs --------------------------------------------------
sub(
    '''    fix_from_s: int,
    sats: int,
) -> int:''',
    '''    fix_from_s: int,
    sats: int,
    start_s: int = 43200,
    date: str = "150526",
    force_fix: int | None = None,
    snr: int = 0,
    jump_at: int = -1,
    jump_s: int = 0,
) -> int:''',
)
sub(
    '''        cycle = (i + 2) * cpu_hz  # let the L76K baud upgrade finish first
        payload = gga(lat, lon, alt, 1 if i >= fix_from_s else 0, sats, 43200 + i)
        payload += rmc(lat, lon, speed_ms * 1.94384, course_deg, 1 if i >= fix_from_s else 0, 43200 + i)
        if i % 5 == 0:
            payload += gsv(sats)''',
    '''        cycle = (i + 2) * cpu_hz  # let the L76K baud upgrade finish first
        t = start_s + i + (jump_s if jump_at >= 0 and i >= jump_at else 0)
        fix_flag = force_fix if force_fix is not None else (1 if i >= fix_from_s else 0)
        payload = gga(lat, lon, alt, fix_flag, sats, t)
        payload += rmc(lat, lon, speed_ms * 1.94384, course_deg, fix_flag, t, date)
        if i % 5 == 0:
            payload += gsv(sats, snr)''',
)
sub(
    '''            payload += gsv(sats)''',
    '''            payload += gsv(sats, snr)''',
)

# --- CLI ----------------------------------------------------------------------
sub(
    '''    ap.add_argument("--count", type=int, default=0, help="limit the number of samples (0 = all)")''',
    '''    ap.add_argument("--count", type=int, default=0, help="limit the number of samples (0 = all)")
    ap.add_argument("--start-s", type=int, default=43200, help="UTC seconds of day for the first sample")
    ap.add_argument("--date", default="150526", help="RMC date, ddmmyy")
    ap.add_argument("--fix", choices=["auto", "valid", "invalid"], default="auto",
                    help="force fix validity instead of --fix-from-s")
    ap.add_argument("--snr", type=int, default=0,
                    help="pin the GSV SNR base (0 = strong sky); weak values exercise the indoor path")
    ap.add_argument("--jump-at", type=int, default=-1,
                    help="from this sample on, shift the NMEA time-of-day (see --jump-s)")
    ap.add_argument("--jump-s", type=int, default=0, help="seconds to shift for --jump-at")''',
)
sub(
    '''        fix_from_s=args.fix_from_s,
        sats=args.sats,''',
    '''        fix_from_s=args.fix_from_s,
        sats=args.sats,
        start_s=args.start_s,
        date=args.date,
        force_fix=None if args.fix == "auto" else (1 if args.fix == "valid" else 0),
        snr=args.snr,
        jump_at=args.jump_at,
        jump_s=args.jump_s,''',
)

p.write_text(src, encoding="utf-8")
print("patched", p)
