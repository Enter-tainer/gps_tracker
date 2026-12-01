from pathlib import Path

p = Path("tools/firmware_sim/labwired/gen_nmea_script.py")
src = p.read_text(encoding="utf-8")


def sub(old: str, new: str) -> None:
    global src
    assert old in src, old[:80]
    src = src.replace(old, new, 1)


if "def date_for(" not in src:
    sub(
        '''def utc_hms(seconds: int) -> str:''',
        '''def date_for(base: str, days: int) -> str:
    """RMC date (`ddmmyy`) `days` after the base date, so a track can cross UTC midnight."""
    y, m, d = int(base[4:6]) + 2000, int(base[2:4]), int(base[0:2])
    shifted = dt.date(y, m, d) + dt.timedelta(days=days)
    return f"{shifted.day:02d}{shifted.month:02d}{shifted.year % 100:02d}"


def utc_hms(seconds: int) -> str:''',
    )

sub(
    '''        t = start_s + i + (jump_s if jump_at >= 0 and i >= jump_at else 0)
        fix_flag = force_fix if force_fix is not None else (1 if i >= fix_from_s else 0)
        payload = gga(lat, lon, alt, fix_flag, sats, t)
        payload += rmc(lat, lon, speed_ms * 1.94384, course_deg, fix_flag, t, date)''',
    '''        absolute_s = start_s + i + (jump_s if jump_at >= 0 and i >= jump_at else 0)
        day, tod = divmod(absolute_s, 86400)
        fix_flag = force_fix if force_fix is not None else (1 if i >= fix_from_s else 0)
        payload = gga(lat, lon, alt, fix_flag, sats, tod)
        payload += rmc(lat, lon, speed_ms * 1.94384, course_deg, fix_flag, tod, date_for(date, day))''',
)

p.write_text(src, encoding="utf-8")
print("patched")
