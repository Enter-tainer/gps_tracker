"""End-to-end emulator gate for the opt-in NMEA tap (`CMD_NMEA_STREAM`, `0x12`).

Runs the real firmware ELF twice in LabWired, on the same 20 s 1 Hz NMEA replay,
each extended to 100 virtual seconds so a still receiver has time to sleep:

* **off** — the shipped behaviour: not a single tap line is emitted, tracking
  still works, and the receiver sleeps after the track ends;
* **on** — the simulator-only `sim-nmea-tap` hook arms the tap at boot (the
  emulator has no BLE link to send the real command): every injected `$xxGSV`
  and `$xxGGA` sentence is forwarded intact with its C/N0, and the tap's 120 s
  window keeps the receiver awake past the point the off build sleeps.

Every assertion is a property of the firmware, not of the harness: the tap
filter, the `NmeaLineBuffer` framing and the state machine are the production
code; only the boot hook stands in for the host's BLE request.

    python tap_gate.py                       # uses $LABWIRED_BIN or `labwired` on PATH
    python tap_gate.py --skip-build --keep
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
FIRMWARE = REPO / "firmware"
OUT_TAP = HERE / "tap-out-on"
OUT_OFF = HERE / "tap-out-off"

# The first injected `$GPGSV` carries these C/N0 values (70, 68, 66, 64).
GSV_CN0 = [70, 68, 66, 64]


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    print("+", " ".join(str(c) for c in cmd))
    return subprocess.run([str(c) for c in cmd], **kw)


def build(features: str, target_dir: str) -> Path | None:
    env = dict(os.environ, CARGO_TARGET_DIR=target_dir)
    built = run(
        ["cargo", "build", "--release", "--bin", "gps-tracker-firmware",
         "--no-default-features", "--features", features],
        cwd=FIRMWARE,
        env=env,
        capture_output=True,
    )
    if built.returncode != 0:
        print(built.stderr.decode("utf-8", "replace")[-4000:], file=sys.stderr)
        print(f"FAIL: firmware build ({features})", file=sys.stderr)
        return None
    return FIRMWARE / target_dir / "thumbv7em-none-eabihf" / "release" / "gps-tracker-firmware"


def replay_script(elf: Path, out: Path, system: str = "traceveil-tap.yaml") -> Path:
    """`track-20s.yaml` pointed at `elf` and at the board-v1 sim manifest.

    `track-20s.yaml` was generated against `traceveil-v2.yaml`; the tap gate
    builds the board-v1 (L76K) image, so the v1 wiring (UARTE0) is what its UART
    injections must reach. The run is extended to 100 virtual seconds so the
    still device has time to sleep after the track ends: the off build must sleep,
    the tap build must not (its 120 s window is still open).
    """
    source = (HERE / "track-20s.yaml").read_text(encoding="utf-8")
    # YAML double-quoted scalars treat `\` as an escape; the manifests use
    # forward slashes.
    elf_posix = str(elf).replace("\\", "/")
    text = re.sub(r'firmware: ".*"', lambda _m: f'firmware: "{elf_posix}"', source)
    text = re.sub(r'system: ".*"', lambda _m: f'system: "{system}"', text)
    text = re.sub(r'max_cycles: \d+', "max_cycles: 6400000000", text)
    text = re.sub(r'max_steps: \d+', "max_steps: 6400000000", text)
    out.write_text(text, encoding="utf-8")
    return out


def count_injected(script: Path) -> tuple[int, int]:
    """`($xxGSV, $xxGGA)` sentence counts in the replay script."""
    text = script.read_text(encoding="utf-8")
    return text.count("$GPGSV"), text.count("$GPGGA")


def run_replay(labwired: str, script: Path, elf: Path, out: Path, defmt_print: str) -> list[str]:
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    ran = run(
        [labwired, "test", "--script", script, "--rtt", "--no-uart-stdout", "--output-dir", out],
    )
    if ran.returncode != 0:
        print(f"FAIL: labwired run ({script.name})", file=sys.stderr)
        return []
    decoded = run(
        [defmt_print, "-e", elf],
        stdin=open(out / "rtt.log", "rb"),
        capture_output=True,
    )
    return decoded.stdout.decode("utf-8", "replace").splitlines()


def parse_gsv_cn0(line: str) -> list[int]:
    body = line.split("$", 1)[1].split("*", 1)[0]
    fields = body.split(",")
    return [int(fields[i]) for i in range(7, len(fields), 4) if fields[i].isdigit()]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--labwired", default=os.environ.get("LABWIRED_BIN", "labwired-patched"))
    default_defmt = shutil.which("defmt-print") or str(
        Path.home() / ".cargo" / "bin" / ("defmt-print.exe" if os.name == "nt" else "defmt-print")
    )
    ap.add_argument("--defmt-print", default=default_defmt)
    ap.add_argument("--skip-build", action="store_true")
    ap.add_argument("--keep", action="store_true")
    args = ap.parse_args()

    labwired = shutil.which(args.labwired) or args.labwired
    if not Path(labwired).exists():
        print(
            f"FAIL: labwired binary not found ({args.labwired}); "
            "build the patched CLI with build_patched_labwired.ps1",
            file=sys.stderr,
        )
        return 1

    if args.skip_build:
        elf_on = FIRMWARE / "target-sim-tap" / "thumbv7em-none-eabihf" / "release" / "gps-tracker-firmware"
        elf_off = FIRMWARE / "target-sim" / "thumbv7em-none-eabihf" / "release" / "gps-tracker-firmware"
    else:
        elf_on = build("board-v1,gps-l76k,i2c-spi,sim-nmea-tap", "target-sim-tap")
        if elf_on is None:
            return 1
        elf_off = build("board-v1,gps-l76k,i2c-spi,sim", "target-sim")
        if elf_off is None:
            return 1

    for elf in (elf_on, elf_off):
        if not elf.exists():
            print(f"FAIL: firmware ELF missing: {elf}", file=sys.stderr)
            return 1

    # --- off: the shipped behaviour, tap never armed ---------------------
    off_script = replay_script(elf_off, HERE / "track-nmea-tap-off.yaml")
    off_log = run_replay(labwired, off_script, elf_off, OUT_OFF, args.defmt_print)
    if not off_log:
        return 1
    tap_lines_off = [l for l in off_log if "nmea tap:" in l]
    if tap_lines_off:
        print(f"FAIL: {len(tap_lines_off)} tap lines with the tap never enabled", file=sys.stderr)
        print("\n".join(tap_lines_off[:5]), file=sys.stderr)
        return 1
    if 'state="S3Tracking" fix=true' not in "\n".join(off_log):
        print("FAIL: off build never reached tracking", file=sys.stderr)
        return 1
    if not any("GPS sleeping" in l for l in off_log):
        print("FAIL: off build never slept after the track ended", file=sys.stderr)
        return 1
    print("ok: tap off — no tap line, tracking works, and the receiver sleeps after the track")

    # --- on: armed at boot by the simulator-only hook --------------------
    tap_script = replay_script(elf_on, HERE / "track-nmea-tap.yaml")
    on_log = run_replay(labwired, tap_script, elf_on, OUT_TAP, args.defmt_print)
    if not on_log:
        return 1
    tap_lines = [l for l in on_log if "nmea tap: " in l]
    expected_gsv, expected_gga = count_injected(tap_script)
    expected = expected_gsv + expected_gga
    if len(tap_lines) != expected:
        print(
            f"FAIL: expected {expected} forwarded sentences "
            f"({expected_gsv} GSV + {expected_gga} GGA), got {len(tap_lines)}",
            file=sys.stderr,
        )
        print("\n".join(tap_lines[:5]), file=sys.stderr)
        return 1
    forwarded_gsv = [l for l in tap_lines if l.split("nmea tap: ", 1)[1].startswith("$GPGSV,")]
    forwarded_gga = [l for l in tap_lines if l.split("nmea tap: ", 1)[1].startswith("$GPGGA,")]
    if len(forwarded_gsv) != expected_gsv or len(forwarded_gga) != expected_gga:
        print(
            f"FAIL: forwarded {len(forwarded_gsv)} GSV / {len(forwarded_gga)} GGA, "
            f"expected {expected_gsv} / {expected_gga}",
            file=sys.stderr,
        )
        return 1
    cn0 = parse_gsv_cn0(forwarded_gsv[0])
    if cn0 != GSV_CN0:
        print(f"FAIL: C/N0 {cn0} != {GSV_CN0}", file=sys.stderr)
        return 1
    print(f"ok: tap on — {len(forwarded_gsv)} GSV + {len(forwarded_gga)} GGA sentences, C/N0 {cn0}")

    # --- power: the tap window holds the receiver awake ------------------
    if 'state="S3Tracking" fix=true' not in "\n".join(on_log):
        print("FAIL: tap build never reached tracking", file=sys.stderr)
        return 1
    if any("GPS sleeping" in l for l in on_log):
        print("FAIL: the tap build slept inside its 120 s window", file=sys.stderr)
        return 1
    print("ok: the tap window holds the receiver awake after the track ends")

    print("PASS: emulator NMEA tap gate (off by default, on streams GSV, window keeps GPS awake)")
    if not args.keep:
        shutil.rmtree(OUT_OFF, ignore_errors=True)
        shutil.rmtree(OUT_TAP, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())


