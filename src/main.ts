import "./styles.css";
import { invoke, Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, ask } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ChatTerminal } from "./terminal";
import {
  Sidebar,
  type ChatStatus,
  type Editing,
  type RecentProject,
  type SessionInfo,
} from "./sidebar";

const INSTALL_URL = "https://docs.anthropic.com/en/docs/claude-code";

interface Chat {
  id: string;
  project: string;
  name: string;
  sessionId: string;
  status: ChatStatus;
  unread: boolean;
  exited: boolean;
  term: ChatTerminal;
}

interface HooksStatus {
  enabled: boolean;
  partial: boolean;
  scriptInstalled: boolean;
  settingsPath: string;
  snippet: string;
  error: string | null;
}

interface AppInfo {
  home: string;
  version: string;
  statusSocket: boolean;
  hooksPromptDismissed: boolean;
}

// ---------------------------------------------------------------- state
const S = {
  projects: [] as RecentProject[],
  current: null as RecentProject | null,
  chats: [] as Chat[],
  activeByProject: new Map<string, string>(),
  history: [] as SessionInfo[],
  menuOpen: false,
  editing: null as Editing,
  draft: "",
  hooks: null as HooksStatus | null,
  hooksPromptDismissed: true,
  info: null as AppInfo | null,
};

const $ = (id: string) => document.getElementById(id)!;
const terminalsEl = $("terminals");
const sidebar = new Sidebar($("sidebar"), {
  toggleMenu: (open) => {
    S.menuOpen = open ?? !S.menuOpen;
    render();
  },
  selectProject: (p) => void switchProject(p),
  removeProject: async (p) => {
    S.projects = await invoke<RecentProject[]>("project_remove", { path: p });
    render();
  },
  openProject: () => void pickProject(),
  selectChat: (id) => {
    activateChat(id);
    focusActive();
  },
  startNewChat: () => startNewChat(),
  startRename: (id) => {
    const c = chatById(id);
    if (!c) return;
    S.editing = { kind: "rename", chatId: id };
    S.draft = c.name;
    render();
  },
  draftChanged: (v) => (S.draft = v),
  commitEdit: () => void commitEdit(),
  cancelEdit: () => {
    S.editing = null;
    render();
    focusActive();
  },
  closeChat: (id) => void closeChat(id),
  openHistory: (s) => void openHistory(s),
  openHooks: () => void openHooksModal(),
  dismissHooksPrompt: () => {
    S.hooksPromptDismissed = true;
    void invoke("set_hooks_prompt_dismissed", { dismissed: true });
    render();
    focusActive();
  },
});

// ---------------------------------------------------------------- helpers
const chatById = (id: string) => S.chats.find((c) => c.id === id);
const projectChats = (p = S.current?.path) => S.chats.filter((c) => c.project === p);
const activeChat = (): Chat | undefined => {
  if (!S.current) return undefined;
  const id = S.activeByProject.get(S.current.path);
  return id ? chatById(id) : undefined;
};
const needsAttention = (c: Chat) => c.status === "waiting" || (c.unread && c.status === "done");

function focusActive() {
  requestAnimationFrame(() => {
    const a = document.activeElement;
    if (a instanceof HTMLInputElement) return;
    activeChat()?.term.focus();
  });
}

function render() {
  const active = activeChat();
  sidebar.render({
    projects: S.projects,
    current: S.current,
    menuOpen: S.menuOpen,
    otherAttention: S.chats.filter((c) => c.project !== S.current?.path && needsAttention(c)).length,
    chats: projectChats().map((c) => ({
      id: c.id,
      name: c.name,
      status: c.status,
      unread: c.unread,
      exited: c.exited,
      active: c === active,
    })),
    history: S.history,
    editing: S.editing,
    draft: S.draft,
    hooks: S.hooks ? { enabled: S.hooks.enabled, error: S.hooks.error } : null,
    showHooksPrompt: !S.hooksPromptDismissed && !!S.info?.statusSocket,
  });
  $("title-chat").textContent = active ? active.name : S.current ? S.current.name : "Claude Deck";
  $("title-path").textContent = S.current ? S.current.path.replace(S.info?.home ?? "\0", "~") : "";
  renderEmpty(active);
  updateBadge();
}

