#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
IOS_DIR="$ROOT_DIR/ios"
OUT_XCFW="$IOS_DIR/Frameworks/Gpsl0FFI.xcframework"

echo "Building gpsl0-ffi for aarch64-apple-ios..."
cargo build --manifest-path "$ROOT_DIR/gpsl0/Cargo.toml" -p gpsl0-ffi --release --target aarch64-apple-ios

echo "Building gpsl0-ffi for aarch64-apple-ios-sim..."
cargo build --manifest-path "$ROOT_DIR/gpsl0/Cargo.toml" -p gpsl0-ffi --release --target aarch64-apple-ios-sim

rm -rf "$OUT_XCFW"
mkdir -p "$IOS_DIR/Frameworks"

xcodebuild -create-xcframework \
  -library "$ROOT_DIR/gpsl0/target/aarch64-apple-ios/release/libgpsl0_ffi.a" \
  -headers "$IOS_DIR/Bridging" \
  -library "$ROOT_DIR/gpsl0/target/aarch64-apple-ios-sim/release/libgpsl0_ffi.a" \
  -headers "$IOS_DIR/Bridging" \
  -output "$OUT_XCFW"

echo "Built $OUT_XCFW"
