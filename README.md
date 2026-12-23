# Claude Deck — a desk for directing many Claude Code agents (macOS, Rust + Tauri)

> **Claude says the tests pass. Claude Deck shows you whether they really ran, and whether
> the code changed afterwards.**

**Claude Deck** is a free, open-source **Claude Code GUI** for macOS: a lightweight
**Claude Code session manager** that lets you run **multiple Claude Code sessions** side by
side. Each project gets a **chat sidebar** (live chats plus resumable history), and the
right side is a real **terminal** running the official `claude` CLI. It's built with
**Rust**, **Tauri 2** and **xterm.js**, and works with your existing Claude Code install
from Anthropic. It doesn't use tmux or iTerm scripting, and you don't need to switch
terminal tabs.

![Claude Deck demo: approve a request, check the Inbox, see proof, review a diff](docs/demo.gif)

| Inbox: what needs you | What Claude didn't mention, and proof |
|---|---|
| ![Inbox with a permission request, a finished chat and a collision warning](docs/inbox.png) | ![A list of things Claude did not mention, and an outdated test run](docs/proof.png) |
| **Up next, only if tests pass** | **Review with line comments** |
| ![Two tasks lined up for a chat, waiting for the proof check](docs/queue.png) | ![Review panel with a highlighted diff and a line comment](docs/review.png) |

<sub>Real interface, invented demo data.</sub>