let lastBadge = -1;
function updateBadge() {
  const n = S.chats.filter(needsAttention).length;
  if (n === lastBadge) return;
  lastBadge = n;
  void invoke("set_badge", { count: n });
}

function renderEmpty(active: Chat | undefined) {
  const el = $("empty");
  if (active) {
    el.hidden = true;
    return;
  }
  el.hidden = false;
  el.replaceChildren();
  const card = el.appendChild(document.createElement("div"));
  card.className = "empty-card";
  const title = card.appendChild(document.createElement("h1"));
  const p = card.appendChild(document.createElement("p"));
  const btn = card.appendChild(document.createElement("button"));
  btn.className = "btn primary";
  const kbd = document.createElement("span");
  kbd.className = "kbd";
  if (!S.current) {
    title.textContent = "Claude Deck";
    p.textContent = "Open a project folder to run Claude Code chats side by side.";
    btn.textContent = "Open project… ";
    kbd.textContent = "⌘O";
    btn.onclick = () => void pickProject();
  } else {
    title.textContent = S.current.name;
    p.textContent = "No chats open in this project. Start a new one or resume a session from History.";
    btn.textContent = "New chat ";
    kbd.textContent = "⌘T";
    btn.onclick = () => startNewChat();
  }
  btn.appendChild(kbd);
}

// ---------------------------------------------------------------- projects
async function pickProject() {
  S.menuOpen = false;
  render();
  const dir = await openDialog({ directory: true, multiple: false, title: "Open project folder" });
  if (typeof dir === "string" && dir) await switchProject(dir);
  else focusActive();
}

async function switchProject(path: string) {
  S.menuOpen = false;
  S.editing = null;
  try {
    S.projects = await invoke<RecentProject[]>("project_touch", { path });
  } catch (e) {
    await ask(String(e), { title: "Cannot open project", kind: "error", okLabel: "OK", cancelLabel: "Remove from recents" }).then(
      async (ok) => {
        if (!ok) S.projects = await invoke<RecentProject[]>("project_remove", { path });
      },
    );
    render();
    return;
  }
  S.current = S.projects.find((p) => p.path === path) ?? null;
  S.history = [];
  void invoke("history_watch", { project: path });
  showActiveTerminal();
  render();
  void refreshHistory();
  focusActive();
}

// ---------------------------------------------------------------- chats
function showActiveTerminal() {
  const active = activeChat();
  for (const c of S.chats) if (c !== active) c.term.hide();
  if (active) {
    active.term.show();
    if (active.unread) active.unread = false;
  }
}

function activateChat(id: string) {
  const c = chatById(id);
  if (!c) return;
  if (S.current?.path !== c.project) {
    S.activeByProject.set(c.project, id);
    void switchProject(c.project);
    return;
  }
  S.activeByProject.set(c.project, id);
  showActiveTerminal();
  render();
}

function startNewChat() {
  if (!S.current) {
    void pickProject();
    return;
  }
  S.editing = { kind: "new" };
  S.draft = "";
  render();
}

async function commitEdit() {
  const ed = S.editing;
  const name = S.draft.trim();
  S.editing = null;
  if (ed?.kind === "new") {
    const n = projectChats().length + 1;
    await createChat(name || `Chat ${n}`, null, !!name);
  } else if (ed?.kind === "rename") {
    const c = chatById(ed.chatId);
    if (c && name && name !== c.name) {
      c.name = name;
      void invoke("set_chat_name", { sessionId: c.sessionId, name });
    }
    render();
  }
  focusActive();
}

