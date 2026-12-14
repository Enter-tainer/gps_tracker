#!/usr/bin/env bash
set -euo pipefail

IOS_DIR="$(cd "$(dirname "$0")" && pwd)"
BUILD_DIR="$IOS_DIR/build"
UNSIGNED_IPA="$BUILD_DIR/Traceveil-unsigned.ipa"
SIGNED_IPA="$BUILD_DIR/Traceveil-signed.ipa"

if [ ! -d "$IOS_DIR/Frameworks/Gpsl0FFI.xcframework" ]; then
  "$IOS_DIR/build_gpsl0_ios.sh"
fi

echo "==> Generating Xcode project via XcodeGen..."
(cd "$IOS_DIR" && xcodegen generate)

echo "==> Building Release arm64 iOS app (unsigned)..."
rm -rf "$BUILD_DIR"
xcodebuild \
  -project "$IOS_DIR/Traceveil.xcodeproj" \
  -scheme Traceveil \
  -configuration Release \
  -sdk iphoneos \
  -arch arm64 \
  -derivedDataPath "$BUILD_DIR/DerivedData" \
  CODE_SIGNING_ALLOWED=NO \
  CODE_SIGNING_REQUIRED=NO \
  build

APP_PATH="$BUILD_DIR/DerivedData/Build/Products/Release-iphoneos/Traceveil.app"
if [ ! -d "$APP_PATH" ]; then
  echo "ERROR: Built app not found at $APP_PATH" >&2
  exit 1
fi

echo "==> Packaging unsigned IPA..."
rm -rf "$BUILD_DIR/Payload"
mkdir -p "$BUILD_DIR/Payload"
cp -R "$APP_PATH" "$BUILD_DIR/Payload/"
(cd "$BUILD_DIR" && zip -qr "$UNSIGNED_IPA" Payload)

if [ -x "$HOME/taobao-cert/resign.sh" ]; then
  echo "==> Signing with ~/taobao-cert/resign.sh..."
  "$HOME/taobao-cert/resign.sh" "$UNSIGNED_IPA" "$SIGNED_IPA"
  if [ -x "$HOME/taobao-cert/check-ipa.sh" ]; then
    "$HOME/taobao-cert/check-ipa.sh" "$SIGNED_IPA"
  fi
  echo "==> Signed IPA ready: $SIGNED_IPA"
else
  echo "==> Unsigned IPA ready: $UNSIGNED_IPA (~/taobao-cert/resign.sh not found)"
fi
