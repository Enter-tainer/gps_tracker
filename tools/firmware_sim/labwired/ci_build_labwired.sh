#!/usr/bin/env bash
# Build the patched LabWired CLI the emulator gate runs against.
#
# The upstream release models have five bugs that stop Traceveil's firmware (see
# README "Emulator patches" and UPSTREAM.md); `patches/*.patch` fixes them. This
# script clones a pinned upstream commit, applies the patch and builds the CLI.
#
#   bash tools/firmware_sim/labwired/ci_build_labwired.sh
#   echo "$(bash .../ci_build_labwired.sh)"   # prints the binary path
#
# Environment:
#   LABWIRED_SRC   checkout directory        (default: <repo>/.labwired-src)
#   LABWIRED_REPO  upstream git URL          (default: w1ne/labwired-core)
#   LABWIRED_REF   commit / tag to build     (default: the revision the patch is against)
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$here/../../.." && pwd)"
work="${LABWIRED_SRC:-$repo_root/.labwired-src}"
upstream="${LABWIRED_REPO:-https://github.com/w1ne/labwired-core}"
ref="${LABWIRED_REF:-3bd3e6b35e965ccf4451dc632a12f29c4d0073a3}"
patch="$here/patches/labwired-nrf52840-cpu-rtc-uart.patch"

if [ ! -d "$work/.git" ]; then
  mkdir -p "$work"
  git -C "$work" init -q
  git -C "$work" remote add origin "$upstream"
fi

git -C "$work" fetch -q --depth 1 origin "$ref"
git -C "$work" checkout -q --force FETCH_HEAD

# LabWired's workspace pulls in sibling crates; the sparse set keeps the clone
# small while still covering everything cargo needs to build labwired-cli.
git -C "$work" sparse-checkout init --cone >/dev/null 2>&1 || true
git -C "$work" sparse-checkout set crates configs docs examples tools >/dev/null 2>&1 || true
git -C "$work" checkout -q --force FETCH_HEAD

if git -C "$work" apply --check "$patch" 2>/dev/null; then
  git -C "$work" apply "$patch"
elif git -C "$work" apply --reverse --check "$patch" 2>/dev/null; then
  echo "labwired: patch already applied" >&2
else
  echo "labwired: patch does not apply to $ref" >&2
  exit 1
fi

# Release build: no debug_assert in the scheduler, which keeps a model that\n# re-arms one wake too many from aborting a CI run, and runs the gate faster.\nCARGO_TARGET_DIR="$work/target" cargo build --release --manifest-path "$work/Cargo.toml" -p labwired-cli

bin="$work/target/release/labwired"
[ -x "$bin" ] || { echo "labwired: build produced no binary at $bin" >&2; exit 1; }
echo "$bin"

