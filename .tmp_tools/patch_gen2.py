from pathlib import Path

p = Path("tools/firmware_sim/labwired/gen_nmea_script.py")
src = p.read_text(encoding="utf-8")


def sub(old: str, new: str) -> None:
    global src
    assert old in src, old[:70]
    src = src.replace(old, new, 1)


sub(
    """    jump_at: int = -1,
    jump_s: int = 0,
) -> int:""",
    """    jump_at: int = -1,
    jump_s: int = 0,
    tail_s: int = 0,
) -> int:""",
)
sub(
    """    total_cycles = (max(1, samples) + 2) * cpu_hz""",
    """    # `tail_s` keeps emulated time running after the last sentence: the GNSS
    # session ends when the fix goes stale, and that is what flushes the GPZ
    # cache to the card (and rotates the log file at a date change).
    total_cycles = (max(1, samples) + 2 + tail_s) * cpu_hz""",
)
sub(
    '''    ap.add_argument("--jump-s", type=int, default=0, help="seconds to shift for --jump-at")''',
    '''    ap.add_argument("--jump-s", type=int, default=0, help="seconds to shift for --jump-at")
    ap.add_argument("--tail-s", type=int, default=0,
                    help="extra emulated seconds after the last sentence (lets the session end and flush)")''',
)
sub(
    """        jump_at=args.jump_at,
        jump_s=args.jump_s,""",
    """        jump_at=args.jump_at,
        jump_s=args.jump_s,
        tail_s=args.tail_s,""",
)

p.write_text(src, encoding="utf-8")
print("patched")
