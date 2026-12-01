"""Corner-case scenarios for the emulated firmware (TECH-111).

`gate.py` proves the happy path. This runner drives the same real ELF through the
paths that are easy to get wrong, each with its own assertion:

  midnight    a track that crosses UTC midnight -> two daily GPZ files, and the
              two halves are contiguous across the boundary
  indoor      a weak sky and no fix -> S2Sleep(IndoorNoSky) with the 20/40 s
              sniff backoff, and nothing written to the card
  jump        NMEA time jumps +2 h mid-track -> the logger refuses the point
              ("timestamp jump detected") and keeps a single file
  battery     the emulator has no battery divider -> the boot path must report
              the unpopulated divider and still track (no low-battery lock)

    python scenarios.py                       # $LABWIRED_BIN or `labwired` on PATH
    python scenarios.py --only midnight,jump  # run a subset
    python scenarios.py --keep                # keep the output directories

Exit code 0 only when every scenario passes.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
FIRMWARE = REPO / "firmware"
OUT = HERE / "scenario-out"
GENERATOR = HERE / "gen_nmea_script.py"
EXTRACTOR = HERE / "extract_gpz.py"

sys.path.insert(0, str(REPO / "tools" / "src"))
from gps_tracker_tools import gps_format  # noqa: E402


def utc(*args: int) -> int:
    return int(dt.datetime(*args, tzinfo=dt.timezone.utc).timestamp())


def run(cmd: list, **kw) -> subprocess.CompletedProcess:
    print("+", " ".join(str(c) for c in cmd))
    return subprocess.run([str(c) for c in cmd], **kw)


def load_result(path: Path, timeout: float = 10.0) -> dict:
    """Parse `result.json`, retrying: the CLI may still be flushing it when the
    process exits, and a partial read is not a scenario failure."""
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
            if data.get("status") == "pass":
                return data
            last = f"status={data.get('status')!r}"
        except (json.JSONDecodeError, OSError) as exc:
            last = str(exc)
        time.sleep(0.05)
    raise SystemExit(f"result.json never became readable ({last})")


def decode_rtt(defmt_print: str, elf: Path, log: Path) -> str:
    done = run([defmt_print, "-e", elf], stdin=open(log, "rb"), capture_output=True)
    return done.stdout.decode("utf-8", "replace")


ELF = FIRMWARE / "target-sim" / "thumbv7em-none-eabihf" / "release" / "gps-tracker-firmware"


def generate(script: Path, **kw) -> None:
    # The manifest's `inputs:` paths resolve relative to the script file, and the
    # scripts live in scenario-out/<name>/, so hand it absolute paths.
    cmd = [
        sys.executable, GENERATOR,
        "--out", script,
        "--system", (HERE / "traceveil-sim.yaml").as_posix(),
        "--firmware", ELF.as_posix(),
    ]
    for key, value in kw.items():
        flag = "--" + key.replace("_", "-")
        if isinstance(value, list):
            cmd += [flag, *[str(v) for v in value]]
        elif isinstance(value, bool):
            if value:
                cmd.append(flag)
        else:
            cmd += [flag, str(value)]
    if run(cmd, capture_output=True).returncode != 0:
        raise SystemExit(f"failed to generate {script.name}")
    # Drop the fidelity assertion: a model that is still being completed by us
    # should fail on the scenario's own assertion, not on gap accounting.
    text = script.read_text(encoding="utf-8").replace("  - fidelity_clean: true\n", "")
    script.write_text(text, encoding="utf-8", newline="\n")


def card_files(out: Path, image: Path) -> list[tuple[str, bytes]]:
    files_dir = out / "files"
    shutil.rmtree(files_dir, ignore_errors=True)
    run(
        [sys.executable, EXTRACTOR, "--result", out / "result.json",
         "--image", image, "--all", files_dir],
        capture_output=True,
    )
    found = []
    for path in sorted(files_dir.rglob("*")):
        if path.is_file():
            rel = "/" + path.relative_to(files_dir).as_posix()
            found.append((rel, path.read_bytes()))
    return found


def points(data: bytes) -> list[dict]:
    return [r["data"] for r in gps_format.GpsFormatDecoder().decode_file(data)]


# Each scenario generates its script, runs it, decodes RTT, pulls the card files
# and returns a list of failure strings (empty = pass).
def rollover_check(want: list[str], boundary: int):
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


def check_indoor(log: str, files: list[tuple[str, bytes]], _out: Path) -> list[str]:
    errors: list[str] = []
    if 'reason="IndoorNoSky"' not in log:
        errors.append("no IndoorNoSky sleep")
    if "next_sniff=Some(20)" not in log:
        errors.append("first indoor backoff is not 20 s")
    if "next_sniff=Some(40)" not in log:
        errors.append("second indoor backoff is not 40 s")
    if files:
        errors.append(f"nothing should be logged without a fix, card holds {[n for n, _ in files]}")
    if 'fix=false' not in log:
        errors.append("the sample log never reported fix=false")
    return errors


def check_backward_jump(log: str, files: list[tuple[str, bytes]], out: Path) -> list[str]:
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


def check_jump(log: str, files: list[tuple[str, bytes]], out: Path) -> list[str]:
    errors: list[str] = []
    if "GPS log skipped: timestamp jump detected" not in log:
        errors.append("the +2 h jump was not rejected")
    if len(files) != 1:
        return errors + [f"expected one file, card holds {[n for n, _ in files]}"]
    series = points(files[0][1])
    jump_sample = utc(2026, 5, 15, 12, 0, 12)
    if series and series[-1]["timestamp"] >= jump_sample:
        errors.append(f"a post-jump point ({series[-1]['timestamp_iso']}) was stored")
    return errors


def check_battery(log: str, _files: list[tuple[str, bytes]], _out: Path) -> list[str]:
    errors: list[str] = []
    if "bare/unpopulated divider" not in log:
        errors.append("the boot path did not report the unpopulated divider")
    if "VBAT=N/A" not in log:
        errors.append("battery state was not reported as N/A")
    if "S3Tracking" not in log:
        errors.append("tracking did not start with the divider reading 0")
    return errors


SCENARIOS: dict[str, dict] = {
    "midnight": {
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
    },
    "indoor": {
        "gen": dict(seconds=40, fix="invalid", snr=10, tail_s=60),
        "check": check_indoor,
    },
    "jump": {
        "gen": dict(seconds=40, jump_at=12, jump_s=7200, tail_s=150),
        "check": check_jump,
    },
    "jump_back": {
        "gen": dict(seconds=40, jump_at=12, jump_s=-7200, tail_s=150),
        "check": check_backward_jump,
    },
    "battery": {
        "gen": dict(seconds=30, tail_s=120),
        "check": check_battery,
    },
}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--labwired", default=os.environ.get("LABWIRED_BIN", "labwired"))
    ap.add_argument("--defmt-print", default=shutil.which("defmt-print") or str(
        Path.home() / ".cargo" / "bin" / ("defmt-print.exe" if os.name == "nt" else "defmt-print")))
    ap.add_argument("--only", default="", help="comma-separated subset: " + ",".join(SCENARIOS))
    ap.add_argument("--skip-build", action="store_true")
    ap.add_argument("--keep", action="store_true")
    args = ap.parse_args()

    labwired = shutil.which(args.labwired) or args.labwired
    if not Path(labwired).exists():
        print(f"FAIL: labwired binary not found ({args.labwired})", file=sys.stderr)
        return 1

    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir(parents=True)

    if not args.skip_build:
        env = dict(os.environ, CARGO_TARGET_DIR="target-sim")
        built = run(
            ["cargo", "build", "--release", "--no-default-features",
             "--features", "board-v1,gps-l76k,i2c-spi,sim"],
            cwd=FIRMWARE, env=env, capture_output=True, text=True,
        )
        if built.returncode != 0:
            print(built.stderr[-3000:], file=sys.stderr)
            return 1

    elf = ELF
    image = HERE / "images" / "traceveil-fat32.img"
    if run([sys.executable, HERE / "make_fat32.py", "--out", image],
           capture_output=True).returncode != 0:
        print("FAIL: FAT32 image generation", file=sys.stderr)
        return 1

    names = list(SCENARIOS) if not args.only else [n.strip() for n in args.only.split(",") if n.strip()]
    unknown = [n for n in names if n not in SCENARIOS]
    if unknown:
        print(f"FAIL: unknown scenario(s) {unknown}", file=sys.stderr)
        return 1

    failures = 0
    for name in names:
        scenario = SCENARIOS[name]
        out = OUT / name
        out.mkdir(parents=True)
        script = out / f"scenario-{name}.yaml"
        generate(script, **scenario["gen"])
        print(f"\n=== {name} ===")
        ran = run(
            [labwired, "test", "--script", script, "--rtt", "--no-uart-stdout",
             "--inspect-bytes-max", "262144", "--output-dir", out],
        )
        if ran.returncode != 0:
            failures += 1
            print(f"FAIL {name}: labwired exited {ran.returncode}")
            continue
        load_result(out / "result.json")
        log = decode_rtt(args.defmt_print, elf, out / "rtt.log")
        files = card_files(out, image)
        errors = scenario["check"](log, files, out)
        if errors:
            failures += 1
            for error in errors:
                print(f"FAIL {name}: {error}")
        else:
            print(f"PASS {name}")

    if not args.keep:
        shutil.rmtree(OUT, ignore_errors=True)
    if failures:
        print(f"\n{failures} scenario(s) failed", file=sys.stderr)
        return 1
    print(f"\nPASS: {len(names)} corner-case scenario(s)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())