function makeTerminal(chat: Omit<Chat, "term">): ChatTerminal {
  let resizeTimer = 0;
  return new ChatTerminal(terminalsEl, {
    onInput: (data, binary) => {
      const c = chatById(chat.id);
      if (!c) return;
      if (c.exited) {
        if (data.includes("\r")) void restartChat(c);
        return;
      }
      invoke("pty_write", { chatId: c.id, data, binary }).catch(() => {});
    },
    onResize: (cols, rows) => {
      clearTimeout(resizeTimer);
      resizeTimer = window.setTimeout(() => {
        invoke("pty_resize", { chatId: chat.id, cols, rows }).catch(() => {});
      }, 30);
    },
    openLink: (url) => void openUrl(url),
  });
}

async function createChat(name: string, resumeId: string | null, persistName: boolean) {
  const project = S.current;
  if (!project) return;
  const base = {
    id: crypto.randomUUID(),
    project: project.path,
    name,
    sessionId: resumeId ?? crypto.randomUUID(),
    status: null as ChatStatus,
    unread: false,
    exited: false,
  };
  const chat: Chat = { ...base, term: makeTerminal(base) };
  S.chats.push(chat);
  S.activeByProject.set(project.path, chat.id);
  showActiveTerminal();
  render();
  if (persistName) void invoke("set_chat_name", { sessionId: chat.sessionId, name });
  await spawnPty(chat, resumeId ? ["--resume", resumeId] : ["--session-id", chat.sessionId]);
  void refreshHistory();
  focusActive();
}

async function spawnPty(chat: Chat, args: string[]) {
  const ch = new Channel<unknown>();
  ch.onmessage = (m) => {
    if (m instanceof ArrayBuffer) chat.term.write(new Uint8Array(m));
    else if (m instanceof Uint8Array) chat.term.write(m);
    else if (Array.isArray(m)) chat.term.write(new Uint8Array(m as number[]));
    else if (typeof m === "string") chat.term.write(m);
  };
  chat.term.fitNow();
  try {
    await invoke("pty_spawn", {
      chatId: chat.id,
      cwd: chat.project,
      args,
      cols: chat.term.term.cols,
      rows: chat.term.term.rows,
      onData: ch,
    });
    chat.term.markSizeSent();
    chat.exited = false;
  } catch (e) {
    chat.exited = true;
    chat.term.write(`\r\n\x1b[31mFailed to start: ${String(e)}\x1b[0m\r\n\x1b[2m[press Enter to retry]\x1b[0m\r\n`);
  }
  render();
}

async function restartChat(c: Chat) {
  if (!c.exited) return;
  c.exited = false; // guard against double Enter
  c.status = null;
  c.term.write("\x1b[2m[restarting…]\x1b[0m\r\n");
  const exists = await invoke<boolean>("session_exists", { project: c.project, sessionId: c.sessionId }).catch(() => false);
  await spawnPty(c, exists ? ["--resume", c.sessionId] : ["--session-id", c.sessionId]);
}

async function closeChat(id: string) {
  const c = chatById(id);
  if (!c) return;
  if (!c.exited) {
    const ok = await ask(`Close “${c.name}”?\n\nThis ends its running Claude Code process. The conversation stays available under History.`, {
      title: "Close chat",
      kind: "warning",
      okLabel: "Close",
      cancelLabel: "Cancel",
    });
    if (!ok) {
      focusActive();
      return;
    }
  }
  const siblings = projectChats(c.project);
  const idx = siblings.indexOf(c);
  void invoke("pty_kill", { chatId: c.id });
  c.term.dispose();
  S.chats = S.chats.filter((x) => x !== c);
  if (S.activeByProject.get(c.project) === c.id) {
    const rest = projectChats(c.project);
    const next = rest[Math.min(idx, rest.length - 1)];
    if (next) S.activeByProject.set(c.project, next.id);
    else S.activeByProject.delete(c.project);
  }
  showActiveTerminal();
  render();
  void refreshHistory();
  focusActive();
}

