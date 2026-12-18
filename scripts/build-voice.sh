#!/bin/sh
# Build the "Claude Deck Voice" helper (src-tauri/voice) for both Mac types, and sign it.
# It is a small app of its own, copied into the app's Contents/Helpers as it is; Deck runs
# it from its own data folder (see install() in src/voice.rs). Needs the macOS 26 SDK or newer.
# Compiles only when something changed; always signs, with $APPLE_SIGNING_IDENTITY if set.
set -e
cd "$(dirname "$0")/../src-tauri"
mkdir -p binaries
raw=binaries/unsigned
name="Claude Deck Voice"
out="binaries/$name.app"
if [ ! -f "$raw" ] || [ -n "$(/usr/bin/find voice ../scripts/build-voice.sh -newer "$raw" -type f)" ]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  for arch in arm64 x86_64; do
    xcrun --sdk macosx swiftc -O -swift-version 5 -warnings-as-errors -Wwarning DeprecatedDeclaration -target "$arch-apple-macosx26.0" voice/main.swift \
      -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker voice/Info.plist -o "$tmp/$arch"
  done
  lipo -create "$tmp/arm64" "$tmp/x86_64" -output "$raw"
  echo "Built Claude Deck Voice."
fi
new=binaries/new.app
rm -rf "$new"
mkdir -p "$new/Contents/MacOS" "$new/Contents/Resources"
cp "$raw" "$new/Contents/MacOS/$name"
cp voice/Info.plist "$new/Contents/Info.plist"
# Dev builds have another certificate, so macOS must not mix up their permissions.
if [ -n "$CLAUDE_DECK_DEV" ]; then
  plutil -replace CFBundleIdentifier -string io.github.claudedeck.dev.voice "$new/Contents/Info.plist"
  plutil -replace CFBundleDisplayName -string "Claude Deck Voice (Dev)" "$new/Contents/Info.plist"
fi
cp icons/icon.icns "$new/Contents/Resources/icon.icns"
# Hardened: no other program can load code into it. Only this helper may use the microphone.
codesign --force -s "${APPLE_SIGNING_IDENTITY:--}" --options runtime \
  --entitlements voice/helper.entitlements "$new"
rm -rf "$out"
mv "$new" "$out"
