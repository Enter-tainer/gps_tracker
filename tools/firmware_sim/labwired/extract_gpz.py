"""Rebuild the microSD card image from a LabWired result.json and dump the GPZ file.

The `sd_card` inspect artifact carries the blocks the firmware wrote since
attach; the base image is the one the manifest fed the card. Both together are
the final card content, so the firmware's FAT32/GPZ output can be checked with
the same tools a host would use.

Usage:
    python extract_gpz.py --result out/result.json --image images/traceveil-fat32.img --out out/card.img
"""

from __future__ import annotations

import argparse
import json
import struct
from pathlib import Path

SECTOR = 512


def load_written(result_path: Path) -> tuple[list[int], bytes]:
    data = json.loads(result_path.read_text(encoding="utf-8"))
    art = data["inspect"]["devices"][0]["artifacts"][0]
    meta = art["meta"]
    lbas = [int(x) for x in meta["written_lbas"]]
    raw = art["bytes"]
    if isinstance(raw, str):
        import base64

        blob = base64.b64decode(raw)
    else:
        blob = bytes(raw)
    return lbas, blob


def patched_image(base: bytes, lbas: list[int], blob: bytes) -> bytearray:
    img = bytearray(base)
    for i, lba in enumerate(lbas):
        chunk = blob[i * SECTOR : (i + 1) * SECTOR]
        off = lba * SECTOR
        if off + SECTOR > len(img):
            img.extend(bytes(off + SECTOR - len(img)))
        img[off : off + SECTOR] = chunk
    return img


def fat32_files(img: bytes) -> list[tuple[str, bytes]]:
    part_lba = struct.unpack_from("<I", img, 446 + 8)[0]
    part = part_lba * SECTOR
    bps = struct.unpack_from("<H", img, part + 11)[0]
    spc = img[part + 13]
    reserved = struct.unpack_from("<H", img, part + 14)[0]
    num_fats = img[part + 16]
    fat_sectors = struct.unpack_from("<I", img, part + 36)[0]
    root_cluster = struct.unpack_from("<I", img, part + 44)[0]
    cluster_bytes = bps * spc
    fat_start = part + reserved * SECTOR
    data_start = fat_start + num_fats * fat_sectors * SECTOR

    def cluster_offset(cluster: int) -> int:
        return data_start + (cluster - 2) * cluster_bytes

    def chain(start: int):
        cluster = start
        while 2 <= cluster < 0x0FFFFFF8:
            yield cluster
            nxt = struct.unpack_from("<I", img, fat_start + cluster * 4)[0] & 0x0FFFFFFF
            cluster = nxt

    def list_dir(cluster: int, prefix: str):
        files = []
        for c in chain(cluster):
            base = cluster_offset(c)
            for i in range(cluster_bytes // 32):
                entry = img[base + i * 32 : base + (i + 1) * 32]
                if entry[0] == 0:
                    return files
                if entry[0] == 0xE5 or entry[11] == 0x0F:
                    continue  # deleted / long-file-name entry
                name = entry[0:8].decode("ascii", "replace").rstrip()
                ext = entry[8:11].decode("ascii", "replace").rstrip()
                first = struct.unpack_from("<H", img, base + i * 32 + 26)[0]
                size = struct.unpack_from("<I", img, base + i * 32 + 28)[0]
                if entry[11] & 0x10:
                    if name not in (".", ".."):
                        files.extend(list_dir(first, f"{prefix}/{name}"))
                else:
                    files.append((f"{prefix}/{name}.{ext}", first, size))
        return files

    files = [f for f in list_dir(root_cluster, "") if f[2] > 0]
    out = []
    for name, first, size in files:
        data = bytearray()
        for cluster in chain(first):
            data.extend(img[cluster_offset(cluster) : cluster_offset(cluster) + cluster_bytes])
        out.append((name, bytes(data[:size])))
    return out


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--result", type=Path, required=True)
    ap.add_argument("--image", type=Path, required=True)
    ap.add_argument("--out", type=Path, help="write the largest file here")
    ap.add_argument("--all", type=Path, help="write every file under this directory")
    args = ap.parse_args()
    if not args.out and not args.all:
        raise SystemExit("pass --out or --all")

    lbas, blob = load_written(args.result)
    img = patched_image(args.image.read_bytes(), lbas, blob)
    print(f"{len(lbas)} blocks written, card image {len(img)} bytes")
    files = fat32_files(bytes(img))
    if not files:
        print("no files on the card")
        return 0 if args.all else 1

    if args.all:
        for name, data in files:
            path = args.all / name.lstrip("/")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            print(f"{name}: {len(data)} bytes")
    if args.out:
        name, data = max(files, key=lambda e: len(e[1]))
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_bytes(data)
        print(f"{name}: {len(data)} bytes -> {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())