async function openHistory(s: SessionInfo) {
  const open = S.chats.find((c) => c.sessionId === s.sessionId);
  if (open) {
    activateChat(open.id);
  } else {
    await createChat(s.title, s.sessionId, false);
  }
  focusActive();
}

function switchByIndex(i: number) {
  const list = projectChats();
  if (list[i]) {
    activateChat(list[i].id);
    focusActive();
  }
}

function cycle(delta: number) {
  const list = projectChats();
  const a = activeChat();
  if (!list.length) return;
  const i = a ? list.indexOf(a) : -1;
  switchByIndex((i + delta + list.length) % list.length);
}

// ---------------------------------------------------------------- history
let histSeq = 0;
async function refreshHistory() {
  const project = S.current?.path;
  if (!project) return;
  const seq = ++histSeq;
  const exclude = S.chats.filter((c) => c.project === project).map((c) => c.sessionId);
  try {
    const list = await invoke<SessionInfo[]>("history_list", { project, exclude });
    if (seq !== histSeq || S.current?.path !== project) return;
    S.history = list;
    render();
  } catch {
    /* ignore */
  }
}

// ---------------------------------------------------------------- hooks setup
function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

async function openHooksModal() {
  S.hooks = await invoke<HooksStatus>("hooks_status");
  const root = $("modal-root");
  const back = el("div", "modal-back");
  const m = back.appendChild(el("div", "modal"));
  const close = () => {
    back.remove();
    document.removeEventListener("keydown", onKey, true);
    render();
    focusActive();
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      close();
    }
  };
  document.addEventListener("keydown", onKey, true);
  back.onmousedown = (e) => {
    if (e.target === back) close();
  };

  const draw = (err?: string) => {
    const st = S.hooks!;
    m.replaceChildren();
    m.appendChild(el("h2", undefined, "Status icons (Claude Code hooks)"));
    m.appendChild(
      el(
        "p",
        undefined,
        "Claude Deck shows whether each chat is working, needs your input or is done by listening to Claude Code hooks. " +
          "Enabling installs a tiny helper script and adds the entries below to your user settings. " +
          "Outside Claude Deck the helper does nothing and exits immediately.",
      ),
    );
    const p1 = m.appendChild(el("p"));
    p1.append("Helper: ");
    p1.appendChild(el("code", undefined, "~/.claude-deck/bin/claude-deck-hook"));
    const p2 = m.appendChild(el("p"));
    p2.append("Settings: ");
    p2.appendChild(el("code", undefined, st.settingsPath.replace(S.info?.home ?? "\0", "~")));
    p2.append(" — existing hooks are kept; a backup is written to ");
    p2.appendChild(el("code", undefined, "settings.json.bak-claude-deck"));
    p2.append(" before any change.");
    m.appendChild(el("pre", undefined, st.snippet));
    const status = st.error
      ? `Problem: ${st.error}`
      : st.enabled
        ? "Status: enabled."
        : st.partial
          ? "Status: partially enabled (some entries missing). Enable again to repair."
          : "Status: not enabled.";
    m.appendChild(el("p", st.error ? "error" : undefined, status));
    if (err) m.appendChild(el("p", "error", err));
    const actions = m.appendChild(el("div", "actions"));
    const cancel = actions.appendChild(el("button", "btn", "Close"));
    cancel.onclick = close;
    if (st.enabled || st.partial) {
      const dis = actions.appendChild(el("button", "btn", "Disable"));
      dis.onclick = async () => {
        try {
          S.hooks = await invoke<HooksStatus>("hooks_disable");
          draw();
        } catch (e) {
          draw(String(e));
        }
      };
    }
    if (!st.enabled) {
      const en = actions.appendChild(el("button", "btn primary", "Enable"));
      en.onclick = async () => {
        try {
          S.hooks = await invoke<HooksStatus>("hooks_enable");
          S.hooksPromptDismissed = true;
          void invoke("set_hooks_prompt_dismissed", { dismissed: true });
          draw();
          m.appendChild(el("p", undefined, "Done. Takes effect for chats started (or restarted) from now on."));
        } catch (e) {
          draw(String(e));
        }
      };
    }
  };
  draw();
  root.appendChild(back);
}

