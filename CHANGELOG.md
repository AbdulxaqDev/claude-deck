# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-11

### Added
- Projects: open a folder, recent-projects switcher (persisted in the app data dir).
- Chats: one real PTY per chat running `claude` through your login shell; chats keep
  running in the background; new / rename (double-click) / close (with confirmation).
- History: saved Claude Code sessions for the project from `~/.claude/projects`,
  newest first, live-refreshed via a filesystem watcher; click to resume.
- Status icons (working / needs input / done / idle) driven by Claude Code hooks over a
  local unix socket, with an opt-in in-app setup that merges hooks into
  `~/.claude/settings.json` (with backup) and can remove them again.
- Dock badge with the number of chats that need attention.
- xterm.js terminal with WebGL renderer (canvas fallback), Unicode 11 widths,
  Cmd-click links, Cmd+C/V, Shift+Enter newline, resize handling.
- Shortcuts: Cmd+T, Cmd+W, Cmd+O, Cmd+1…9, Cmd+Shift+[ / ].
- Exited chats restart on Enter and resume the same session.
