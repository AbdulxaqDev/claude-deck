#!/bin/sh
# Build "Claude Deck Dev" for this Mac and open it: npm run app
# It has its own name, id and project list, so it runs next to the installed app.
# Releases are still built and signed by GitHub Actions from a version tag.
set -e
cd "$(dirname "$0")/.."
npx tauri build --bundles app --config '{
  "productName": "Claude Deck Dev",
  "identifier": "io.github.claudedeck.dev",
  "bundle": { "createUpdaterArtifacts": false }
}'
app="$PWD/src-tauri/target/release/bundle/macos/Claude Deck Dev.app"
osascript -e 'if application id "io.github.claudedeck.dev" is running then tell application id "io.github.claudedeck.dev" to quit' >/dev/null 2>&1 || true
sleep 1
open "$app"
echo "Opened $app"