// ---------------------------------------------------------------- claude check
async function checkClaude() {
  const r = await invoke<{ found: boolean; path: string | null }>("check_claude");
  const b = $("banner");
  if (r.found) {
    b.hidden = true;
    return;
  }
  b.replaceChildren();
  b.appendChild(el("span", "grow", "Claude Code (the `claude` command) was not found in your login shell's PATH."));
  const link = b.appendChild(el("button", "btn", "Install guide"));
  link.onclick = () => void openUrl(INSTALL_URL);
  const again = b.appendChild(el("button", "btn", "Re-check"));
  again.onclick = () => void checkClaude();
  b.hidden = false;
}

// ---------------------------------------------------------------- events
function onMenu(id: string) {
  if (document.querySelector(".modal-back")) return;
  const active = activeChat();
  switch (id) {
    case "new_chat":
      startNewChat();
      break;
    case "open_project":
      void pickProject();
      break;
    case "close_chat":
      if (active) void closeChat(active.id);
      break;
    case "next_chat":
      cycle(1);
      break;
    case "prev_chat":
      cycle(-1);
      break;
    case "select_all": {
      const a = document.activeElement;
      if (a instanceof HTMLInputElement) a.select();
      else active?.term.selectAll();
      break;
    }
    default:
      if (id.startsWith("chat_")) switchByIndex(Number(id.slice(5)) - 1);
  }
}

async function init() {
  await listen<string>("menu", (e) => onMenu(e.payload));
  await listen<{ chatId: string; state: string }>("chat-state", (e) => {
    const c = chatById(e.payload.chatId);
    if (!c) return;
    const s = (e.payload.state === "clear" ? null : e.payload.state) as ChatStatus;
    if (s === "done") {
      const seen = c.term.isVisible && document.hasFocus();
      if (c.status !== "done") c.unread = !seen;
    } else {
      c.unread = false;
    }
    c.status = s;
    render();
  });
  await listen<{ chatId: string; code: number | null }>("pty-exit", (e) => {
    const c = chatById(e.payload.chatId);
    if (!c || c.exited) return;
    c.exited = true;
    c.status = null;
    c.unread = false;
    const code = e.payload.code == null ? "" : ` (code ${e.payload.code})`;
    c.term.write(`\r\n\x1b[2m[process exited${code}] — press Enter to restart\x1b[0m\r\n`);
    render();
  });
  await listen("history-changed", () => void refreshHistory());

  window.addEventListener("focus", () => {
    const a = activeChat();
    if (a?.unread) {
      a.unread = false;
      render();
    }
    void refreshHistory();
    focusActive();
  });

  // Fit the visible terminal on container resize (debounced).
  let t = 0;
  new ResizeObserver(() => {
    clearTimeout(t);
    t = window.setTimeout(() => activeChat()?.term.fitNow(), 40);
  }).observe(terminalsEl);

  // Clicking empty terminal area / title bar returns focus to the terminal.
  $("main").addEventListener("mouseup", () => {
    if (!window.getSelection()?.toString()) focusActive();
  });

  S.info = await invoke<AppInfo>("app_info");
  S.hooksPromptDismissed = S.info.hooksPromptDismissed;
  S.hooks = await invoke<HooksStatus>("hooks_status").catch(() => null);
  S.projects = await invoke<RecentProject[]>("projects_list");
  render();
  if (S.projects[0]) await switchProject(S.projects[0].path);
  void checkClaude();
}

void init();
