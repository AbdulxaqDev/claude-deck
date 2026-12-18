#!/bin/sh
# Build "Claude Deck Dev" for this Mac and open it: npm run app
# It has its own name, id and project list, so it runs next to the installed app.
# Releases are still built and signed by GitHub Actions from a version tag.
#
# With a dev signing keychain (~/.claude-deck-dev-signing, see CONTRIBUTING.md) macOS
# keeps the permissions between builds. Otherwise the build is ad-hoc signed. It is never
# the release certificate: any program on this Mac could use a key stored here.
# `--no-open` builds without quitting or opening the Dev app.
set -e
cd "$(dirname "$0")/.."

sign_dir="$HOME/.claude-deck-dev-signing"
kc="$sign_dir/deck.keychain-db"
if [ -f "$kc" ] && [ -f "$sign_dir/keychain-password.txt" ]; then
  security unlock-keychain -p "$(cat "$sign_dir/keychain-password.txt")" "$kc"
  id="$(security find-identity -p codesigning "$kc" | awk '/"Claude Deck Dev Signing"/ {print $2; exit}')"
  if [ -n "$id" ]; then
    # Make the keychain visible to codesign for this build only.
    old="$(security list-keychains -d user | tr -d '"' | tr '\n' ' ')"
    restore() { eval "security list-keychains -d user -s $old"; }
    trap restore EXIT
    eval "security list-keychains -d user -s \"$kc\" $old"
    export APPLE_SIGNING_IDENTITY="$id"
    echo "Signing with the dev certificate."
  fi
fi

export CLAUDE_DECK_DEV=1
npx tauri build --bundles app --config '{
  "productName": "Claude Deck Dev",
  "identifier": "io.github.claudedeck.dev",
  "bundle": { "createUpdaterArtifacts": false }
}'
app="$PWD/src-tauri/target/release/bundle/macos/Claude Deck Dev.app"
[ "$1" = "--no-open" ] && { echo "Built $app"; exit 0; }
osascript -e 'if application id "io.github.claudedeck.dev" is running then tell application id "io.github.claudedeck.dev" to quit' >/dev/null 2>&1 || true
sleep 1
open "$app"
echo "Opened $app"
