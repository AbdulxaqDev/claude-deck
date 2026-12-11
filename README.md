# Claude Deck — a multi-chat sidebar desktop app for Claude Code (macOS, Rust + Tauri)

**Claude Deck** is a free, open-source **Claude Code GUI** for macOS: a lightweight
**Claude Code session manager** that lets you run **multiple Claude Code sessions** side by
side. Each project gets a **chat sidebar** (live chats plus resumable history), and the
right side is a real **terminal** running the official `claude` CLI. It's built with
**Rust**, **Tauri 2** and **xterm.js**, and works with your existing Claude Code install
from Anthropic. It doesn't use tmux or iTerm scripting, and you don't need to switch
terminal tabs.

![Claude Deck layout](docs/screenshot.svg)

> The image above is a layout mockup. A real screenshot (`docs/screenshot.png`) is still TODO.

> **Early preview (v0.1.0):** core features work and are tested, but real-world testing is
> just starting. If no release `.dmg` is published yet, [build from source](#build-from-source).
> Bug reports are welcome in [Issues](https://github.com/AbdulxaqDev/claude-deck/issues).

## Features

- **Projects**: open any folder; recent projects are remembered and shown in a switcher
  at the top of the sidebar.
- **Many chats per project**: every chat is its own PTY running `claude` in the project
  folder through your login shell, so `PATH` matches your terminal. Chats keep running
  while hidden. Use **+ New chat** to create one (you can name it), double-click to
  rename, and × to close it (you're asked to confirm).
- **History**: lists the saved Claude Code sessions for the project (newest first, up to 30)
  with readable titles. Click one to resume it with `claude --resume`. The list refreshes
  live through a filesystem watcher.
- **Status icons**: each chat shows whether Claude is *working* (spinner), *needs your
  input* (red !), is *done* (green ✓, or a bold dot until you look at the chat) or *idle*.
  They're driven by Claude Code hooks, with no polling. The Dock badge counts the chats
  that need you.
- **Proper terminal**: xterm.js with WebGL rendering (canvas fallback), truecolor,
  Unicode 11 widths, UTF-8-safe streaming, coalesced output and debounced PTY resize.
  Cmd+C / Cmd+V work, Cmd-click opens links, and Shift+Enter inserts a newline.
- **Restart in place**: when the process in a chat exits, press Enter and it resumes the
  same session.
- **Clean shutdown**: quitting kills every chat's process group.

## Install

### Download

Download the latest `.dmg` from the [Releases](../../releases) page. The build is
universal (Apple Silicon + Intel).

The app is **not signed or notarized**. On first launch, either right-click the app and
choose **Open**, or run:

```sh
xattr -dr com.apple.quarantine "/Applications/Claude Deck.app"
```

You also need [Claude Code](https://docs.anthropic.com/en/docs/claude-code) installed so
that `claude` works in your terminal. If Claude Deck can't find it, it shows a banner with
a link to the install guide.

### Build from source

Requirements: macOS 11+, Rust (stable), Node.js 20+, Xcode command line tools.

```sh
git clone https://github.com/AbdulxaqDev/claude-deck.git && cd claude-deck
npm ci
npm run tauri dev          # run in development
npm run tauri build        # release build → src-tauri/target/release/bundle/macos/Claude Deck.app (+ .dmg)
```

## Usage

1. **Open project** (⌘O) and pick a folder.
2. **New chat** (⌘T): type a name (or leave it empty) and press Enter. Claude Code starts
   with a fresh `--session-id`.
3. Switch chats with a click or ⌘1…9. Background chats keep running.
4. Click an entry under **History** to resume an older session.

| Shortcut | Action |
|---|---|
| ⌘T | New chat (inline name prompt) |
| ⌘W | Close current chat (asks first) |
| ⌘O | Open project |
| ⌘1 … ⌘9 | Switch to chat 1…9 |
| ⌘⇧[ / ⌘⇧] | Previous / next chat |
| ⌘C / ⌘V | Copy selection / paste |
| ⌘A | Select all terminal text |
| ⇧Enter or ⌥Enter | Newline in the Claude prompt |
| ⌘← / ⌘→, ⌥← / ⌥→ | Line start/end, word left/right |
| ⌘-click | Open link |
| Double-click a chat | Rename |
| Enter (in an exited chat) | Restart and resume the session |

## How status icons work

Each chat's PTY gets two environment variables:

- `CLAUDE_DECK_SOCK`: path of a unix socket the app listens on (`~/.claude-deck/run/deck-<pid>.sock`, mode 0600).
- `CLAUDE_DECK_CHAT`: the chat's id.

Claude Code [hooks](https://docs.anthropic.com/en/docs/claude-code/hooks) run a tiny POSIX
sh helper, `~/.claude-deck/bin/claude-deck-hook <state>`. When both variables are set, it
sends `"<chat id> <state>"` to the socket in the background (via `nc -U`). Outside Claude
Deck it exits immediately. It never prints, never blocks and always exits 0.

To enable it, click **Setup** at the bottom of the sidebar (or **Enable…** on the first-run
prompt). The dialog shows exactly what will be added. When you confirm, it:

1. installs the helper script,
2. backs up `~/.claude/settings.json` to `settings.json.bak-claude-deck`, and
3. **merges** the entries below. Existing hooks are kept and never reordered, running
   setup twice does nothing new, and if your settings file isn't valid JSON nothing is
   written.

**Disable** removes only the entries that reference `claude-deck-hook`.

To set it up manually instead, copy `src-tauri/resources/claude-deck-hook.sh` to
`~/.claude-deck/bin/claude-deck-hook`, `chmod +x` it, and add this to the `hooks` object in
`~/.claude/settings.json`, keeping any hooks you already have:

```json
{
  "hooks": {
    "SessionStart": [
      { "hooks": [ { "type": "command", "command": "\"$HOME/.claude-deck/bin/claude-deck-hook\" idle", "timeout": 5 } ] }
    ],
    "UserPromptSubmit": [
      { "hooks": [ { "type": "command", "command": "\"$HOME/.claude-deck/bin/claude-deck-hook\" running", "timeout": 5 } ] }
    ],
    "PostToolUse": [
      { "matcher": "*", "hooks": [ { "type": "command", "command": "\"$HOME/.claude-deck/bin/claude-deck-hook\" running", "timeout": 5 } ] }
    ],
    "Notification": [
      { "hooks": [ { "type": "command", "command": "\"$HOME/.claude-deck/bin/claude-deck-hook\" notification", "timeout": 5 } ] }
    ],
    "Stop": [
      { "hooks": [ { "type": "command", "command": "\"$HOME/.claude-deck/bin/claude-deck-hook\" done", "timeout": 5 } ] }
    ],
    "SessionEnd": [
      { "hooks": [ { "type": "command", "command": "\"$HOME/.claude-deck/bin/claude-deck-hook\" clear", "timeout": 5 } ] }
    ]
  }
}
```

For `notification`, the helper reads the hook JSON from stdin: `permission_prompt` maps to
*needs input* and `idle_prompt` maps to *done*. Run with no argument, it works out the state
from `hook_event_name`.

Chats started before you enable the hooks show icons once they're restarted.

## How history works

Claude Code saves every session as
`~/.claude/projects/<project path with each non-alphanumeric character replaced by "-">/<session id>.jsonl`.
Claude Deck lists those files newest first (up to 30) and picks a title for each one in this
order:

1. a custom title (`/rename`),
2. a `summary` record,
3. an AI-generated title,
4. the first real user prompt (skipping meta and sidechain records, tool results, command
   output and "Caveat:" / "[Request interrupted" lines).

Sessions with no usable title are skipped. Only the first and last 256 KB of each file
are read, and results are cached by path, mtime and size. Names you give chats in Claude
Deck take priority. Sessions that are already open as chats are hidden from History.

## Architecture

```
┌──────────────────────── WebView (Vite + vanilla TS) ────────────────────────┐
│ sidebar.ts  projects / CHATS / HISTORY / hooks footer                       │
│ terminal.ts one xterm.js per chat (hidden = display:none, never recreated)  │
│ main.ts     state, shortcuts (native menu events), Tauri IPC                │
└───────▲──────────────────────────▲───────────────────────────▲──────────────┘
        │ ipc::Channel (raw bytes, │ events: chat-state,       │ commands
        │ ≤1 msg / 8 ms per chat)  │ pty-exit, history-changed │
┌───────┴──────────────────────────┴───────────────────────────┴──────────────┐
│ Rust (Tauri 2)                                                              │
│ pty.rs        portable-pty; per chat: reader thread (UTF-8 boundary carry)  │
│               → batcher thread (coalescing) → Channel; writer thread; kill  │
│               of the whole process group                                    │
│ state_sock.rs UnixListener thread ← claude-deck-hook "<chat> <state>"       │
│ history.rs    ~/.claude/projects/<encoded>/*.jsonl titles (head/tail read,  │
│               cache) + notify (FSEvents) watcher, throttled to ≤1 event/2 s │
│ hooks.rs      opt-in merge/unmerge of hooks in ~/.claude/settings.json      │
│ projects.rs   recent projects + chat names (app data dir state.json)        │
└─────────────────────────────────────────────────────────────────────────────┘
   each chat: $SHELL -l -c 'claude <args>; exec $SHELL -l'   (cwd = project)
   env: TERM=xterm-256color COLORTERM=truecolor TERM_PROGRAM=ClaudeDeck
        CLAUDE_NO_TMUX=1 CLAUDE_DECK_SOCK=… CLAUDE_DECK_CHAT=…
```

There are no polling loops: PTY I/O uses blocking reads, status updates come in over the
socket, and history refreshes on filesystem events and window focus.

## FAQ

**Is this official?** No. Claude Deck is a community project and isn't affiliated with or
endorsed by Anthropic. "Claude" and "Claude Code" are trademarks of Anthropic, PBC.

**Does it change how Claude Code works?** No. It runs the same `claude` CLI you use in
a terminal, with your login shell's environment. The only file it changes outside its own
folders is `~/.claude/settings.json`, and only when you enable status icons.

**Where is my data?** Recent projects and chat names are stored in
`~/Library/Application Support/io.github.claudedeck/state.json`. Conversations stay where
Claude Code keeps them (`~/.claude/projects`).

**Claude isn't found.** The app runs `claude` through your login shell (`$SHELL -l`) and
also checks `~/.local/bin`, `~/.claude/local`, `/opt/homebrew/bin` and `/usr/local/bin`. If
`claude` only gets onto your `PATH` in `~/.zshrc`, move that `PATH` line to `~/.zprofile`.

**Does it work on Linux or Windows?** Not yet. It targets macOS. Most of the code is
portable, but this hasn't been tested on other platforms.

## Roadmap

- Restore open chats after relaunch
- Resizable sidebar, light theme, font settings
- Search in terminal and in history
- Drag to reorder chats; pin projects
- Notifications when a background chat needs input
- Signed and notarized builds; Linux support

## Contributing

PRs are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE) © 2026 AbdulxaqDev
