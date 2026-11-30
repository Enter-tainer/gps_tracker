"""Create a small FAT32 disk image for the emulator's microSD twin.

The firmware (embedded-sdmmc) needs a partitioned, FAT32-formatted card to
mount. `embedded-sdmmc` picks the FAT type from the MBR partition ID, so a
16 MiB card with an 0x0C (FAT32 LBA) partition is enough even though its
cluster count is far below what Windows would accept.

Layout (512-byte sectors):

    LBA 0                 MBR, one partition, type 0x0C, first LBA 2048
    LBA 2048              FAT32 boot sector (BPB)
    LBA 2049              FSInfo
    LBA 2054              backup boot sector
    32 reserved sectors   2048..2079
    2 x 32 FAT sectors    2080..2143
    data clusters         from LBA 2144, 8 sectors (4 KiB) each
    cluster 2             root directory (empty, marked end-of-chain)

Usage:
    python make_fat32.py --out images/traceveil-fat32.img
"""

from __future__ import annotations

import argparse
import struct
from pathlib import Path

SECTOR = 512
PART_LBA = 2048
# embedded-sdmmc derives the FAT type from the cluster count (FAT12 under 4085,
# FAT16 under 65525), so a FAT32 volume needs >= 65525 clusters. With 512-byte
# clusters that is ~35 MiB - the smallest image that still mounts as FAT32.
CLUSTERS = 70_000
RESERVED = 32
NUM_FATS = 2
SECTORS_PER_CLUSTER = 1
CLUSTER_BYTES = SECTOR * SECTORS_PER_CLUSTER
FAT_SECTORS = ((CLUSTERS + 2) * 4 + SECTOR - 1) // SECTOR
PART_SECTORS = RESERVED + NUM_FATS * FAT_SECTORS + CLUSTERS
TOTAL_SECTORS = PART_LBA + PART_SECTORS
ROOT_CLUSTER = 2
EOC = 0x0FFFFFFF


def cluster_count() -> int:
    data_sectors = PART_SECTORS - RESERVED - NUM_FATS * FAT_SECTORS
    return data_sectors // SECTORS_PER_CLUSTER


def mbr() -> bytes:
    mbr = bytearray(SECTOR)
    # Boot code area left zeroed.
    entry = bytearray(16)
    entry[0] = 0x00  # not bootable
    # CHS start: 0/0/1 is fine for LBA addressing
    entry[1:4] = bytes([0x00, 0x02, 0x00])
    entry[4] = 0x0C  # FAT32 LBA
    entry[5:8] = bytes([0xFE, 0xFF, 0xFF])  # CHS end (ignored)
    struct.pack_into("<I", entry, 8, PART_LBA)
    struct.pack_into("<I", entry, 12, PART_SECTORS)
    mbr[446:462] = entry
    mbr[510:512] = b"\x55\xaa"
    return bytes(mbr)


def boot_sector() -> bytes:
    bs = bytearray(SECTOR)
    bs[0:3] = b"\xeb\x58\x90"  # jmp short +0x58, nop
    bs[3:11] = b"TRACEVE1"  # OEM name
    struct.pack_into("<H", bs, 11, SECTOR)  # bytes per sector
    bs[13] = SECTORS_PER_CLUSTER
    struct.pack_into("<H", bs, 14, RESERVED)  # reserved sectors
    bs[16] = NUM_FATS
    struct.pack_into("<H", bs, 17, 0)  # root entries (0 for FAT32)
    struct.pack_into("<H", bs, 19, 0)  # total sectors 16-bit
    bs[21] = 0xF8  # media
    struct.pack_into("<H", bs, 22, 0)  # FAT size 16 (0 = FAT32)
    struct.pack_into("<H", bs, 24, 32)  # sectors per track
    struct.pack_into("<H", bs, 26, 64)  # heads
    struct.pack_into("<I", bs, 28, PART_LBA)  # hidden sectors
    struct.pack_into("<I", bs, 32, PART_SECTORS)  # total sectors 32-bit
    struct.pack_into("<I", bs, 36, FAT_SECTORS)  # FAT size 32
    struct.pack_into("<H", bs, 40, 0)  # ext flags
    struct.pack_into("<H", bs, 42, 0)  # filesystem version
    struct.pack_into("<I", bs, 44, ROOT_CLUSTER)
    struct.pack_into("<H", bs, 48, 1)  # FSInfo sector
    struct.pack_into("<H", bs, 50, 6)  # backup boot sector
    bs[52:64] = bytes(12)  # reserved
    bs[64] = 0x80  # drive number
    bs[65] = 0
    bs[66] = 0x29  # boot signature
    struct.pack_into("<I", bs, 67, 0x5452ACE1)  # volume id
    bs[71:82] = b"TRACEVEIL  "  # volume label, 11 bytes
    bs[82:90] = b"FAT32   "  # filesystem type
    bs[90:510] = bytes(420)
    bs[510:512] = b"\x55\xaa"
    return bytes(bs)


def fsinfo() -> bytes:
    info = bytearray(SECTOR)
    struct.pack_into("<I", info, 0, 0x41615252)
    struct.pack_into("<I", info, 484, 0x61417272)
    clusters = cluster_count()
    free = clusters - 1  # cluster 2 holds the empty root directory
    struct.pack_into("<I", info, 488, free)
    struct.pack_into("<I", info, 492, 3)  # next free cluster hint
    struct.pack_into("<I", info, 508, 0xAA550000)
    return bytes(info)


def fat_table() -> bytes:
    entries = bytearray(FAT_SECTORS * SECTOR)
    struct.pack_into("<I", entries, 0, 0x0FFFFFF8)  # media descriptor
    struct.pack_into("<I", entries, 4, EOC)  # dirty/clean flags
    struct.pack_into("<I", entries, 8, EOC)  # root directory
    return bytes(entries)


def build() -> bytes:
    img = bytearray(TOTAL_SECTORS * SECTOR)
    img[0:SECTOR] = mbr()
    part = PART_LBA * SECTOR
    img[part : part + SECTOR] = boot_sector()
    img[part + SECTOR : part + 2 * SECTOR] = fsinfo()
    img[part + 6 * SECTOR : part + 7 * SECTOR] = boot_sector()
    img[part + 7 * SECTOR : part + 8 * SECTOR] = fsinfo()
    fat = fat_table()
    for i in range(NUM_FATS):
        start = part + (RESERVED + i * FAT_SECTORS) * SECTOR
        img[start : start + len(fat)] = fat
    return bytes(img)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", type=Path, required=True)
    args = ap.parse_args()
    args.out.parent.mkdir(parents=True, exist_ok=True)
    data = build()
    args.out.write_bytes(data)
    print(
        f"{args.out}: {len(data)} bytes, FAT32 partition at LBA {PART_LBA}, "
        f"{cluster_count()} clusters of {CLUSTER_BYTES} bytes"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

