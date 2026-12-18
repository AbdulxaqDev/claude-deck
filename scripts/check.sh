#!/bin/sh
# Everything CI checks, locally. Run before pushing: npm run check
set -e
cd "$(dirname "$0")/.."
npm run build
npm run voice
cd src-tauri
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
echo "All checks passed."
