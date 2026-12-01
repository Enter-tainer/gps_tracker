from pathlib import Path

p = Path("tools/firmware_sim/labwired/scenarios.py")
src = p.read_text(encoding="utf-8")


def sub(old: str, new: str) -> None:
    global src
    assert old in src, old[:90]
    src = src.replace(old, new, 1)


# Generalise the midnight check into a factory over the expected file names and
# the epoch of the last second before the boundary.
sub(
    '''def check_midnight(log: str, files: list[tuple[str, bytes]], _out: Path) -> list[str]:
    errors: list[str] = []
    names = sorted(name for name, _ in files)
    want = ["/2026/05/20260515.GPZ", "/2026/05/20260516.GPZ"]
    if names != want:
        return [f"expected {want}, card holds {names}"]
    first = points(files[0][1])
    second = points(files[1][1])
    if not first or not second:
        return ["a daily file decoded to zero points"]
    boundary = utc(2026, 5, 15, 23, 59, 59)
    if first[-1]["timestamp"] != boundary:
        errors.append(f"last point before midnight is {first[-1]['timestamp_iso']}, want 23:59:59Z")
    if second[0]["timestamp"] != boundary + 1:
        errors.append(f"first point after midnight is {second[0]['timestamp_iso']}, want 00:00:00Z")
    for series, label in ((first, "15th"), (second, "16th")):
        stamps = [p["timestamp"] for p in series]
        if stamps != sorted(stamps):
            errors.append(f"{label} file has non-monotonic timestamps")
    if "timestamp jump detected" in log:
        errors.append("a midnight crossing must not look like a timestamp jump")
    return errors
''',
    '''def rollover_check(want: list[str], boundary: int):
    """Check a track that crosses a UTC date boundary into `want[1]`.

    `boundary` is the epoch of the last second before the new date; the first
    file must end there and the second must start one second later.
    """

    def check(log: str, files: list[tuple[str, bytes]], _out: Path) -> list[str]:
        errors: list[str] = []
        names = sorted(name for name, _ in files)
        if names != want:
            return [f"expected {want}, card holds {names}"]
        first = points(files[0][1])
        second = points(files[1][1])
        if not first or not second:
            return ["a daily file decoded to zero points"]
        if first[-1]["timestamp"] != boundary:
            errors.append(
                f"last point before the boundary is {first[-1]['timestamp_iso']}, want 23:59:59Z"
            )
        if second[0]["timestamp"] != boundary + 1:
            errors.append(
                f"first point after the boundary is {second[0]['timestamp_iso']}, want 00:00:00Z"
            )
        for series, label in ((first, "older"), (second, "newer")):
            stamps = [p["timestamp"] for p in series]
            if stamps != sorted(stamps):
                errors.append(f"{label} file has non-monotonic timestamps")
        if "timestamp jump detected" in log:
            errors.append("a date rollover must not look like a timestamp jump")
        return errors

    return check
''',
)

# The backward jump reuses the forward-jump check with its own window.
sub(
    '''def check_jump(log: str, files: list[tuple[str, bytes]], out: Path) -> list[str]:''',
    '''def check_backward_jump(log: str, files: list[tuple[str, bytes]], out: Path) -> list[str]:
    errors: list[str] = []
    if "GPS log skipped: timestamp jump detected" not in log:
        errors.append("the -2 h jump was not rejected")
    if len(files) != 1:
        return errors + [f"expected one file, card holds {[n for n, _ in files]}"]
    series = points(files[0][1])
    # Sample 11 is the last pre-jump point (12:00:11Z); nothing after it may be
    # stored because the NMEA clock then runs two hours behind.
    last_ok = utc(2026, 5, 15, 12, 0, 11)
    if series and series[-1]["timestamp"] > last_ok:
        errors.append(f"a post-jump point ({series[-1]['timestamp_iso']}) was stored")
    return errors


def check_jump(log: str, files: list[tuple[str, bytes]], out: Path) -> list[str]:''',
)

# Scenario table: day/month/leap rollovers plus both jump directions.
sub(
    '''    "midnight": {
        "gen": dict(seconds=40, start_s=86390, date="150526", tail_s=150),
        "check": check_midnight,
    },''',
    '''    "midnight": {
        "gen": dict(seconds=40, start_s=86390, date="150526", tail_s=150),
        "check": rollover_check(
            ["/2026/05/20260515.GPZ", "/2026/05/20260516.GPZ"],
            utc(2026, 5, 15, 23, 59, 59),
        ),
    },
    "month": {
        "gen": dict(seconds=40, start_s=86390, date="310526", tail_s=150),
        "check": rollover_check(
            ["/2026/05/20260531.GPZ", "/2026/06/20260601.GPZ"],
            utc(2026, 5, 31, 23, 59, 59),
        ),
    },
    "leap": {
        "gen": dict(seconds=40, start_s=86390, date="280228", tail_s=150),
        "check": rollover_check(
            ["/2028/02/20280228.GPZ", "/2028/02/20280229.GPZ"],
            utc(2028, 2, 28, 23, 59, 59),
        ),
    },''',
)
sub(
    '''    "jump": {
        "gen": dict(seconds=40, jump_at=12, jump_s=7200, tail_s=150),
        "check": check_jump,
    },''',
    '''    "jump": {
        "gen": dict(seconds=40, jump_at=12, jump_s=7200, tail_s=150),
        "check": check_jump,
    },
    "jump_back": {
        "gen": dict(seconds=40, jump_at=12, jump_s=-7200, tail_s=150),
        "check": check_backward_jump,
    },''',
)

p.write_text(src, encoding="utf-8")
print("patched")
