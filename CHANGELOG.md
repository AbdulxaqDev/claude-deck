# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.9.1] - 2026-12-24

### Changed
- Running shells and agents at the top of a chat stay in one row: it scrolls sideways (also with
  the mouse wheel) and shrinks in narrow windows, instead of stacking over the chat. Pointing
  at an agent says you can click it to see what it is doing.

### Fixed
- "New chat" showed twice in the sidebar when no chat had ended.

## [0.9.0] - 2026-12-23

### Added
- **Sidebar grouped by state**: Needs you, Working, Ready; Ended and History folded at the
  bottom (remembered). ⌘1–9 follow this order. The list keeps its scroll position.
- **Search across projects** (⌘K): open chats and saved sessions of every recent project.
- **New Inbox**: what needs you first (longest waiting first), then one block per project,
  ended chats folded, and its own search.
- **Usage limits** as two thin lines at the top (weekly, 5-hour), and the chat's **model and
  effort** in the title bar. Read from Claude Code's status line in Deck's chats; your own
  status line still runs and looks the same.
- **Project tabs** in the title bar, with needs-you counts and a working sign.
- **Updates wait for working chats**, and chats that were running start again afterwards.
- Working chats and agents show Claude Code's spinner glyphs; soft page and chat transitions
  (off with Reduce motion).

### Changed
- The bar above a chat shows only live shells and agents (failures stay 90 s). Finished ones
  are behind the ✓ button in the title bar.
- Collision warnings are grouped by shared files instead of one per pair of chats.
- Better contrast for finished items, shortcut hints and selected rows in all themes.

### Security
- Deck never runs a `claude` program from the project folder (relative or empty PATH
  entries), and the hook helper uses only system tools.
- Deck refuses to allow a permission request that it couldn't show in full, also in its core.
- Claude Code's own child-session variables are not passed to Deck's chats.

## [0.8.0] - 2026-12-18

### Added
- **Voice input** (⌘⇧D, or the microphone at the top right): speak, see the words appear, and
  press Enter to put them into your message. Nothing is sent by itself. It uses Apple's
  on-device speech engine, works offline, and needs macOS 26 or newer. English only for now.
- **Commands for Deck** (⌘⇧Space, or the >_ button): say or type "open project …",
  "open … chat", "new chat called …", "inbox", "dark theme", "next chat" and more. Deck tells
  the speech engine your project and chat names, matches what it heard by spelling and sound,
  asks when it isn't sure, and remembers your choice. When the rules find nothing, Apple's
  on-device model can suggest a command, which you confirm with Enter (can be turned off).
  Commands can only open things or start an empty chat: never delete, close, allow or send.
- Code words are corrected: "NPM" becomes npm, and "the get user by id function" becomes
  getUserById when your project has that name.

### Security
- The microphone belongs to a small separate helper ("Claude Deck Voice") with its own macOS
  permission, so commands that Claude runs in a chat don't get microphone access through Deck.
- Deck and the helper use Apple's hardened runtime: other programs can't load code into them.
- When macOS blocks a folder, Deck now suggests Files and Folders first, and explains what Full
  Disk Access would give to the commands in your chats.
- A named pipe placed among Claude's files can no longer freeze the Running panel.

