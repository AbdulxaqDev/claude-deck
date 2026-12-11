# Contributing

Thanks for helping! Claude Deck is a small project; keep changes focused.

1. Requirements: macOS, Rust (stable), Node.js 20+, Xcode command line tools.
2. `npm ci` then `npm run tauri dev` to run the app with hot reload.
3. Before opening a PR run:
   ```sh
   npm run build
   (cd src-tauri && cargo fmt --check && cargo clippy --all-targets && cargo test)
   ```
4. Keep the app event-driven: no busy loops and no polling timers faster than 2 s.
5. Frontend is vanilla TypeScript; please don't add a UI framework.
6. Describe user-visible changes in `CHANGELOG.md` under an "Unreleased" heading.

Bug reports: include your macOS version, shell, Claude Code version (`claude --version`)
and steps to reproduce.
