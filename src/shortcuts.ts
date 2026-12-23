// Every keyboard shortcut, in one list: the Shortcuts page shows it, and a Rust test
// (src-tauri/src/menu_keys.rs) checks that each `menu` entry matches the accelerator
// of the same menu item in src-tauri/src/main.rs. Keep both in sync.
// No imports here, so scripts can read this file directly.

export interface Shortcut {
  /** Keys to press, e.g. ["⌘", "B"]. Several alternatives are joined with "or". */
  keys: string[][];
  label: string;
  /** Short extra help. */
  hint?: string;
  /** Between alternatives: "or" (default), or "/" for two related actions. */
  sep?: string;
  /** Native menu item id and its accelerator, for app shortcuts. */
  menu?: { id: string; accel: string };
}

export interface ShortcutGroup {
  title: string;
  note?: string;
  items: Shortcut[];
}

/** "CmdOrCtrl+Shift+[" → ["⌘", "⇧", "["] */
export function accelKeys(accel: string): string[] {
  const names: Record<string, string> = { CmdOrCtrl: "⌘", Cmd: "⌘", Shift: "⇧", Alt: "⌥", Option: "⌥", Ctrl: "⌃", Control: "⌃" };
  return accel.split("+").map((p) => names[p] ?? (p === "Space" ? p : p.toUpperCase()));
}

const app = (id: string, accel: string, label: string, hint?: string): Shortcut => ({ keys: [accelKeys(accel)], label, hint, menu: { id, accel } });
const keys = (k: string[][], label: string, hint?: string, sep?: string): Shortcut => ({ keys: k, label, hint, sep });

export const SHORTCUT_GROUPS: ShortcutGroup[] = [
  {
    title: "Chats",
    items: [
      app("new_chat", "CmdOrCtrl+T", "New chat", "Type a name, or just press Enter"),
      app("rename_chat", "CmdOrCtrl+R", "Rename this chat", "Or double-click it, or click ✎"),
      app("close_chat", "CmdOrCtrl+W", "Close this chat", "Asks first"),
      keys([["⌘", "1 – 9"]], "Go to chat 1 … 9", "In the order of the list"),
      app("prev_chat", "CmdOrCtrl+Shift+[", "Previous chat"),
      app("next_chat", "CmdOrCtrl+Shift+]", "Next chat"),
      app("next_attention", "CmdOrCtrl+J", "Next chat that needs you", "Permission, question or finished"),
      app("find_chat", "CmdOrCtrl+K", "Search all chats", "Every recent project. Type, ↑ ↓, Enter"),
      app("focus_terminal", "CmdOrCtrl+L", "Type in the chat", "Puts the cursor back in the terminal"),
      app("command", "CmdOrCtrl+Shift+Space", "Tell Deck what to do", "Say or type “open project …”, “inbox”, “dark theme” …"),
      app("open_project", "CmdOrCtrl+O", "Open project"),
    ],
  },
  {
    title: "Views",
    items: [
      app("show_inbox", "CmdOrCtrl+I", "Inbox", "Everything that needs you"),
      app("show_today", "CmdOrCtrl+D", "Today", "What Claude did today"),
      app("show_system", "CmdOrCtrl+Shift+M", "System monitor", "CPU, GPU, memory, network, temperatures"),
      app("toggle_sidebar", "CmdOrCtrl+B", "Show or hide the sidebar"),
      app("show_shortcuts", "CmdOrCtrl+/", "This page"),
      app("appearance", "CmdOrCtrl+,", "Themes"),
      app("toggle_light_dark", "CmdOrCtrl+Shift+L", "Switch light / dark theme"),
    ],
  },
  {
    title: "Review",
    items: [
      app("toggle_review", "CmdOrCtrl+E", "Open or close Review", "Files this chat changed, proof, Up next"),
      keys([["Click"]], "Comment on a diff line", "Then “Send to chat”"),
    ],
  },
  {
    title: "Terminal",
    items: [
      app("voice_input", "CmdOrCtrl+Shift+D", "Voice input", "Speak, then press Enter to put the text in your message"),
      keys([["⌘", "C"], ["⌘", "V"]], "Copy / paste", undefined, "/"),
      app("select_all", "CmdOrCtrl+A", "Select all terminal text"),
      keys([["⇧", "Enter"], ["⌥", "Enter"]], "New line in your message"),
      keys([["⌘", "←"], ["⌘", "→"]], "Start / end of the line", undefined, "/"),
      keys([["⌥", "←"], ["⌥", "→"]], "Word left / right", undefined, "/"),
      keys([["⌘", "⌫"]], "Delete the whole line"),
      keys([["⌥", "⌫"]], "Delete the word before"),
      keys([["⌘", "Click"]], "Open a link"),
      keys([["Enter"]], "Restart a chat that stopped", "Resumes the same conversation"),
    ],
  },
  {
    title: "Claude Code",
    note: "Claude Code's own keys. Type them in the chat.",
    items: [
      keys([["Esc"]], "Stop Claude", "Claude keeps the work done so far"),
      keys([["Esc", "Esc"]], "Clear your message, or go back", "With an empty message: rewind to an earlier point"),
      keys([["⇧", "Tab"]], "Change permission mode", "Manual → Accept edits → Plan …"),
      keys([["⌃", "C"]], "Stop, or clear your message", "Twice quits Claude Code"),
      keys([["↑"], ["↓"]], "Earlier messages you sent", undefined, "/"),
      keys([["⌃", "R"]], "Search messages you sent"),
      keys([["⌃", "O"]], "Show the full transcript", "Every tool call in detail"),
      keys([["⌃", "T"]], "Show or hide Claude's to-do list"),
      keys([["⌃", "B"]], "Run the current command in the background"),
      keys([["⌃", "G"]], "Write your message in your text editor"),
      keys([["⌃", "S"]], "Put your message aside, then bring it back"),
      keys([["⌃", "V"]], "Paste an image"),
      keys([["⌃", "L"]], "Redraw the screen", "If it looks broken"),
      keys([["⌃", "_"]], "Undo typing"),
    ],
  },
  {
    title: "Start your message with",
    note: "Typed at the start of a message in Claude Code.",
    items: [
      keys([["/"]], "Commands and skills", "For example /clear, /model, /theme"),
      keys([["!"]], "Run a shell command", "Claude sees the output"),
      keys([["@"]], "Mention a file"),
      keys([["?"]], "Claude Code's own shortcut list", "On an empty message"),
    ],
  },
];
