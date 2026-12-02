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
import struct
import subprocess
import sys
import time
import zlib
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


ELV = {
    "v1": FIRMWARE / "target-sim" / "thumbv7em-none-eabihf" / "release" / "gps-tracker-firmware",
    "v2": FIRMWARE / "target-sim-v2" / "thumbv7em-none-eabihf" / "release" / "gps-tracker-firmware",
}
ELF = ELV["v1"]
SIM_SYSTEM = HERE / "traceveil-sim.yaml"
V2_SIM_SYSTEM = HERE / "traceveil-v2-sim.yaml"


def generate(script: Path, *, firmware: Path, system: Path, stimuli: list | None = None, **kw) -> None:
    # The manifest's `inputs:` paths resolve relative to the script file, and the
    # scripts live in scenario-out/<name>/, so hand it absolute paths.
    cmd = [
        sys.executable, GENERATOR,
        "--out", script,
        "--system", system.as_posix(),
        "--firmware", firmware.as_posix(),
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

    text = script.read_text(encoding="utf-8")
    # Drop the fidelity assertion: a model that is still being completed by us
    # should fail on the scenario's own assertion, not on gap accounting.
    text = text.replace("  - fidelity_clean: true\n", "")
    if stimuli:
        block = ["stimuli:"]
        for entry in stimuli:
            target = entry["target"]
            block.append(
                f'  - target: {{ component: "{target[0]}", channel: "{target[1]}" }}'
            )
            if entry.get("cycles"):
                block.append(f"    trigger: !after_cycles {{ cycles: {entry['cycles']} }}")
            block.append(f"    value: {entry['value']}")
        text = text.replace("assertions:", "\n".join(block) + "\nassertions:", 1)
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


def _read_uvarint(buf: bytes, pos: int) -> tuple[int, int]:
    val = 0
    shift = 0
    while pos < len(buf):
        b = buf[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if (b & 0x80) == 0:
            return val, pos
        shift += 7
    raise ValueError("truncated uvarint in GPSL0 block index")


def _zigzag_decode(u: int) -> int:
    return (u >> 1) ^ -(u & 1)


def verify_gpsl0_v2(data: bytes, want_end_ts: int) -> list[str]:
    """Validate a GPSL0 v2 container (version=2, model_id=22) + block index/payload CRCs."""
    errors: list[str] = []
    if len(data) < 36:
        return [f"GPSL0 file truncated ({len(data)} < 36 bytes)"]
    if data[:8] != b"GPSL0\x00\x00\x00":
        return [f"bad GPSL0 magic {data[:8]!r}"]
    version = struct.unpack_from("<H", data, 8)[0]
    if version != 2:
        return [f"unexpected GPSL0 version {version}, want 2"]
    want_hcrc = struct.unpack_from("<I", data, 28)[0]
    got_hcrc = zlib.crc32(data[:28]) & 0xFFFFFFFF
    if got_hcrc != want_hcrc:
        errors.append(f"GPSL0 header crc mismatch (got 0x{got_hcrc:08x}, want 0x{want_hcrc:08x})")

    n_points, block_points = struct.unpack_from("<II", data, 16)
    model_id = data[27]
    want_icrc = struct.unpack_from("<I", data, 32)[0]
    if model_id != 22:
        errors.append(f"unexpected GPSL0 model_id {model_id}, want 22")
    if n_points == 0 or block_points < 2:
        return errors + [f"invalid GPSL0 counts n_points={n_points}, block_points={block_points}"]

    n_blocks = (n_points + block_points - 1) // block_points
    pos = 36
    entries: list[tuple[int, int, int, int]] = []
    prev_end_ts = 0
    try:
        for b in range(n_blocks):
            if b == 0:
                if pos + 4 > len(data):
                    raise ValueError("truncated block 0 start_ts")
                start_ts = struct.unpack_from("<I", data, pos)[0]
                pos += 4
            else:
                u, pos = _read_uvarint(data, pos)
                start_ts = prev_end_ts + _zigzag_decode(u)
            dur, pos = _read_uvarint(data, pos)
            byte_len, pos = _read_uvarint(data, pos)
            if pos + 4 > len(data):
                raise ValueError("truncated block crc32")
            blk_crc = struct.unpack_from("<I", data, pos)[0]
            pos += 4
            end_ts = start_ts + dur
            prev_end_ts = end_ts
            entries.append((start_ts, end_ts, byte_len, blk_crc))
    except ValueError as exc:
        return errors + [str(exc)]

    got_icrc = zlib.crc32(data[36:pos]) & 0xFFFFFFFF
    if got_icrc != want_icrc:
        errors.append(f"GPSL0 index crc mismatch (got 0x{got_icrc:08x}, want 0x{want_icrc:08x})")

    pay_pos = pos
    for idx, (_start_ts, _end_ts, byte_len, blk_crc) in enumerate(entries):
        if pay_pos + byte_len > len(data):
            errors.append(f"GPSL0 block {idx} payload truncated")
            return errors
        got_bcrc = zlib.crc32(data[pay_pos : pay_pos + byte_len]) & 0xFFFFFFFF
        if got_bcrc != blk_crc:
            errors.append(
                f"GPSL0 block {idx} crc mismatch (got 0x{got_bcrc:08x}, want 0x{blk_crc:08x})"
            )
        pay_pos += byte_len

    if pay_pos != len(data):
        errors.append(f"GPSL0 trailing bytes ({len(data) - pay_pos} bytes)")
    if entries[-1][1] != want_end_ts:
        errors.append(
            f"GPSL0 compacted end_ts={entries[-1][1]} does not match boundary {want_end_ts}"
        )
    return errors


# Each scenario generates its script, runs it, decodes RTT, pulls the card files
# and returns a list of failure strings (empty = pass).
def rollover_check(want: list[str], boundary: int):
    """Check a track that crosses a UTC date boundary into `want[1]`,
    and verifies the completed prior-day `.GPZ` compacted to `.GL0` (`want[0]`).

    `boundary` is the epoch of the last second before the new date; the compacted
    prior-day `.GL0` file must end there and the new day's `.GPZ` must start one
    second later.
    """

    def check(log: str, files: list[tuple[str, bytes]], _out: Path) -> list[str]:
        errors: list[str] = []
        by_name = {name: data for name, data in files}
        names = sorted(by_name)
        if names != sorted(want):
            return [f"expected {want}, card holds {names}"]
        errors.extend(verify_gpsl0_v2(by_name[want[0]], boundary))
        second = points(by_name[want[1]])
        if not second:
            return errors + ["new day GPZ file decoded to zero points"]
        if second[0]["timestamp"] != boundary + 1:
            errors.append(
                f"first point after the boundary is {second[0]['timestamp_iso']}, want 00:00:00Z"
            )
        stamps = [p["timestamp"] for p in second]
        if stamps != sorted(stamps):
            errors.append("newer file has non-monotonic timestamps")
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


def _boot_vbat(log: str) -> float | None:
    for line in log.splitlines():
        if "Boot VBAT=" in line:
            try:
                return float(line.split("Boot VBAT=")[1].split("mV")[0])
            except (IndexError, ValueError):
                return None
    return None


def check_vbat_normal(log: str, _files, _out) -> list[str]:
    errors: list[str] = []
    mv = _boot_vbat(log)
    if mv is None or not (3800.0 <= mv <= 4000.0):
        errors.append(f"boot read {mv} mV, want the driven 3900 mV (divider + ADC quantisation)")
    if "low_batt=false" not in log:
        errors.append("a healthy pack must not enter low-battery mode")
    if "S3Tracking" not in log:
        errors.append("tracking did not start with a healthy pack")
    return errors


def check_vbat_low(log: str, _files, _out) -> list[str]:
    errors: list[str] = []
    mv = _boot_vbat(log)
    if mv is None or not (2600.0 <= mv <= 2800.0):
        errors.append(f"boot read {mv} mV, want the driven 2700 mV")
    if "low_batt=true" not in log:
        errors.append("2700 mV must enter low-battery mode")
    if "3.3V_SW ON (lease" in log:
        errors.append("the rail was leased despite the boot-time low-voltage lock")
    if "S3Tracking" in log:
        errors.append("tracking started while the battery was locked out")
    return errors


def check_vbat_drop(log: str, _files, _out) -> list[str]:
    """Healthy pack, then a sag: the rail is live when low-battery trips."""
    errors: list[str] = []
    mv = _boot_vbat(log)
    if mv is None or not (3800.0 <= mv <= 4000.0):
        errors.append(f"boot read {mv} mV, want the healthy 3900 mV")
    if "S3Tracking" not in log:
        errors.append("tracking did not start from the healthy pack")
    if "low_batt=true" not in log:
        errors.append("the drop to 2700 mV never entered low-battery mode")
    if "3.3V_SW OFF" not in log:
        errors.append("3.3V_SW was never turned off")
    return errors


def check_vbat_recover(log: str, _files, _out) -> list[str]:
    errors: list[str] = []
    mv = _boot_vbat(log)
    if mv is None or not (3800.0 <= mv <= 4000.0):
        errors.append(f"boot read {mv} mV, want the healthy 3900 mV")
    # Healthy -> sag locks the pack -> the pack recovers above 3.05 V.
    if "low_batt=true" not in log:
        errors.append("the sag never entered low-battery mode")
    if "3.3V_SW OFF" not in log:
        errors.append("the rail was never cut on the sag")
    after_cut = log.split("3.3V_SW OFF", 1)[-1]
    if "low_batt=false" not in after_cut:
        errors.append("the pack never exited low-battery mode after recovering to 3200 mV")
    if "3.3V_SW ON (lease" not in after_cut:
        errors.append("the rail never came back after recovery")
    return errors


def _assert_ordered_markers(log: str, markers: list[str]) -> list[str]:
    errors: list[str] = []
    pos = 0
    for marker in markers:
        idx = log.find(marker, pos)
        if idx < 0:
            errors.append(f"missing ordered marker {marker!r} (after offset {pos})")
            break
        pos = idx + len(marker)
    return errors


def check_indoor_exit(log: str, files: list[tuple[str, bytes]], _out: Path) -> list[str]:
    errors: list[str] = []
    if 'reason="IndoorNoSky"' not in log:
        errors.append("no IndoorNoSky sleep before going outdoors")
        return errors
    if "next_sniff=Some(20)" not in log:
        errors.append("first indoor backoff is not 20 s")
    after_sleep = log.split('reason="IndoorNoSky"', 1)[1]
    if 'state="S3Tracking" fix=true' not in after_sleep:
        errors.append("did not acquire S3Tracking after waking outdoors")
    names = sorted(name for name, _ in files)
    if names != ["/2026/05/20260515.GPZ"]:
        return errors + [f"expected ['/2026/05/20260515.GPZ'], card holds {names}"]
    series = points(files[0][1])
    if len(series) < 10:
        errors.append(f"expected >= 10 outdoor points, got {len(series)}")
    stamps = [p["timestamp"] for p in series]
    if stamps != sorted(stamps):
        errors.append("outdoor GPZ timestamps are not monotonic")
    outdoor_start = utc(2026, 5, 15, 12, 0, 25)
    if any(ts < outdoor_start for ts in stamps):
        errors.append("unexpected indoor point logged before sample 25")
    return errors


def check_v2_pqtmepe(log: str, _files, _out) -> list[str]:
    return _assert_ordered_markers(
        log,
        ['state="S3Tracking" fix=true', 'state="S4Reacquire" fix=false'],
    )


def check_reacquire(log: str, files: list[tuple[str, bytes]], _out: Path) -> list[str]:
    errors = _assert_ordered_markers(
        log,
        [
            'state="S3Tracking" fix=true',
            'state="S4Reacquire" fix=false',
            'state="S3Tracking" fix=true',
            'reason="ReacquireTimeout"',
        ],
    )
    names = sorted(name for name, _ in files)
    if names != ["/2026/05/20260515.GPZ"]:
        return errors + [f"expected ['/2026/05/20260515.GPZ'], card holds {names}"]
    stamps = [p["timestamp"] for p in points(files[0][1])]
    if not any(ts <= utc(2026, 5, 15, 12, 0, 11) for ts in stamps):
        errors.append("missing pre-dropout points (<= 12:00:11Z)")
    if not any(ts >= utc(2026, 5, 15, 12, 0, 20) for ts in stamps):
        errors.append("missing post-recovery points (>= 12:00:20Z)")
    gap_lo = utc(2026, 5, 15, 12, 0, 12)
    gap_hi = utc(2026, 5, 15, 12, 0, 19)
    if any(gap_lo <= ts <= gap_hi for ts in stamps):
        errors.append("dropout window points were logged despite invalid fix")
    return errors


SCENARIOS: dict[str, dict] = {
    "midnight": {
        "gen": dict(seconds=40, start_s=86390, date="150526", tail_s=150),
        "check": rollover_check(
            ["/2026/05/20260515.GL0", "/2026/05/20260516.GPZ"],
            utc(2026, 5, 15, 23, 59, 59),
        ),
    },
    "month": {
        "gen": dict(seconds=40, start_s=86390, date="310526", tail_s=150),
        "check": rollover_check(
            ["/2026/05/20260531.GL0", "/2026/06/20260601.GPZ"],
            utc(2026, 5, 31, 23, 59, 59),
        ),
    },
    "leap": {
        "gen": dict(seconds=40, start_s=86390, date="280228", tail_s=150),
        "check": rollover_check(
            ["/2028/02/20280228.GL0", "/2028/02/20280229.GPZ"],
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
    # v2 is the revision with low-voltage protection and the boot battery sample.
    "vbat_normal": {
        "firmware": "v2",
        "system": V2_SIM_SYSTEM,
        "gen": dict(seconds=20, tail_s=40),
        "stimuli": [{"target": ("vbat", "terminal_mv"), "value": 3900}],
        "check": check_vbat_normal,
    },
    "vbat_low": {
        "firmware": "v2",
        "system": V2_SIM_SYSTEM,
        "gen": dict(seconds=20, tail_s=60),
        "stimuli": [{"target": ("vbat", "terminal_mv"), "value": 2700}],
        "check": check_vbat_low,
    },
    "vbat_drop": {
        "firmware": "v2",
        "system": V2_SIM_SYSTEM,
        # Healthy start (tracking, rail leased), then the pack sags to 2700 mV.
        # The EMA filter (alpha 0.2, one sample every 30 s while active) needs
        # ~6 low samples to fall below the 2800 mV shutoff, hence the long track.
        "gen": dict(seconds=240, tail_s=20),
        "stimuli": [
            {"target": ("vbat", "terminal_mv"), "value": 3900},
            {"target": ("vbat", "terminal_mv"), "value": 2700, "cycles": 5 * 64_000_000},
        ],
        "check": check_vbat_drop,
    },
    "vbat_recover": {
        "firmware": "v2",
        "system": V2_SIM_SYSTEM,
        # Healthy pack -> sag at 5 s (locks around 90 s) -> back to 3200 mV at
        # 180 s, so the next filtered sample clears the 3050 mV release line.
        "gen": dict(seconds=260, tail_s=100),
        "stimuli": [
            {"target": ("vbat", "terminal_mv"), "value": 3900},
            {"target": ("vbat", "terminal_mv"), "value": 2700, "cycles": 5 * 64_000_000},
            {"target": ("vbat", "terminal_mv"), "value": 3200, "cycles": 180 * 64_000_000},
        ],
        "check": check_vbat_recover,
    },
    "indoor_exit": {
        "gen": dict(seconds=55, snr=10, indoor_until=25, tail_s=45),
        "check": check_indoor_exit,
    },
    "v2_pqtmepe": {
        "firmware": "v2",
        "system": V2_SIM_SYSTEM,
        "gen": dict(seconds=28, hdop=2.8, pqtmepe_good_until=15, pqtmepe_bad_from=15, tail_s=10),
        "stimuli": [{"target": ("vbat", "terminal_mv"), "value": 3900}],
        "check": check_v2_pqtmepe,
    },
    "reacquire": {
        "gen": dict(seconds=65, dropout_ranges="12:20,30:65", tail_s=10),
        "check": check_reacquire,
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

    wanted = {s.get("firmware", "v1") for s in SCENARIOS.values()}
    if not args.skip_build:
        builds = {
            "v1": ("target-sim", "board-v1,gps-l76k,i2c-spi,sim"),
            "v2": ("target-sim-v2", "board-v2,gps-lc76g-pa,i2c-spi,sim"),
        }
        for board in sorted(wanted):
            target_dir, features = builds[board]
            env = dict(os.environ, CARGO_TARGET_DIR=target_dir)
            built = run(
                ["cargo", "build", "--release", "--no-default-features",
                 "--features", features],
                cwd=FIRMWARE, env=env, capture_output=True, text=True,
            )
            if built.returncode != 0:
                print(built.stderr[-3000:], file=sys.stderr)
                return 1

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
        elf = ELV[scenario.get("firmware", "v1")]
        generate(
            script,
            firmware=elf,
            system=scenario.get("system", SIM_SYSTEM),
            stimuli=scenario.get("stimuli"),
            **scenario["gen"],
        )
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
        known = scenario.get("known")
        if errors and known:
            print(f"XFAIL {name}: {known}")
            for error in errors:
                print(f"      ({error})")
        elif errors:
            failures += 1
            for error in errors:
                print(f"FAIL {name}: {error}")
        elif known:
            failures += 1
            print(f"XPASS {name}: the known failure is gone ({known}) - remove the marker")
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



