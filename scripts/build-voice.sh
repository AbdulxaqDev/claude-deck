#!/bin/sh
# Build the "Claude Deck Voice" helper (src-tauri/voice) for both Mac types, and sign it.
# Tauri copies it into the app's Contents/Helpers as it is. Needs the macOS 26 SDK or newer.
# Compiles only when something changed; always signs, with $APPLE_SIGNING_IDENTITY if set.
set -e
cd "$(dirname "$0")/../src-tauri"
mkdir -p binaries
raw=binaries/unsigned
out="binaries/Claude Deck Voice"
if [ ! -f "$raw" ] || [ -n "$(/usr/bin/find voice ../scripts/build-voice.sh -newer "$raw" -type f)" ]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  for arch in arm64 x86_64; do
    xcrun --sdk macosx swiftc -O -swift-version 5 -warnings-as-errors -target "$arch-apple-macosx26.0" voice/main.swift \
      -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker voice/Info.plist -o "$tmp/$arch"
  done
  lipo -create "$tmp/arm64" "$tmp/x86_64" -output "$raw"
  echo "Built Claude Deck Voice."
fi
cp "$raw" "$out.new"
# Hardened: no other program can load code into it. Only this helper may use the microphone.
codesign --force -s "${APPLE_SIGNING_IDENTITY:--}" --identifier io.github.claudedeck.voice \
  --options runtime --entitlements voice/helper.entitlements "$out.new"
mv -f "$out.new" "$out"