### Fixed
- With two copies of Claude Code on the Mac, Deck could start a broken one ("claude native
  binary not installed") and ignore the working one. It now uses the first copy that starts.
- Claude Code's native installer runs under its version number (like "2.1.352"). Deck didn't
  recognize it, so replies from the Inbox and Up next were refused.

## [0.7.1] - 2026-12-18

### Fixed
- macOS no longer forgets folder permissions (Documents, Desktop, …) after each update, which
  made Claude fail with "Operation not permitted" mid-task. The app is now signed with the
  project's own certificate instead of a per-build ad-hoc signature. You may need to allow
  access once more after this update.
- A red bar explains how to allow access if macOS still blocks the project folder.
- The window buttons, the sidebar toggle and the top bar are aligned, also with the sidebar
  folded.

## [0.7.0] - 2026-12-16

### Added
- **System monitor**: live CPU (per core), GPU, memory and pressure, network and
  temperatures (CPU, GPU, chip, SSD, battery) in a small sidebar strip and a full System page
  (⌘⇧M) with one-minute charts and the busiest apps. No root needed; it samples only while
  visible.
- **Running now**: background shells, agents, monitors and scheduled wakeups of each chat
  appear above the terminal, with live output in a side panel, badges in the sidebar and a
  "Running now" section in the Inbox.
- **Mac notifications** when a chat finishes, asks something or needs permission while Deck
  is in the background. Can be turned off on the System page.
- **26 themes** (12 light, 14 dark) for the app and terminals, plus "Match macOS".
- **Shortcuts page** (⌘/), find a chat (⌘K), next chat that needs you (⌘J), rename (⌘R or ✎),
  focus the chat (⌘L), switch light/dark (⌘⇧L).
- **Collapsible sidebar** (⌘B) that folds into a slim bar of chat icons, and can be resized
  by dragging its edge.

## [0.6.0] - 2026-12-12

### Added
- **What's new**: after an update, a page shows each new feature, how to try it, and buttons
  for "It works" or "Problem". Open it any time from the version number at the bottom of the
  sidebar or the Claude Deck menu.

### Fixed
- A chat no longer keeps its spinner when you press Esc before Claude has answered. Claude
  Code often records nothing in that case, so Deck now also watches the terminal go quiet.

## [0.5.0] - 2026-12-12

### Added
- **Not mentioned**: lists important things Claude did but left out of its report (deleted
  or skipped tests, new packages, pushes, changes outside the project, discarded work,
  silenced warnings and more), with "Ask why" and "That's fine". Serious ones pause the task
  queue.
- Messages you send while Claude is working now count as your latest request.
- The proof check says when another open chat changed code after the tests passed.

### Security
- Review compares files outside the repository, so a hostile project can't run commands
  through its git configuration (0.4.0 blocked only some of the ways).
- A permission or other menu left open in a chat's terminal stays protected until you
  answer it there. In 0.4.0, background work could make Deck think the menu had closed.
- File names are cleaned before they are shown or quoted in messages to Claude.

## [0.4.0] - 2026-12-12

Includes everything from 0.3.0, which was tagged but never released. **Please update:** it
fixes two security problems in 0.2.0.

### Security
- Text sent from Deck (replies, review comments, hand-offs) could reach a plain shell if
  `claude` had exited in that chat, and run there as commands. Deck now types only while a
  `claude` process owns the terminal.
- Sending could press Enter on an open permission or folder-trust menu. Deck now sends only
  when Claude is finished, and checks again right before Enter. Messages to a busy chat
  wait until it finishes.
- Permission requests always show the full command. Invisible and text-reordering
  characters are made visible, "Always allow" appears only if every rule can be shown, and
  requests too long to show can't be allowed from Deck.
- A click can no longer approve the next request by accident when the list changes.
- Opening Review no longer runs filter commands defined by the repository's git config.

### Added
- **Proof check**: which tests, builds, type checks and linters a chat (and its subagents)
  really ran, whether they passed, and whether code changed afterwards. Warns when Claude
  says tests pass but the record doesn't prove it, with "Ask Claude to prove it".
- **Up next**: line up tasks for a chat. The next one is sent only when Claude has finished
  and the proof check passes (optional).
- **How your last chats ended** on a project's start page.
- **Collision warning** when two open chats changed the same file in the last hour, with
  "Tell both chats".
- Open chats come back after a restart, paused until you click them.
- Screenshots and a demo in the README (invented data).

### Changed
- **License:** Claude Deck is now GPL-3.0. Versions up to 0.2.0 stay under MIT.
- Clearer text colors, plain-language permission requests, keyboard and VoiceOver access to
  the sidebar, and Review covers the chat instead of squeezing it in small windows.
- The Inbox says when it can't see what needs you (live status off).
- The big "New chat" button starts a chat right away.
- The app bundle now has a valid (ad-hoc) signature.

### Fixed
- Files changed by shell commands and by subagents now appear in Review, Today and the file
  counts.
- A chat no longer keeps showing the spinner after you interrupt Claude or a request fails.
- Reports, scroll position and unfinished comments no longer reset while Claude works.

## [0.2.0] - 2026-12-12

Claude Deck becomes a desk for directing many Claude chats: see what needs you,
approve, review and send feedback without reading terminals.

### Added
- **Inbox** (⌘I): one list of everything that needs you across all projects (permission
  requests, chats waiting for an answer, finished chats with their latest report), with
  inline reply and "Open chat", plus what is still working.
- **Approve permission requests from Deck**: a `PermissionRequest` hook forwards Claude
  Code's permission prompts to the app. Allow, Always allow (Claude Code's suggested
  rule), Deny with a message, or Answer in terminal. The request is shown above the chat
  and in the Inbox; the Dock icon bounces when Deck is in the background. If Deck isn't
  running, or the request is dismissed, Claude Code's normal terminal prompt is used.
- **Review panel** (⌘E): the chat's task, latest request, current step, stats and latest
  report, plus every file it changed with a syntax-highlighted diff (git working tree vs
  HEAD; reconstructed from the conversation outside git).
