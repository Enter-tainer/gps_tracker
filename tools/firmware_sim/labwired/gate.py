"""End-to-end emulator gate for Traceveil (TECH-111).

Runs the real firmware ELF in LabWired (patched build - see
build_patched_labwired.ps1), replays a 1 Hz NMEA track into the GNSS UART,
requires the state machine to reach tracking, extracts the GPZ file the firmware
wrote to the emulated microSD card and checks it against the injected track.

    python gate.py                       # uses $LABWIRED_BIN or `labwired` on PATH
    python gate.py --labwired path/to/labwired.exe --keep

Exit code 0 only when every step passes. `--keep` leaves the output directory
in place for inspection.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
FIRMWARE = REPO / "firmware"
OUT = HERE / "gate-out"


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    print("+", " ".join(str(c) for c in cmd))
    return subprocess.run([str(c) for c in cmd], **kw)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--labwired", default=os.environ.get("LABWIRED_BIN", "labwired"))
    default_defmt = shutil.which("defmt-print") or str(
        Path.home() / ".cargo" / "bin" / ("defmt-print.exe" if os.name == "nt" else "defmt-print")
    )
    ap.add_argument("--defmt-print", default=default_defmt)
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--skip-build", action="store_true")
    args = ap.parse_args()

    labwired = shutil.which(args.labwired) or args.labwired
    if not Path(labwired).exists():
        print(f"FAIL: labwired binary not found ({args.labwired}); see build_patched_labwired.ps1", file=sys.stderr)
        return 1

    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir(parents=True)

    # 1. Build the simulator firmware (BLE-free, polled UART, sim logs).
    if not args.skip_build:
        env = dict(os.environ, CARGO_TARGET_DIR="target-sim")
        built = run(
            ["cargo", "build", "--release", "--no-default-features",
             "--features", "board-v1,gps-l76k,i2c-spi,sim"],
            cwd=FIRMWARE, env=env, capture_output=True, text=True,
        )
        if built.returncode != 0:
            print(built.stderr[-4000:], file=sys.stderr)
            print("FAIL: simulator firmware build", file=sys.stderr)
            return 1

    elf = FIRMWARE / "target-sim" / "thumbv7em-none-eabihf" / "release" / "gps-tracker-firmware"
    if not elf.exists():
        print(f"FAIL: firmware ELF missing: {elf}", file=sys.stderr)
        return 1

    # 2. FAT32 card image.
    image = HERE / "images" / "traceveil-fat32.img"
    if run([sys.executable, HERE / "make_fat32.py", "--out", image]).returncode != 0:
        print("FAIL: FAT32 image generation", file=sys.stderr)
        return 1

    # 3. Run the replay (110 s track + silence so the GNSS session flushes).
    # A fixed GPX track (fixtures/fixture-danling.gpx) replayed at 1 Hz, then
    # silence so the GNSS session flushes its GPZ cache to the card.
    script = HERE / "track-fixture.yaml"
    ran = run(
        [labwired, "test", "--script", script, "--rtt", "--no-uart-stdout",
         "--inspect-bytes-max", "65536", "--output-dir", OUT],
    )
    if ran.returncode != 0:
        print("FAIL: labwired run", file=sys.stderr)
        return 1

    # 4. State machine must have reached tracking with a real fix.
    decoded = run([args.defmt_print, "-e", elf], stdin=open(OUT / "rtt.log", "rb"), capture_output=True)
    log = decoded.stdout.decode("utf-8", "replace")
    if 'state="S3Tracking" fix=true' not in log and 'state="S5HighSpeed" fix=true' not in log:
        print("FAIL: state machine never reached tracking with a valid fix", file=sys.stderr)
        print("\n".join(log.splitlines()[-20:]), file=sys.stderr)
        return 1
    print("ok: state machine reached tracking with a valid fix")

    # 5. GPZ written to the emulated card must match the injected GPX track.
    gpz = OUT / "track.gpz"
    for step in (
        [sys.executable, HERE / "extract_gpz.py", "--result", OUT / "result.json",
         "--image", image, "--out", gpz],
        [
            sys.executable, HERE / "verify_gpz.py", gpz,
            "--gpx", HERE / "fixtures" / "fixture-danling.gpx",
        ],
    ):
        if run(step).returncode != 0:
            print(f"FAIL: {step[1]}", file=sys.stderr)
            return 1

    print("PASS: emulator gate (track -> fix -> GPZ on emulated SD -> decoded match)")
    if not args.keep:
        shutil.rmtree(OUT, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())




