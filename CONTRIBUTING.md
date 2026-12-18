# Contributing

Thanks for helping! Claude Deck is a small project; keep changes focused.

1. Requirements: macOS, Rust (stable), Node.js 20+, Xcode command line tools 26+.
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

## New features

Add every user-visible feature to `src/whatsnew.ts`: what it does, and the steps to try it
in plain words.

## Fast local loop

- `npm run check` runs everything CI checks (types, build, formatting, clippy, tests).
- `npm run app` builds and opens **Claude Deck Dev** for your Mac. It runs next to the
  installed app with its own project list. Running it again closes the previous dev app.

Push when `npm run check` passes. Release builds come only from GitHub Actions, on a tag.

## License of contributions

Claude Deck is licensed under GPL-3.0. By opening a pull request you agree that your
contribution is released under GPL-3.0, and that the project owner may also offer it under
other license terms.

## Code signing (maintainer)

Releases are signed with the project's own self-signed certificate ("Claude Deck
Self-Signed"). It is free and not trusted by Apple, so it doesn't replace
notarization, but macOS ties privacy permissions (Documents, Desktop, …) to it
instead of to each build, so they survive updates. The release job needs the
secrets `MACOS_CERT_P12` (base64 of the .p12) and `MACOS_CERT_PASSWORD`, and
refuses to publish an app signed with any other certificate.

The release key must not stay on a development Mac: every program there, including a
command in a chat, could sign itself as Claude Deck and use its permissions. Keep it in
the GitHub secrets and in an offline backup.

Locally, `npm run app` uses a separate, harmless certificate when
`~/.claude-deck-dev-signing/deck.keychain-db` exists (create it with
`scripts/dev-cert.sh`); otherwise the Dev build is ad-hoc signed and macOS asks for its
permissions again after every build. Never commit anything from that folder.