- **Line comments** on diffs, sent back to the chat as one review message.
- **Hand-off**: paste one chat's task, changed files and report into another chat.
- **Today** (⌘D): a per-project recap of today's conversations.
- Sidebar chats show a live one-line step ("Edit src/a.ts", "Done · 3 files changed").
- macOS folder-access descriptions (Documents, Desktop, Downloads, external and network
  volumes), so macOS asks for access instead of silently failing with
  "getcwd: Operation not permitted".

### Changed
- The hooks setup adds one more entry (`PermissionRequest`). Existing installs show an
  "update the hooks" prompt; clicking Enable adds only the new entry.

### Security
- Approvals use a second private unix socket (0600 in a 0700 directory). The hook client
  is the app binary itself (`--deck-permission-hook`); it only talks to the socket named
  by the chat's environment and prints nothing on any error.
- Text sent to chats (replies, review comments, hand-offs) is stripped of control
  characters and pasted with bracketed paste, so it can't inject terminal escape sequences.
- Diffs run git with external diff, textconv, fsmonitor, hooks and pager disabled,
  literal pathspecs, and a 5 s timeout. Only files inside the project folder are diffed.

## [0.1.2] - 2026-12-12

### Added
- **Automatic updates** from GitHub Releases (signed with the Tauri updater key). The app
  checks 5 s after launch and every 6 hours; when an update is available, a banner at the
  bottom of the sidebar offers "Restart to update" (with download progress, and a warning
  if chats are still running) or "Later".
- **Claude Deck → Check for Updates…** menu item.

### Changed
- Release workflow builds a universal release with `latest.json`, updater signatures,
  `SHA256SUMS.txt` and a build-provenance attestation, as a draft to review before
  publishing. GitHub Actions are pinned to commit SHAs (Node 24 majors).

### Security
- `claude` arguments are now built in Rust from a typed request (`--session-id=<uuid>` /
  `--resume=<uuid>`). The webview can no longer pass arbitrary CLI flags.
- Strict UUID validation for session ids and `[A-Za-z0-9-]{1,64}` for chat ids on every
  command. Non-UUID transcript files are ignored.
- Chats can only run in, and external-session commands only act on, folders in the
  recent-projects list. New folders come only from the native folder picker, which now
  runs in Rust.
- "Take over" re-checks the external process's start time before sending SIGTERM.
- Process control: only process groups are signalled (no single-pid fallback). The
  delayed SIGKILL is skipped once a chat has been reaped. Spawning a chat is atomic.
- Privacy: only `TERM_PROGRAM`, `TMUX`, `CLAUDE_DECK_CHAT` and `CLAUDE_DECK_SOCK` are kept
  from other processes' environments. Other users' processes are never inspected, and
  kernel path buffers are read with bounds.
- Live view memory bounds: reads are capped per poll, over-long lines are dropped, a
  replaced file restarts at the tail window, and file IO moved off the watcher thread.
- `settings.json` writes:
  - temp file with a random name, written with the original file mode (0600 when new),
    fsync'd, then renamed (previous versions could widen it to 0644)
  - symlinks preserved
  - a one-time 0600 backup that is never overwritten
  - concurrent-change detection with one retry
  - numbers kept exactly (`arbitrary_precision`)
  - Disable removes only the exact commands Deck wrote
- `~/.claude-deck` and its subfolders are created 0700 and checked for ownership and
  permissions. The helper is written without following symlinks. If its directory can't
  be made private, the status socket is turned off and the UI shows a warning.
- Status socket: each connection gets at most one 128-byte line and 500 ms.
- `state.json` is written atomically (unique temp, fsync, 0600). A corrupt file is kept
  as `state.json.corrupt-<ts>`.
- Webview: least-privilege capabilities (http/https-only opener, message dialogs only,
  updater check/install, process restart). Links open only for http(s) on Cmd+click,
  including OSC 8 links. `freezePrototype` is on.
- Updater requires the signed version (`requireSignedVersion`).
- Added SECURITY.md, Dependabot, `cargo audit` in CI, and `.gitignore` patterns for key
  files.

## [0.1.1] - 2026-12-12

### Added
- **Chats running in other terminals**: Claude Code sessions of the current project that run
  outside Claude Deck (iTerm, Terminal, VS Code, tmux, …) are listed under CHATS with a
  terminal tag and a status icon derived from the transcript.
- **Read-only live view** of such a session: renders the transcript (prompts, replies with
  basic Markdown, collapsible tool calls and results) and follows new output as it is
  written, with "Jump to latest" when you have scrolled up.
- **Take over**: after confirmation, stops the external `claude` process (SIGTERM, waits up
  to 3 s) and resumes the same session in a Claude Deck chat.

### Fixed
- Clicking a History entry whose session is running in another terminal no longer starts
  a second copy of it; the live view opens instead.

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