> **Early preview:** core features work and are tested, but real-world testing is
> just starting. If no release `.dmg` is published yet, [build from source](#build-from-source).
> Bug reports are welcome in [Issues](https://github.com/AbdulxaqDev/claude-deck/issues).

## Philosophy

Coding with Claude Code has changed the job. You don't type most of the code any more;
you run several Claude chats at once and decide what they should do, whether to let
them do it, and whether what they did is good. The hard part isn't the code. It's your
**attention**.

Claude Deck is built around that:

1. **Your attention is what's scarce.** Deck brings you to what needs you (a permission
   request, a question, a finished task) and keeps everything else quiet.
2. **Show results, not logs.** Every chat can be read in five seconds: its task, what
   it's doing now, and what it changed. The full transcript is there when you want it.
3. **Review, don't edit.** Deck isn't an editor. You read the change, comment on a line,
   and send it back, like a code review.
4. **The terminal stays the engine.** Deck runs the official `claude` CLI unchanged. It
   adds oversight on top and never replaces Claude Code.
5. **Evidence, not promises.** Deck shows what really happened, from the record, and says
   "unclear" when it doesn't know.
6. **Local and private.** No account, no cloud, no telemetry.

## Features

### Directing your Claudes

- **Proof check**: Claude says "done, all tests pass". Did they? Deck reads the chat's own
  record and tells you which tests, builds, type checks and linters really ran, whether
  they passed, and whether the code **changed afterwards**. It never guesses: if a command
  hides its result (`npm test | tail`), Deck says "unclear". One click asks Claude to
  prove it. ([How it works](#how-the-proof-check-works))
- **Not mentioned**: the important things Claude did but left out of its report: a deleted
  or skipped test, a new package, a push, a change outside the project, discarded work, a
  silenced warning. It stays silent otherwise. **Ask why** or **That's fine**.
  ([How it works](#how-not-mentioned-works))
- **Up next**: line up tasks for a chat. Deck sends the next one only when Claude has
  finished **and the proof check passes**. It stops and tells you if tests failed, if
  Claude asked you something, or if you interrupted it.
- **How your last chats ended**: open a project and see at once which of your recent
  chats really ended with passing tests.
- **Collision warning**: two chats changed the same file in the last hour? Deck shows
  which chats and files, and **Tell both chats** asks them to re-read the files and keep
  each other's changes.
- **Inbox (⌘I)**: one list of everything that needs you, across all projects. That covers
  permission requests, chats waiting for an answer, and finished chats with their final
  report. Reply to a finished chat without opening it, or jump straight into it.
- **Voice input (⌘⇧D)**: speak and watch the words appear, then press Enter to put them into
  your message. It never sends by itself. Offline, with Apple's on-device engine; your voice
  is never saved. Code words and your project's names are written correctly. English, macOS
  26 or newer.
- **Tell Deck what to do (⌘⇧Space)**: say or type "open project bookshop", "open the checkout
  chat", "new chat called login page", "inbox" or "dark theme". Plain rules and name matching
  do the work, offline and at once. If they find nothing, Apple's on-device model may suggest
  a command, and you confirm it. A command can only open things or start an empty chat.
- **Approve from Deck**: when Claude asks for permission (run a command, edit a file, fetch
  a URL), Deck shows the request with **Allow**, **Always allow** (Claude Code's own
  suggested rule), **Deny** (with an optional "do this instead" message) or **Answer in
  terminal**. It appears above the chat and in the Inbox, and the Dock icon bounces when
  Deck is in the background.
- **Review (⌘E)**: a side panel per chat with its task, latest request, what it's doing
  now, stats and its latest report. Below that are **the files it changed**, with a
  syntax-highlighted diff (from git, or rebuilt from the conversation outside a git repo).
- **Line comments**: click any diff line, write a comment, collect a few, and **Send to
  chat**. Claude gets them as one review message with file and line references.
- **Hand-off**: send a chat's task, changed files and latest report to another chat in
  one click, so parallel chats stay in sync.
- **Today (⌘D)**: what Claude did today in each project: chats, prompts, files changed
  and the final report of each conversation.
- **Your chats come back** after a restart or an update, paused until you click them.
- **What's new**: after an update, each new feature comes with steps to try it, and buttons
  for "It works" or "Problem".
- **Live step line**: under each chat's name in the sidebar, what it's doing right now
  (`Edit src/api.ts`, `Bash npm test`…), or how it ended (`12 tests passed · 3 files`).

### Running chats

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
- **Chats running in other terminals**: a Claude Code session of the project that is running
  in iTerm, Terminal, VS Code, tmux and so on appears under CHATS with a tag such as `iTerm`.
  Click it for a read-only live view of the conversation, or **Take over** to continue it
  inside Claude Deck.
- **Themes**: 26 color themes (12 light, 14 dark) for the app and the terminals, with
  live previews. Choose one, or **Match macOS** to switch between a light and a dark theme
  with your Mac. Open them from **Themes** at the bottom of the sidebar or with ⌘,.
  `node scripts/theme-contrast.mjs` checks every theme's contrast.
- **Collapsible sidebar**: the button next to the window buttons (or ⌘B) folds the
  sidebar into a slim rail of chat icons with their status. Drag its edge to resize it.
- **Restart in place**: when the process in a chat exits, press Enter and it resumes the
  same session.
- **Clean shutdown**: quitting kills every chat's process group.

## Install

### Download

Download the latest `.dmg` from the [Releases](../../releases) page. The build is
universal (Apple Silicon + Intel).

The app is **not notarized** by Apple (that needs a paid developer account), so macOS
blocks it the first time. Open it once, close the message, then go to **System Settings →
Privacy & Security** and click **Open Anyway** (offered for about an hour after the
attempt). macOS remembers the choice. On older versions you can also Control-click the app
and choose **Open**.

Removing the quarantine flag (`xattr -dr com.apple.quarantine "/Applications/Claude
Deck.app"`) also works, but it switches off Gatekeeper's check for that app. Only do this
as a last resort, and only after verifying your download (below).

### Verify your download

Each release includes a `SHA256SUMS.txt` and a GitHub build-provenance attestation. Use
them to confirm that the file came from this repository's release workflow:

```sh
shasum -a 256 -c SHA256SUMS.txt --ignore-missing
gh attestation verify "Claude Deck_0.1.2_universal.dmg" --repo AbdulxaqDev/claude-deck
```

You also need [Claude Code](https://docs.anthropic.com/en/docs/claude-code) installed so
that `claude` works in your terminal. If Claude Deck can't find it, it shows a banner with
a link to the install guide.

### Build from source

Requirements: macOS 11+, Rust (stable), Node.js 20+, Xcode command line tools 26+ (for voice input).

```sh
git clone https://github.com/AbdulxaqDev/claude-deck.git && cd claude-deck
npm ci
npm run tauri dev          # run in development
npm run tauri build        # release build → src-tauri/target/release/bundle/macos/Claude Deck.app (+ .dmg)
```

## Updates

Claude Deck updates itself from [GitHub Releases](../../releases):

- It checks 5 seconds after launch and then every 6 hours. Automatic checks fail silently
  when you're offline. You can also choose **Claude Deck → Check for Updates…** at any time.
- When a new version is out, a banner at the bottom of the sidebar shows **Update vX.Y.Z
  available** with **Restart to update** and **Later**.
- Restarting downloads the update with a progress bar and installs it. If chats are still
  running, you're asked to confirm first, because restarting stops them (they can be
  resumed from History). Then the app relaunches.
- Updates are signed: the app checks every download against the public key in
  `src-tauri/tauri.conf.json` before installing it.

You only need to download the `.dmg` once.

**Maintainers:** releases are built by `.github/workflows/release.yml` when you push a `v*`
tag. It needs two repository secrets, `TAURI_SIGNING_PRIVATE_KEY` (the contents of the
private key file) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Bump the version in
`package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json` before tagging. The workflow runs in the `release` environment
(add required reviewers there) and creates a **draft** release, which also gets `SHA256SUMS.txt`
and a provenance attestation. Users only receive the update once you publish the draft.
Local signed build:

```sh
TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/claude-deck.key)" \
TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$(cat ~/.tauri/claude-deck.key.password)" \
npm run tauri build
```

## Usage

1. **Open project** (⌘O) and pick a folder.
2. **New chat** (⌘T): type a name (or leave it empty) and press Enter. Claude Code starts
   with a fresh `--session-id`.
3. Switch chats with a click or ⌘1…9. Background chats keep running.
4. Click an entry under **History** to resume an older session.

Every shortcut is optional: each action is also a click away. **Help → Keyboard
Shortcuts** (⌘/) shows the full list, including Claude Code's own keys.

| Shortcut | Action |
|---|---|
| ⌘T | New chat (inline name prompt) |
| ⌘R | Rename the current chat (or double-click it, or click ✎) |
| ⌘W | Close current chat (asks first) |
| ⌘O | Open project |
| ⌘1 … ⌘9 | Switch to chat 1…9 |
| ⌘⇧[ / ⌘⇧] | Previous / next chat |
| ⌘J | Next chat that needs you (any project) |
| ⌘K | Search all chats, in every recent project (type, ↑ ↓, Enter) |
| ⌘L | Put the cursor back in the terminal |
| ⌘I / ⌘D / ⌘E | Inbox / Today / Review |
| ⌘B | Show or hide the sidebar |
| ⌘, | Themes |
| ⌘⇧L | Switch between your light and dark theme |
| ⌘/ | Keyboard shortcuts |
| ⌘C / ⌘V | Copy selection / paste |
| ⌘A | Select all terminal text |
| ⌘⇧D | Voice input: start, then insert the text |
| ⌘⇧Space | Tell Deck what to do, by voice or by typing |
| ⇧Enter or ⌥Enter | Newline in the Claude prompt |
| ⌘← / ⌘→, ⌥← / ⌥→ | Line start/end, word left/right |
| ⌘-click | Open link |
| Double-click a chat | Rename |
| Enter (in an exited chat) | Restart and resume the session |

The list lives in `src/shortcuts.ts`; a test checks it against the menu in
`src-tauri/src/main.rs`.

## Chats running in other terminals

When a Claude Code session of the current project is running outside Claude Deck, it shows up
under **CHATS** with a tag naming the terminal it runs in (`iTerm`, `Terminal`, `VS Code`,
`tmux`, `Warp`, … or `external`).

- **Detection** comes from the process table, read directly from the kernel (libproc). A
  `claude` process counts when its working folder is the project folder, unless Claude Deck
  started it. If its command line names a session (`--resume <id>` or `--session-id <id>`),
  that's an exact match. Otherwise it's matched to the most recently written transcript
  that was modified after the process started or within the last 2 minutes, one transcript
  per process. The terminal name comes from the process's `TERM_PROGRAM` (or `TMUX`).
- **When the list updates**: on filesystem events in the project's transcript folder, when
  the window gets focus, and every 5 s while the window is focused (process list only).
- **Status icon**: a spinner while the transcript is being written or Claude is in the
  middle of a turn, otherwise a dim dot.
- **Live view (read-only)** shows the transcript as a conversation: your prompts, Claude's
  replies (basic Markdown), and tool calls as one-line summaries that you click to expand
  their output. Thinking is hidden. The view follows new writes to the `.jsonl` as they
  happen; when you've scrolled up, a **Jump to latest** button appears instead. Large
  transcripts start from their last 4 MB.
- **Take over** asks for confirmation, sends SIGTERM to that `claude` process, waits up to
  3 s for it to exit, and then resumes the same session in a normal Claude Deck chat
  (`claude --resume <id>`). The other terminal window stays open, back at its shell
  prompt.
- Clicking a **History** entry that's live elsewhere opens the live view. It never starts a
  second copy of the session.

## How live status works

Each chat's PTY gets two environment variables:

- `CLAUDE_DECK_SOCK`: path of a unix socket the app listens on (`~/.claude-deck/run/deck-<pid>.sock`, mode 0600).
- `CLAUDE_DECK_CHAT`: the chat's id.

Claude Code [hooks](https://docs.anthropic.com/en/docs/claude-code/hooks) run a tiny POSIX
sh helper, `~/.claude-deck/bin/claude-deck-hook <state>`. When both variables are set, it
sends `"<chat id> <state>"` to the socket in the background (via `nc -U`). Outside Claude
Deck it exits immediately. Apart from permission requests, which wait for your answer in
Deck, it never prints or blocks. It always exits 0.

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
    ],
    "PermissionRequest": [
      { "hooks": [ { "type": "command", "command": "\"$HOME/.claude-deck/bin/claude-deck-hook\" permission", "timeout": 3600 } ] }
    ]
  }
}
```

For `notification`, the helper reads the hook JSON from stdin: `permission_prompt` maps to
*needs input* and `idle_prompt` to *rest* (idle, but maybe interrupted, so the task queue
stays put). `permission` asks the app and prints your decision. Run with no argument, it works out the state
from `hook_event_name`.

Chats started before you enable the hooks show icons once they're restarted.

## How the proof check works

Deck reads the conversation record that Claude Code saves locally. Nothing is re-run and
nothing leaves your Mac.

| Result | Meaning |
|---|---|
| **Tests passed** | A test run succeeded after this chat's last code change |
| **Tests / Build / Types / Lint failed** | The latest check failed |
| **Changed since last check** | Code was edited after the last check, so it no longer counts |
| **No tests run** | A build, type check or linter passed, but no tests ran |
| **Result unclear** | A check ran, but its result isn't in the record (piped output, background run) |
| **Not tested** | The chat changed code and ran no checks |

Limits:

- It knows about commands and edits made by that chat and its subagents. If another open
  chat of the project changed code after the tests passed, Deck says so. Your own edits
  aren't seen.
- Some test commands and custom scripts aren't recognized, and unusual output gives
  "unclear" rather than a guess.
- "Passed" means the tests Claude chose to run passed, not that they cover the change.
  A project whose test script does nothing will always "pass".

If you see a wrong "passed", please [open an issue](https://github.com/AbdulxaqDev/claude-deck/issues)
with the command (not your conversation). That is the bug we most want to fix.

## How "not mentioned" works

Deck compares the commands and edits in the chat's local record with your request and
Claude's final report for that turn. It uses a short list of fixed rules, not AI, and
lists an action only if neither text mentions it. Work done by subagents counts too. If a
turn is interrupted, its actions wait for the next report.

Limits: it looks for names and common English words, so a report in other words or another
language can be missed, and an unusual command may not be recognized. An empty list means
"nothing on our list", not "nothing happened". Smaller things, like a silenced
warning or a new TODO, appear only in Review. Tests that were deleted or turned off,
discarded work, force-pushes and changes to Claude Code's own settings also pause
**Up next**.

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
│ external.rs   libproc scan for claude processes in other terminals +        │
│               session attribution; SIGTERM on "Take over"                   │
│ transcript.rs incremental .jsonl tailing → view model for the live view     │
│ projects.rs   recent projects + chat names (app data dir state.json)        │
└─────────────────────────────────────────────────────────────────────────────┘
   each chat: $SHELL -l -c 'claude <args>; exec $SHELL -l'   (cwd = project)
   env: TERM=xterm-256color COLORTERM=truecolor TERM_PROGRAM=ClaudeDeck
        CLAUDE_NO_TMUX=1 CLAUDE_DECK_SOCK=… CLAUDE_DECK_CHAT=…
```

There are no busy loops. PTY I/O uses blocking reads, status updates come in over the socket,
and history and live views refresh on filesystem events. The only timer is the 5 s
process-list check for external sessions, and it runs only while the window is focused.

## Security

What Claude Deck can do on your Mac, and where it writes:

- **Runs processes:** your login shell, which runs `claude` in a project folder you picked
  in the native folder dialog. The arguments are built in Rust and limited to
  `--session-id=<uuid>` or `--resume=<uuid>`. The web UI can't pass other flags or
  choose other folders.
- **Reads:** transcripts under `~/.claude/projects` (history and live view), and the
  process table for your own user. For other `claude` processes it reads only the working
  folder, the arguments, and four environment variables (`TERM_PROGRAM`, `TMUX`,
  `CLAUDE_DECK_CHAT` and `CLAUDE_DECK_SOCK`). Everything else in another process's
  environment is discarded. When you start voice input, Deck also reads the file, function
  and class names of that chat's project, to spell them correctly.
- **Types into chats:** only text you send or line up, and only while a `claude` process
  owns that chat's terminal, is finished, and shows no prompt or menu. This is checked in
  Rust for the paste and again for Enter. Control characters are removed. Dictated text can also
  be added while Claude is working, but Deck never presses Enter for it.
- **Runs git** to show diffs, with the repository's own hooks, filters, external diff and
  pager commands switched off.
- **Stops processes:** its own chats, and an external `claude` process only after you
  confirm **Take over**. It checks the PID and start time again right before signalling.
- **Writes:**
  - `~/Library/Application Support/io.github.claudedeck/state.json` (0600)
  - `~/Library/Application Support/io.github.claudedeck/voice/`: a copy of the voice helper,
    checked against the signed original each time you use voice input
  - `~/.claude-deck/` (0700): the hook helper and the status socket
  - `~/.claude/settings.json`, only when you enable live status. This uses a one-time
    0600 backup, an atomic replace that keeps the file's mode (and a symlink, if it is
    one), and leaves other hooks untouched. **Disable** removes exactly the entries Deck
    added.
- **Microphone:** only the small "Claude Deck Voice" helper asks for it, and only when you
  start voice input. It has its own macOS permission, apart from Deck, so commands in your
  chats don't get the microphone through Deck. The helper runs only when the signed, hardened
  Deck app itself started it and reads its output. (A build from source without a certificate
  has a weaker check.) For the same reason, Claude Code's own `/voice`
  isn't expected to work inside Deck. Audio stays in memory.
- **Network:** none, except the update check (GitHub Releases over HTTPS). Updates are
  installed only if they're signed with the project's key, including the signed version
  number.
- **Web UI:** Tauri capabilities are least-privilege: http(s) links only, no file-system
  or shell access from the webview, and a frozen JavaScript prototype.

Report vulnerabilities privately; see [SECURITY.md](SECURITY.md).

## FAQ

**Is this official?** No. Claude Deck is a community project and isn't affiliated with or
endorsed by Anthropic. "Claude" and "Claude Code" are trademarks of Anthropic, PBC.

**Does it change how Claude Code works?** No. It runs the same `claude` CLI you use in
a terminal, with your login shell's environment. The only file it changes outside its own
folders is `~/.claude/settings.json`, and only when you enable live status.

**Where is my data?** Recent projects and chat names are stored in
`~/Library/Application Support/io.github.claudedeck/state.json`. Conversations stay where
Claude Code keeps them (`~/.claude/projects`).

**Claude isn't found.** The app runs `claude` through your login shell (`$SHELL -l`) and
also checks `~/.local/bin`, `~/.claude/local`, `/opt/homebrew/bin` and `/usr/local/bin`. If
`claude` only gets onto your `PATH` in `~/.zshrc`, move that `PATH` line to `~/.zprofile`.

**Does it work on Linux or Windows?** Not yet. It targets macOS. Most of the code is
portable, but this hasn't been tested on other platforms.

## Roadmap

- Font settings
- Search in terminal and in history
- Drag to reorder chats; pin projects
- Native notifications when a background chat needs you
- Approve from the Inbox for chats running in other terminals
- Notarized builds; Linux support

## Contributing

PRs are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[GPL-3.0](LICENSE) © 2026 AbdulxaqDev. You can use, study, change and share Claude Deck. If
you distribute a changed version, you must publish its source under the same license and
keep the copyright notice. Versions up to 0.2.0 were released under the MIT license.
