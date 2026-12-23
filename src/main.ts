import "./styles.css";
import { openAppearance, setDark, toggleLightDark } from "./appearance";
import { initLayout, toggleSidebar } from "./layout";
import { shortcutsPage } from "./keys";
import { invoke, Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ask, message } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ChatTerminal } from "./terminal";
import { LiveView } from "./liveview";
import { Updater } from "./updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { getCurrentWindow, UserAttentionType } from "@tauri-apps/api/window";
import { Desk, notePerms, permCard, type Choice, type DeskChat, type PermRequest, type RecapProject, type RecapSession } from "./desk";
import { holdReason, MAX_QUEUE, type QueueActions, type QueueView } from "./queue";
import { collisionMessage, findCollisions, pastCard, proofLabel, proofTone, PROVE_REQUEST, settle, type Collision } from "./trust";
import { important, openUnsaid } from "./unsaid";
import { newsCount, newsPage, type Show } from "./whatsnew";
import { ReviewPanel, type ChatSummary, type ReviewTarget } from "./review";
import { Activity, type ActChat } from "./activity";
import { SystemMonitor } from "./monitor";
import { Notifier } from "./notify";
import { VoiceInput } from "./voice";
import type { Action, Lists, Named } from "./commands";
import { icon } from "./icons";
import {
  Sidebar,
  type ChatStatus,
  type ChatView,
  type Editing,
  type RecentProject,
  type SearchRow,
  type SessionInfo,
  claudeGlyph,
} from "./sidebar";
import { byGroup, chatGroup } from "./order";
import { noteCached, noteUsage, renderLimits, renderModel, type Usage } from "./usage";

const INSTALL_URL = "https://docs.anthropic.com/en/docs/claude-code";

interface Chat {
  id: string;
  project: string;
  name: string;
  sessionId: string;
  status: ChatStatus;
  unread: boolean;
  exited: boolean;
  /** Restored after a restart; its process starts when the chat is opened. */
  asleep: boolean;
  /** Checking whether the session runs elsewhere before starting it. */
  waking: boolean;
  /** Deck is typing into Claude's prompt right now. */
  sending: boolean;
  /** Messages to send as soon as Claude finishes its current turn. */
  outbox: string[];
  /** When the terminal last showed something new. */
  outputMs: number;
  /** The user interrupted the last turn. */
  stopped: boolean;
  /** When the current or last turn started. */
  turnMs: number;
  /** The user has typed something in the terminal prompt without sending it. */
  draft: boolean;
  /** Permission prompts and questions open in the terminal. Only the user's own
   *  keys there lower this: nothing Claude or a hook reports may. */
  asks: number;
  /** Answers the user typed while Deck was showing the same request. */
  answered: number;
  /** When Deck last received a permission request of this chat. */
  requestMs: number;
  /** Levels of a menu the user may have opened (/model, Esc Esc, …). */
  menu: number;
  /** The line being typed: plain text, a command, or edited so it could be either. */
  line: "text" | "command" | "unsure";
  /** The last line sent was a command, so a new turn doesn't mean its menu closed. */
  command: boolean;
  lastKey: string;
  queue: string[];
  gate: boolean;
  /** Why the queue stopped. */
  blocked: string | null;
  term: ChatTerminal;
}

/** What is remembered across restarts (see OpenChat in projects.rs). */
interface OpenChat {
  project: string;
  sessionId: string;
  name: string;
  active: boolean;
  queue: string[];
  gate: boolean;
  /** Was running when Deck restarted for an update: start it again by itself. */
  resume?: boolean;
}

/** A session of this project running in another terminal (iTerm, …). */
interface ExternalSession {
  sessionId: string;
  pid: number;
  /** Process start time (unix seconds), re-checked by Rust before Take over. */
  start: number;
  terminal: string;
  exact: boolean;
  title: string;
  mtimeMs: number;
  status: "running" | "idle";
  /** Set locally once the external process is gone while being viewed. */
  ended?: boolean;
}

const EXT = "ext:";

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
  statusSocketError: string | null;
  hooksPromptDismissed: boolean;
}

// ---------------------------------------------------------------- state
type View = "chat" | "inbox" | "today" | "news" | "keys" | "system";
const S = {
  projects: [] as RecentProject[],
  current: null as RecentProject | null,
  chats: [] as Chat[],
  activeByProject: new Map<string, string>(),
  history: [] as SessionInfo[],
  external: [] as ExternalSession[],
  menuOpen: false,
  editing: null as Editing,
  draft: "",
  hooks: null as HooksStatus | null,
  hooksPromptDismissed: true,
  /** "Not now" on the hooks-update prompt, for this run. */
  hooksUpdateLater: false,
  info: null as AppInfo | null,
  view: "chat" as View,
  voiceOk: false,
  perms: [] as PermRequest[],
  /** Transcript summaries by session id. */
  summaries: new Map<string, ChatSummary>(),
  reviewOpen: false,
  /** "Not mentioned" items the user has dealt with, and new features they checked. */
  dismissed: new Set<string>(),
  collisions: [] as Collision[],
  /** Collisions the user dismissed or already passed on, by key. */
  collisionsDone: new Set<string>(),
  recap: null as RecapProject[] | null,
  recapErr: "",
  /** Saved sessions of the other recent projects, for search (loaded when search opens). */
  allHistory: new Map<string, SessionInfo[]>(),
};

const $ = (id: string) => document.getElementById(id)!;
const terminalsEl = $("terminals");
const live = new LiveView($("live"));
const updater = new Updater(() => render());
live.onAction = () => void takeOverActive();
const sidebar = new Sidebar($("sidebar"), {
  toggleMenu: (open) => {
    S.menuOpen = open ?? !S.menuOpen;
    render();
  },
  selectProject: (p) => void switchProject(p),
  removeProject: async (p) => {
    S.projects = await invoke<RecentProject[]>("project_remove", { path: p });
    forgetRemembered();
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
  openHistoryIn: (p, s) => void openRecapSession(p, { sessionId: s.sessionId, title: s.title, updatedMs: s.mtimeMs, prompts: 0, files: [], lastAssistant: null }),
  searchOpened: () => void loadAllHistory(),
  openHooks: () => void openHooksModal(),
  openInbox: () => setView("inbox"),
  openToday: () => void openToday(),
  openNews: () => setView("news"),
  openShortcuts: () => setView(S.view === "keys" ? "chat" : "keys"),
  openThemes: () => showThemes(),
  openSystem: () => setView(S.view === "system" ? "chat" : "system"),
  installUpdate: () => void installUpdate(),
  dismissUpdate: () => {
    updater.dismiss();
    focusActive();
  },
  dismissHooksPrompt: () => {
    S.hooksPromptDismissed = true;
    S.hooksUpdateLater = true;
    void invoke("set_hooks_prompt_dismissed", { dismissed: true });
    render();
    focusActive();
  },
});

const desk = new Desk($("desk-view"), {
  decide: (id, choice, msg) => void decide(id, choice, msg),
  open: (id) => openFromDesk(id),
  review: (id) => {
    openFromDesk(id);
    setReview(true);
  },
  reply: (id, text) => sendToChat(id, text),
  prove: (id) => void sendToChat(id, PROVE_REQUEST),
  sendNext: (id) => void sendNext(id),
  warnBoth: (c) => void warnBoth(c),
  openSetup: () => void openHooksModal(),
  dismiss: (ids) => markDone(ids),
  dismissCollision: (c) => {
    settle(c, S.collisionsDone);
    render();
  },
  markRead: (id) => {
    const c = chatById(id);
    if (c) c.unread = false;
    render();
  },
  refresh: () => renderDesk(),
});
const review = new ReviewPanel($("review"), {
  send: (key, text) => sendToChat(key, text),
  close: () => setReview(false),
  queue: (key) => queueFor(key),
  dismissed: S.dismissed,
  dismiss: (ids) => markDone(ids),
  changedSince: (key, ms) => changedSince(key, ms),
});

// Running shells/agents per chat: strip, drawer, badges (activity.ts).
const activity = new Activity($("main"), terminalsEl, {
  chats: () => actChats(),
  changed: () => render(),
  open: (id) => {
    activateChat(id);
    focusActive();
  },
});
function actChats(): ActChat[] {
  const active = S.view === "chat" ? activeChat() : undefined;
  return S.chats.map((c) => ({
    id: c.id,
    name: c.name,
    project: c.project,
    projectName: S.projects.find((p) => p.path === c.project)?.name ?? c.project.split("/").pop() ?? "",
    sessionId: c.sessionId,
    alive: !c.exited && !c.asleep,
    active: c === active,
  }));
}
// System monitor (sidebar strip + System page) and background notifications.
const notifier = new Notifier((id) => openFromDesk(id));
const monitor = new SystemMonitor({
  open: () => setView(S.view === "system" ? "chat" : "system"),
  notificationsOn: () => notifier.enabled,
  setNotifications: (on) => (notifier.enabled = on),
});

// ---------------------------------------------------------------- helpers
const chatById = (id: string) => S.chats.find((c) => c.id === id);
const projectChats = (p = S.current?.path) => S.chats.filter((c) => c.project === p);
const activeChat = (): Chat | undefined => {
  if (!S.current) return undefined;
  const id = S.activeByProject.get(S.current.path);
  return id ? chatById(id) : undefined;
};
const activeExternal = (): ExternalSession | undefined => {
  if (!S.current) return undefined;
  const id = S.activeByProject.get(S.current.path);
  return id?.startsWith(EXT) ? S.external.find((e) => EXT + e.sessionId === id) : undefined;
};
/** Sidebar order (order.ts): needs you, working, ready, ended. ⌘1–9 and
 *  next/previous chat follow it. */
const projectEntryIds = (): string[] => sidebarChats().map((c) => c.id);
const hasPerm = (c: Chat) => S.perms.some((p) => p.chatId === c.id);
const needsAttention = (c: Chat) => hasPerm(c) || (!c.exited && c.status === "waiting") || (c.unread && c.status === "done") || !!c.blocked;

/** Sidebar/inbox one-liner for what a chat is doing. */
function stepLine(sessionId: string, status: ChatStatus): string | null {
  const s = S.summaries.get(sessionId);
  if (!s) return null;
  if (status === "running") return s.currentStep;
  if (s.stopped) return s.stopped === "error" ? "Stopped with an error" : "Stopped by you";
  if (status === "done" && s.files.length) {
    const n = `${s.files.length} file${s.files.length === 1 ? "" : "s"}`;
    const proof = s.proof.verdict === "stale" ? "Test again" : proofLabel(s.proof)?.text;
    return proof ? `${proof} · ${n}` : `Done · ${n} changed`;
  }
  return null;
}

const chatTone = (sessionId: string) => {
  const s = S.summaries.get(sessionId);
  return s && proofTone(s.proof);
};

function chatStep(c: Chat): string | null {
  if (c.asleep) return "Paused · click to continue";
  if (c.exited) return null;
  const step = c.stopped && c.status === "idle" ? "Stopped by you" : stepLine(c.sessionId, c.status);
  const n = c.queue.length + c.outbox.length;
  if (!n) return step;
  const next = c.blocked ? `${n} paused` : `${n} up next`;
  return step ? `${step} · ${next}` : next;
}

/** Open chats (and external sessions) that changed the same files recently. */
function currentCollisions(): Collision[] {
  const name = (path: string) => S.projects.find((p) => p.path === path)?.name ?? path.split("/").pop() ?? path;
  const files = (sessionId: string) => S.summaries.get(sessionId)?.files ?? [];
  return findCollisions([
    ...S.chats.filter((c) => !c.exited).map((c) => ({ id: c.id, name: c.name, projectName: name(c.project), canSend: true, files: files(c.sessionId) })),
    ...S.external
      .filter((e) => !e.ended)
      .map((e) => ({ id: EXT + e.sessionId, name: e.title, projectName: S.current?.name ?? "", canSend: false, files: files(e.sessionId) })),
  ], S.collisionsDone);
}

function markDone(ids: string[]) {
  for (const id of ids) S.dismissed.add(id);
  void invoke("dismiss", { ids }).catch(() => {});
  render();
  review.redraw();
}

/** Other open chats of the same project that changed code after `ms`. */
function changedSince(key: string, ms: number): string[] {
  const all = [
    ...S.chats.map((c) => ({ id: c.id, name: c.name, project: c.project, sessionId: c.sessionId })),
    ...S.external.map((e) => ({ id: EXT + e.sessionId, name: e.title, project: S.current?.path, sessionId: e.sessionId })),
  ];
  const me = all.find((c) => c.id === key);
  if (!me) return [];
  return all
    .filter((c) => c !== me && c.project === me.project)
    .filter((c) => S.summaries.get(c.sessionId)?.files.some((f) => f.rel && !/\.(md|txt|png|jpe?g|gif|svg)$/i.test(f.rel) && (f.lastMs ?? 0) > ms))
    .map((c) => c.name);
}

function collisionNote(id: string): string | null {
  const c = S.collisions.find((x) => x.chats.some((t) => t.id === id));
  if (!c) return null;
  const others = c.chats.filter((t) => t.id !== id).map((t) => `“${t.name}”`);
  return `${others.join(", ")} also changed ${c.files.join(", ")}`;
}

/** Tell every chat in the group about the others; settled once all were told. */
async function warnBoth(c: Collision) {
  let all = true;
  for (const t of c.chats) {
    if (!t.canSend) continue;
    const others = c.chats.filter((o) => o !== t).map((o) => o.name);
    if (!(await sendToChat(t.id, collisionMessage(others, c.files)))) all = false;
  }
  if (all) settle(c, S.collisionsDone);
  render();
}

function focusActive() {
  requestAnimationFrame(() => {
    const a = document.activeElement;
    if (a instanceof HTMLInputElement || a instanceof HTMLTextAreaElement || a instanceof HTMLSelectElement) return;
    if (S.view !== "chat" || voice.focused) return;
    if (activeExternal()) live.focus();
    else activeChat()?.term.focus();
  });
}

const projName = (path: string) => S.projects.find((p) => p.path === path)?.name ?? path.split("/").pop() ?? path;

function chatView(c: Chat, active: Chat | undefined): ChatView {
  const perm = hasPerm(c);
  return {
    id: c.id,
    name: c.name,
    status: c.status,
    unread: c.unread,
    exited: c.exited,
    active: c === active,
    step: chatStep(c),
    tone: chatTone(c.sessionId),
    perm,
    collision: collisionNote(c.id),
    activity: activity.badge(c.id),
    group: chatGroup({ ...c, perm }),
  };
}

/** The current project's chats and external sessions, in display order. */
function sidebarChats(): ChatView[] {
  const active = activeChat();
  const ext = activeExternal();
  const list = projectChats()
    .map((c) => chatView(c, active))
    .concat(
      S.external.map((e) => ({
        id: EXT + e.sessionId,
        name: e.title,
        status: e.ended ? null : e.status,
        unread: false,
        exited: !!e.ended,
        active: e === ext,
        tag: e.terminal,
        step: e.ended ? null : stepLine(e.sessionId, e.status),
        collision: collisionNote(EXT + e.sessionId),
        group: chatGroup({ status: e.ended ? null : e.status, exited: !!e.ended, unread: false }),
      })),
    );
  return byGroup(list, (c) => c.group);
}

/** Everything search can find: open chats of every project, then saved sessions. */
function searchRows(current: ChatView[], history: SessionInfo[]): SearchRow[] {
  const rows: SearchRow[] = [];
  const here = S.current?.path ?? "";
  const open = new Set(S.chats.map((c) => c.sessionId));
  for (const c of current) {
    const s = c.tag ? S.summaries.get(c.id.slice(EXT.length)) : S.summaries.get(chatById(c.id)?.sessionId ?? "");
    rows.push({ key: c.id, name: c.name, projectName: S.current?.name ?? "", projectPath: here, here: true, chat: c, text: [c.step, s?.lastAssistant?.slice(0, 300)].filter(Boolean).join(" "), rank: 0, mtimeMs: s?.updatedMs ?? 0 });
  }
  for (const c of S.chats) {
    if (c.project === here) continue;
    const s = S.summaries.get(c.sessionId);
    rows.push({ key: c.id, name: c.name, projectName: projName(c.project), projectPath: c.project, here: false, chat: chatView(c, undefined), text: [chatStep(c), s?.lastAssistant?.slice(0, 300)].filter(Boolean).join(" "), rank: 1, mtimeMs: s?.updatedMs ?? 0 });
  }
  for (const h of history) rows.push({ key: `h:${h.sessionId}`, name: h.title, projectName: S.current?.name ?? "", projectPath: here, here: true, history: h, rank: 2, mtimeMs: h.mtimeMs });
  for (const [path, list] of S.allHistory) {
    if (path === here || !S.projects.some((p) => p.path === path)) continue;
    for (const h of list) {
      if (open.has(h.sessionId)) continue;
      rows.push({ key: `h:${h.sessionId}`, name: h.title, projectName: projName(path), projectPath: path, here: false, history: h, rank: 3, mtimeMs: h.mtimeMs });
    }
  }
  return rows;
}

/** Saved sessions of every recent project, for search. Cached by Rust; at most once a minute. */
let allHistoryAt = 0;
async function loadAllHistory() {
  if (Date.now() - allHistoryAt < 60_000) return;
  allHistoryAt = Date.now();
  const projects = S.projects.filter((p) => p.path !== S.current?.path).slice(0, 20);
  await Promise.all(
    projects.map(async (p) => {
      try {
        S.allHistory.set(p.path, await invoke<SessionInfo[]>("history_list", { project: p.path, exclude: [] }));
      } catch {
        S.allHistory.delete(p.path);
      }
    }),
  );
  render();
}

function render() {
  S.collisions = currentCollisions();
  notePerms(S.perms);
  const active = activeChat();
  const ext = activeExternal();
  const extIds = new Set(S.external.map((e) => e.sessionId));
  const shown = sidebarChats();
  const history = S.history.filter((h) => !extIds.has(h.sessionId));
  sidebar.render({
    projects: S.projects,
    current: S.current,
    menuOpen: S.menuOpen,
    otherAttention: S.chats.filter((c) => c.project !== S.current?.path && needsAttention(c)).length,
    chats: shown,
    history,
    search: searchRows(shown, history),
    editing: S.editing,
    draft: S.draft,
    hooks: S.hooks
      ? { enabled: S.hooks.enabled, partial: S.hooks.partial, error: S.hooks.error ?? (S.info?.statusSocketError ? `Status socket unavailable: ${S.info.statusSocketError}` : null) }
      : null,
    showHooksPrompt: (!S.hooksPromptDismissed || (!!S.hooks?.partial && !S.hooksUpdateLater)) && !!S.info?.statusSocket,
    update: updater.state,
    view: S.view,
    version: S.info?.version ?? "",
    newsCount: newsCount(S.info?.version ?? "", S.dismissed),
    inboxCount: S.chats.filter(needsAttention).length + S.collisions.length,
    monitor: monitor.stripFor(S.view === "system"),
  });
  renderTabs();
  const titles = { inbox: "Inbox", today: "Today", news: "What's new", keys: "Shortcuts", system: "System" } as const;
  const working = S.view === "chat" && !!active && !active.exited && active.status === "running";
  $("title-chat").classList.toggle("working", working);
  $("title-chat").textContent =
    S.view !== "chat"
      ? titles[S.view]
      : active
        ? active.name
        : ext
          ? `${ext.title} · ${ext.terminal}`
          : S.current
            ? S.current.name
            : "Claude Deck";
  if (working) $("title-chat").prepend(claudeGlyph("st st-agent title-glyph"));
  // With project tabs the path is in the tab's tooltip.
  const tabs = $("title-tabs").childElementCount > 0;
  $("title-path").textContent = S.view === "news" || S.view === "keys" || S.view === "system" ? "" : S.view !== "chat" ? "All projects" : S.current && !tabs ? S.current.path.replace(S.info?.home ?? "\0", "~") : "";
  renderEmpty(active || ext);
  renderPermBar(active);
  renderDesk();
  activity.update(actChats().find((c) => c.active) ?? null);
  renderVoiceButton();
  renderUsage();
  renderFinishedButton();
  renderReviewButton();
  updateBadge();
  rememberChats();
  if (updateWhenQuiet && !busyChats().length) void restartForUpdate();
}

// ---------------------------------------------------------------- project tabs
/** Projects with open chats (and the current one) as tabs in the title bar. The
 *  order is remembered, so tabs don't jump when you switch. */
const TABS_KEY = "deck.tabs.v1";
let tabOrder: string[] = (() => {
  try {
    const v = JSON.parse(localStorage.getItem(TABS_KEY) ?? "[]");
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string").slice(0, 50) : [];
  } catch {
    return [];
  }
})();
let tabsKey = "";

function renderTabs() {
  const el = $("title-tabs");
  const open = new Set(S.chats.filter((c) => !c.exited || c.asleep).map((c) => c.project));
  if (S.current) open.add(S.current.path);
  const known = new Set(S.projects.map((p) => p.path));
  const next = [...tabOrder.filter((p) => open.has(p) && known.has(p)), ...[...open].filter((p) => known.has(p) && !tabOrder.includes(p))];
  if (next.join("\n") !== tabOrder.join("\n")) {
    tabOrder = next;
    try {
      localStorage.setItem(TABS_KEY, JSON.stringify(tabOrder));
    } catch {
      /* not saved */
    }
  }
  // One tab is just the title: show tabs from two projects on.
  const list = tabOrder.length > 1 ? tabOrder : [];
  const info = list.map((p) => {
    const chats = S.chats.filter((c) => c.project === p);
    return {
      p,
      needs: chats.filter(needsAttention).length,
      busy: chats.some((c) => !c.exited && c.status === "running"),
      on: p === S.current?.path && S.view === "chat",
    };
  });
  const key = JSON.stringify(info);
  if (key === tabsKey) return;
  tabsKey = key;
  el.replaceChildren();
  for (const t of info) {
    const b = el.appendChild(document.createElement("button"));
    b.type = "button";
    b.className = `ptab${t.on ? " on" : ""}`;
    b.setAttribute("aria-current", t.on ? "page" : "false");
    if (t.busy) b.appendChild(claudeGlyph("st st-agent ptab-glyph"));
    const name = b.appendChild(document.createElement("span"));
    name.className = "ptab-name";
    name.textContent = projName(t.p);
    if (t.needs) {
      const n = b.appendChild(document.createElement("span"));
      n.className = "ptab-badge";
      n.textContent = String(t.needs);
    }
    b.title = `${t.p.replace(S.info?.home ?? "\0", "~")}${t.needs ? `\n${t.needs} need${t.needs === 1 ? "s" : ""} you` : ""}${t.busy ? "\nClaude is working" : ""}`;
    b.onclick = () => {
      if (S.view !== "chat") setView("chat");
      if (S.current?.path !== t.p) void switchProject(t.p);
    };
  }
  if (info.length) el.lastElementChild?.scrollIntoView({ inline: "nearest" });
}

// ---------------------------------------------------------------- views
let pageInTimer = 0;
function setView(v: View) {
  // Pages slide in; a page replaced by another page too.
  if (v !== S.view && v !== "chat") {
    const d = $("desk-view");
    d.classList.remove("page-in");
    void d.offsetWidth;
    d.classList.add("page-in");
    // Only the first draw of a page animates, not every update after it.
    window.clearTimeout(pageInTimer);
    pageInTimer = window.setTimeout(() => d.classList.remove("page-in"), 320);
  }
  // A different page starts at its top (the pages keep their scroll across re-renders).
  if (v !== S.view) for (const s of $("desk-view").querySelectorAll<HTMLElement>(".desk-scroll")) s.scrollTop = 0;
  S.view = v;
  S.menuOpen = false;
  $("main").classList.toggle("desk-mode", v !== "chat");
  if (v !== "chat") review.hide();
  else updateReview();
  render();
  if (v === "chat") focusActive();
}

function renderDesk() {
  const el = $("desk-view");
  el.hidden = S.view === "chat";
  if (S.view === "chat") return;
  // Don't rebuild under the user's fingers (a deny reason being typed).
  const typing = document.activeElement?.classList;
  if ((typing?.contains("perm-reason") || typing?.contains("desk-reply")) && el.contains(document.activeElement)) return;
  if (S.view === "system") monitor.mount(el);
  else if (S.view === "inbox") {
    desk.renderInbox(deskChats(), S.perms, S.collisions, !!S.hooks?.enabled && !S.info?.statusSocketError);
  } else if (S.view === "keys") desk.renderPage(shortcutsPage(() => showThemes()));
  else if (S.view === "news") {
    desk.renderPage(
      newsPage(S.info?.version ?? "", S.dismissed, {
        mark: (ids) => markDone(ids),
        show: (where) => showFeature(where),
        report: (version, feature) => void reportProblem(version, feature),
        checkUpdates: () => void checkForUpdatesManually(),
      }),
    );
  } else desk.renderToday(S.recap, S.recapErr, (p, s) => void openRecapSession(p, s));
}

/** "Show me" on the What's new page. */
function showFeature(where: Show) {
  if (where === "inbox") return setView("inbox");
  if (where === "today") return void openToday();
  if (where === "setup") return void openHooksModal();
  if (where === "system" || where === "keys") return setView(where);
  if (where === "themes") return showThemes();
  setView("chat");
  if (where !== "review") return;
  if (reviewTarget()) setReview(true);
  else toast("Open or start a chat first, then press Review at the top right.");
}

/** Open a prefilled GitHub issue with only versions and the feature's name. */
async function reportProblem(version: string, feature: string) {
  const body = `**Feature:** ${feature} (added in ${version})\n**Claude Deck:** ${S.info?.version ?? "?"}\n\n**What I did:**\n\n**What happened:**\n\n(Please don't paste private code or chats here. This page is public.)`;
  const q = new URLSearchParams({ title: `Problem with “${feature}”`, body });
  await openUrl(`https://github.com/AbdulxaqDev/claude-deck/issues/new?${q}`);
}

function deskChats(): DeskChat[] {
  const out: DeskChat[] = S.chats.map((c) => {
    const s = S.summaries.get(c.sessionId);
    return {
      id: c.id,
      name: c.name,
      projectName: projName(c.project),
      status: c.status,
      unread: c.unread,
      exited: c.exited,
      step: c.exited ? null : (s?.currentStep ?? null),
      lastAssistant: s?.lastAssistant ?? null,
      files: s?.files.length ?? 0,
      proof: s?.proof ?? null,
      unsaid: s ? important(openUnsaid(s.unsaid, s.updatedMs, S.dismissed)) : [],
      queued: c.queue.length,
      blocked: c.blocked,
      updatedMs: s?.updatedMs ?? null,
      projectPath: c.project,
      asleep: c.asleep,
      activity: activity.badge(c.id)?.live ? activity.badge(c.id)?.text : null,
    };
  });
  if (S.current) {
    for (const e of S.external) {
      if (e.ended) continue;
      const s = S.summaries.get(e.sessionId);
      out.push({
        id: EXT + e.sessionId,
        name: e.title,
        projectName: S.current.name,
        status: e.status,
        unread: false,
        exited: false,
        tag: e.terminal,
        step: s?.currentStep ?? null,
        lastAssistant: s?.lastAssistant ?? null,
        files: s?.files.length ?? 0,
        proof: s?.proof ?? null,
        unsaid: s ? important(openUnsaid(s.unsaid, s.updatedMs, S.dismissed)) : [],
        queued: 0,
        blocked: null,
        updatedMs: s?.updatedMs ?? e.mtimeMs,
        projectPath: S.current.path,
      });
    }
  }
  return out;
}

function openFromDesk(id: string) {
  S.view = "chat";
  $("main").classList.remove("desk-mode");
  activateChat(id);
  updateReview();
  render();
  focusActive();
}

async function openToday() {
  setView("today");
  S.recap = null;
  S.recapErr = "";
  render();
  const start = new Date();
  start.setHours(0, 0, 0, 0);
  try {
    S.recap = await invoke<RecapProject[]>("day_recap", { sinceMs: start.getTime() });
  } catch (e) {
    S.recap = [];
    S.recapErr = String(e);
  }
  if (S.view === "today") render();
}

async function openRecapSession(project: string, s: RecapSession) {
  S.view = "chat";
  $("main").classList.remove("desk-mode");
  if (S.current?.path !== project) await switchProject(project);
  await openHistory({ sessionId: s.sessionId, title: s.title, mtimeMs: s.updatedMs, size: 0 });
}

// ---------------------------------------------------------------- review
function reviewTarget(): ReviewTarget | null {
  if (S.view !== "chat" || !S.current) return null;
  const c = activeChat();
  const others = (except: string) =>
    projectChats()
      .filter((x) => x.id !== except && !x.exited)
      .map((x) => ({ id: x.id, name: x.name }));
  if (c) return { key: c.id, project: c.project, sessionId: c.sessionId, name: c.name, canSend: !c.exited, others: others(c.id) };
  const e = activeExternal();
  if (e) return { key: EXT + e.sessionId, project: S.current.path, sessionId: e.sessionId, name: e.title, canSend: false, others: others("") };
  return null;
}

function setReview(open: boolean) {
  S.reviewOpen = open;
  updateReview();
  render();
  if (!open) focusActive();
}

function updateReview() {
  const t = S.reviewOpen ? reviewTarget() : null;
  if (!t) review.hide();
  else if (review.key !== t.key) void review.show(t);
}

function renderVoiceButton() {
  const b = $("title-voice");
  const c = activeChat();
  b.hidden = !S.voiceOk || S.view !== "chat" || !c || c.exited;
  b.classList.toggle("on", voice.openMode === "write");
  $("title-command").classList.toggle("on", voice.openMode === "command");
}

function renderUsage() {
  renderLimits($("limits"));
  renderModel($("title-model"), S.view === "chat" ? (activeChat()?.id ?? null) : null);
}
// Reset times pass and "updated Xm ago" ages; once a minute is plenty.
window.setInterval(() => renderLimits($("limits")), 60_000);

/** "✓ N" in the title bar: finished shells/agents of the chat in view, out of the way. */
function renderFinishedButton() {
  const b = $("title-finished");
  const c = S.view === "chat" ? activeChat() : undefined;
  const n = c ? activity.finishedCount(c.id) : 0;
  b.hidden = !n;
  if (!n) return;
  b.textContent = `✓ ${n}`;
  b.title = `${n} shell${n === 1 ? "" : "s"} and agent${n === 1 ? "" : "s"} finished in this chat. Click to ${activity.finishedShown ? "hide" : "show"} them.`;
  b.classList.toggle("on", activity.finishedShown);
}
$("title-finished").onclick = () => {
  activity.toggleFinished(actChats().find((c) => c.active) ?? null);
  renderFinishedButton();
};

function renderReviewButton() {
  const b = $("title-review");
  const t = S.view === "chat" ? reviewTarget() : null;
  b.hidden = !t;
  if (!t) return;
  const n = S.summaries.get(t.sessionId)?.files.length ?? 0;
  b.textContent = n ? `Review · ${n} file${n === 1 ? "" : "s"}` : "Review";
  b.classList.toggle("on", S.reviewOpen);
}

// ---------------------------------------------------------------- summaries
const sumTimers = new Map<string, number>();
function scheduleSummary(project: string, sessionId: string, delay = 1500) {
  clearTimeout(sumTimers.get(sessionId));
  sumTimers.set(
    sessionId,
    window.setTimeout(async () => {
      sumTimers.delete(sessionId);
      try {
        const s = await invoke<ChatSummary>("chat_summary", { project, sessionId });
        S.summaries.set(sessionId, s);
        const c = S.chats.find((x) => x.sessionId === sessionId);
        if (c) noticeStop(c, s);
      } catch {
        return; // no transcript yet
      }
      if (S.reviewOpen && reviewTarget()?.sessionId === sessionId) void review.refresh();
      render();
    }, delay),
  );
}

function refreshProjectSummaries() {
  const p = S.current?.path;
  if (!p) return;
  for (const c of projectChats()) scheduleSummary(p, c.sessionId);
  for (const e of S.external) if (!e.ended) scheduleSummary(p, e.sessionId);
}

// ---------------------------------------------------------------- approvals
let permBarKey = "";
function renderPermBar(active: Chat | undefined) {
  const bar = $("perm-bar");
  const list = active && S.view === "chat" ? S.perms.filter((p) => p.chatId === active.id) : [];
  const key = list.map((p) => p.id).join(",");
  if (key === permBarKey) return;
  permBarKey = key;
  bar.replaceChildren(...list.map((p) => permCard(p, { decide: (id, ch, m) => void decide(id, ch, m) })));
  bar.hidden = !list.length;
}

async function decide(id: string, choice: Choice, msg?: string) {
  const p = S.perms.find((x) => x.id === id);
  S.perms = S.perms.filter((x) => x.id !== id);
  try {
    await invoke("approval_decide", { id, choice, message: msg ?? null });
    const c = p && chatById(p.chatId);
    if (c && choice === "terminal") c.asks++;
    else if (c && !c.asks) c.status = "running";
  } catch {
    /* already answered or cancelled */
  }
  render();
  if (S.view === "chat") focusActive();
}

// ---------------------------------------------------------------- sending text to a chat
let toastTimer = 0;
function toast(text: string) {
  let t = document.getElementById("toast");
  if (!t) {
    t = document.body.appendChild(el("div"));
    t.id = "toast";
  }
  t.textContent = text;
  t.classList.add("show");
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => t!.classList.remove("show"), 2200);
}

// ---------------------------------------------------------------- voice input
const voice = new VoiceInput($("main"), {
  insert: insertDictated,
  closed: () => focusActive(),
  changed: () => renderVoiceButton(),
  target: () => {
    const c = S.view === "chat" ? activeChat() : undefined;
    return c && !c.exited ? { id: c.id, name: c.name, project: c.project } : null;
  },
  canListen: () => S.voiceOk,
  lists: commandLists,
  run: runCommand,
});

function toggleVoice() {
  const c = activeChat();
  if (!S.voiceOk) toast("Voice input needs macOS 26 or newer.");
  else if (!voice.open && (S.view !== "chat" || !c || c.exited)) toast("Open a running chat first, then speak.");
  else voice.toggle("write");
}

/** Everything a command can open, the likeliest first. */
function commandLists(): Lists {
  const cur = S.current?.path;
  const project = (path: string) => S.projects.find((p) => p.path === path)?.name;
  const chats: Named[] = [...S.chats]
    .sort((a, b) => Number(b.project === cur) - Number(a.project === cur))
    .map((c) => ({ id: c.id, name: c.name, sub: project(c.project) }));
  const open = new Set(S.chats.map((c) => c.sessionId));
  for (const e of S.external) {
    if (!open.has(e.sessionId)) chats.push({ id: EXT + e.sessionId, name: e.title, sub: e.terminal });
    open.add(e.sessionId);
  }
  for (const s of S.history.slice(0, 200)) if (!open.has(s.sessionId)) chats.push({ id: `history:${s.sessionId}`, name: s.title, sub: "from History" });
  return { projects: S.projects.map((p) => ({ id: p.path, name: p.name })), chats };
}

/** Carry out a command. Only harmless things: show something, or start an empty chat. */
function runCommand(a: Action) {
  switch (a.kind) {
    case "project":
      return void switchProject(a.id);
    case "chat": {
      const s = a.id.startsWith("history:") && S.history.find((x) => `history:${x.sessionId}` === a.id);
      if (s) return void openHistory(s);
      activateChat(a.id);
      return focusActive();
    }
    case "newChat":
      if (!S.current) return void pickProject();
      if (S.view !== "chat") setView("chat");
      return void createChat(a.name || `Chat ${projectChats().length + 1}`, null, !!a.name);
    case "page":
      break;
  }
  switch (a.id) {
    case "inbox":
    case "system":
    case "keys":
    case "news":
      return setView(a.id);
    case "today":
      return void openToday();
    case "themes":
      return showThemes();
    case "dark":
    case "light":
      return toast(`Theme: ${setDark(a.id === "dark").name}`);
    case "next":
      return cycle(1);
    case "previous":
      return cycle(-1);
    case "attention":
      return nextNeedingYou();
    case "sidebar":
      return toggleSidebar();
    case "review":
      if (S.view !== "chat") setView("chat");
      if (reviewTarget()) setReview(true);
      else toast("Open or start a chat first.");
  }
}

/** Put dictated text into Claude's prompt. Never presses Enter. */
async function insertDictated(chatId: string, text: string): Promise<string | null> {
  const c = chatById(chatId);
  if (!c || c.exited) return "That chat isn't running any more. You can copy the text";
  // Typing there would answer the open question instead.
  if (hasPerm(c) || c.status === "waiting" || c.asks || c.menu) return "Claude is asking something in this chat. Answer it first, then insert";
  if (c.sending) return "Deck is sending something to this chat. Try again in a moment";
  // Marked as unsent text first: a queued task must not press Enter on it.
  const { draft, line } = c;
  if (!draft) c.line = text.startsWith("/") ? "command" : "text";
  c.draft = true;
  try {
    await invoke("claude_paste", { chatId, text: draft ? ` ${text}` : text });
    return null;
  } catch (e) {
    Object.assign(c, { draft, line });
    return String(e).replace(/\.$/, "");
  }
}

/** Why Deck must not type into this chat right now. Enter would accept a menu
 *  that is open in the terminal, so only a finished, idle prompt is safe. */
function sendProblem(c: Chat): string | null {
  if (hasPerm(c) || c.status === "waiting") return "It is waiting for an answer in its terminal";
  if (c.asks) return "It is waiting for an answer in its terminal";
  if (c.menu) return "A command you typed may have left a menu open in its terminal. Press Esc there once Claude is idle";
  if (c.sending || c.status === "running") return "Claude is still working";
  if (c.status === null) {
    return S.hooks?.enabled ? "Claude is still starting" : "Deck can't tell if it is safe to type there. Turn on live status (Setup, bottom left)";
  }
  if (c.draft) return DRAFT;
  return null;
}
const DRAFT = "Its prompt has text you haven't sent yet";

/** Follow the user's keys to know what may be open or unsent in Claude's prompt. */
function trackDraft(c: Chat, data: string) {
  const enter = data === "\r";
  const esc = data === "\x1b";
  const ctrlC = data === "\x03";
  const answer = enter || esc || ctrlC || /^[1-9]$/.test(data);
  if (hasPerm(c)) {
    if (answer) c.answered = esc || ctrlC ? Infinity : c.answered + 1;
    return;
  }
  if (c.asks) {
    if (!answer) return;
    c.asks--;
    if (!c.asks && c.status === "waiting" && !esc && !ctrlC) {
      c.status = "running";
      render();
    }
    return;
  }
  if (c.status === "waiting") return; // answering a question
  const last = c.lastKey;
  c.lastKey = data;
  if (ctrlC) {
    c.menu = 0;
    c.draft = false;
  } else if (esc) {
    if (c.menu) c.menu--;
    else if (last === "\x1b") c.menu = 1; // Esc Esc opens the rewind menu
    if (last === "\x1b") c.lastKey = "";
  } else if (enter) {
    if (last === "\\") return; // backslash + Enter is a new line
    if (c.menu) c.menu++; // may go one level deeper
    else if (c.draft && c.line !== "text") c.menu = 1;
    if (c.draft) c.command = c.line === "command";
    c.draft = false;
    c.line = "text";
  } else if (["\x1b[A", "\x1b[B", "\x1bOA", "\x1bOB", "\x10", "\x0e", "\x12", "\x19"].includes(data)) {
    c.line = "command"; // recalled from history, or yanked
    c.draft = true;
  } else if (["\x7f", "\x15", "\x17", "\x01", "\x0b"].includes(data)) {
    if (c.draft && c.line === "text") c.line = "unsure"; // erased or moved to the start
  } else if (data.startsWith("\x1b[200~") || data >= " ") {
    if (!c.draft) c.line = /^(\x1b\[200~)?\s*\//.test(data) ? "command" : "text";
    c.draft = true;
  }
}

// ---------------------------------------------------------------- up next
function queueFor(key: string): { view: QueueView; actions: QueueActions } | null {
  const c = chatById(key);
  if (!c) return null;
  const changed = () => {
    if (!c.queue.length) c.blocked = null;
    render();
    review.redraw();
  };
  return {
    view: {
      items: c.queue,
      gate: c.gate,
      blocked: c.blocked,
      ready: !c.exited && !hasPerm(c) && !c.sending && (c.status === "done" || c.status === "idle"),
      live: !!S.hooks?.enabled,
    },
    actions: {
      add: (text) => {
        if (c.queue.length < MAX_QUEUE) c.queue = [...c.queue, text];
        changed();
      },
      remove: (i, text) => {
        if (c.queue[i] === text) c.queue = c.queue.filter((_, x) => x !== i);
        changed();
      },
      setGate: (on) => {
        c.gate = on;
        changed();
      },
      sendNext: () => void sendNext(c.id),
    },
  };
}

async function sendNext(id: string) {
  const c = chatById(id);
  const text = c?.queue[0];
  if (!c || text === undefined || c.sending || c.status === "running") return;
  c.queue = c.queue.slice(1); // taken off first so it can never be sent twice
  if (await sendToChat(c.id, text)) c.blocked = null;
  else c.queue = [text, ...c.queue];
  render();
  review.redraw();
}

/** Stop the queue and tell the user. Unsent messages become its first tasks. */
function holdQueue(c: Chat, reason: string) {
  c.queue = [...c.outbox, ...c.queue];
  c.outbox = [];
  c.blocked = reason;
  c.unread = !(c.term.isVisible && document.hasFocus());
  render();
  review.redraw();
}

const QUIET = 3000;
/** After Esc or Ctrl-C: Claude Code often records nothing when a turn is cut short,
 *  but its terminal, which keeps moving while it works, goes silent. (Measured:
 *  at most 1.8 s of silence while working.) */
async function watchForStop(c: Chat) {
  const pressed = Date.now();
  const turn = c.turnMs;
  const busy = () => (c.status === "running" || c.status === "waiting") && c.turnMs === turn && !c.exited;
  while (busy() && Date.now() - pressed < 60_000) {
    const quietFor = Date.now() - Math.max(c.outputMs, pressed);
    if (quietFor < QUIET) {
      await new Promise((r) => setTimeout(r, QUIET - quietFor + 50));
      continue;
    }
    if (!hasPerm(c) && !c.asks) {
      c.status = "idle";
      c.stopped = true;
      holdIfPending(c, "You stopped Claude");
      render();
    }
    return;
  }
}

function holdIfPending(c: Chat, reason: string) {
  if (c.queue.length + c.outbox.length) holdQueue(c, reason);
}

/** Claude Code reports no "finished" for a turn that was interrupted or failed,
 *  but notes it in the conversation. */
function noticeStop(c: Chat, s: ChatSummary) {
  if (!s.stopped || c.exited || c.asks || c.menu || hasPerm(c) || (s.updatedMs ?? 0) < c.turnMs) return;
  if (c.status !== "running" && c.status !== "waiting") return;
  if (s.stopped === "interrupted") {
    c.status = "idle";
    c.stopped = true;
    holdIfPending(c, "You stopped Claude");
  } else {
    c.status = "done";
    c.unread = !(c.term.isVisible && document.hasFocus());
    holdIfPending(c, "Claude stopped with an error");
  }
}

/** Notification text for a finished turn, e.g. "Finished · 3 files changed". */
function finishedNote(c: Chat): string {
  const step = stepLine(c.sessionId, "done");
  return step ? `Finished · ${step.replace(/^Done · /, "")}` : "Finished";
}

/** Claude finished: send waiting messages or the next task, or say why not. */
async function onFinished(c: Chat) {
  const turn = c.turnMs;
  const current = () => c.status === "done" && !c.exited && !c.sending && c.turnMs === turn && S.chats.includes(c);
  if (c.outbox.length) {
    await new Promise((r) => setTimeout(r, 400));
    if (!current()) return;
    const problem = sendProblem(c);
    if (problem) return holdQueue(c, problem);
    const text = c.outbox.join("\n\n");
    c.outbox = [];
    const err = await typeInto(c, text);
    if (err) {
      c.outbox = [text, ...c.outbox];
      holdQueue(c, err);
    }
    return;
  }
  await new Promise((r) => setTimeout(r, 1800)); // the transcript is written just after Stop
  if (!current() || !c.queue.length) return;
  let reason: string | null;
  try {
    const s = await invoke<ChatSummary>("chat_summary", { project: c.project, sessionId: c.sessionId });
    S.summaries.set(c.sessionId, s);
    // After /clear the conversation continues in a file Deck doesn't follow.
    reason = (s.updatedMs ?? 0) < turn ? "Deck can't see this chat's latest messages" : holdReason(s, c.gate, S.dismissed);
  } catch {
    reason = "The conversation couldn't be read";
  }
  if (!current() || !c.queue.length) return;
  reason ??= sendProblem(c);
  if (reason) holdQueue(c, reason);
  else await sendNext(c.id);
}

/** Paste text into Claude's prompt and press Enter. Returns the problem, if any.
 *  Rust refuses unless Claude itself is running in the terminal. */
async function typeInto(c: Chat, text: string): Promise<string | null> {
  const before = c.status;
  c.sending = true;
  try {
    await invoke("claude_paste", { chatId: c.id, text });
    await new Promise((r) => setTimeout(r, 150));
    // A menu may have opened in the meantime; Enter would accept it.
    if (hasPerm(c) || c.asks || c.menu || c.status !== before) {
      c.draft = true;
      return "The text is in its prompt but was not sent, because the chat changed at that moment";
    }
    await invoke("claude_submit", { chatId: c.id });
    c.status = "running";
    c.turnMs = Date.now();
    c.unread = false;
    c.draft = false;
    return null;
  } catch (e) {
    return String(e).replace(/\.$/, "");
  } finally {
    c.sending = false;
    render();
  }
}

/** Send a message to a chat now, or when Claude finishes its current turn.
 *  False if it wasn't accepted, so callers keep the text. */
async function sendToChat(chatId: string, text: string): Promise<boolean> {
  const c = chatById(chatId);
  if (!c || c.exited) {
    await message("That chat isn't running. Open it first, then send this again.", { title: "Not sent", kind: "warning" });
    return false;
  }
  if (!hasPerm(c) && (c.sending || c.status === "running")) {
    c.outbox = [...c.outbox, text];
    toast(`“${c.name}” is working. This will be sent when it finishes.`);
    render();
    return true;
  }
  let problem = sendProblem(c);
  if (problem === DRAFT) {
    const ok = await ask(`The prompt of “${c.name}” may contain text you haven't sent. Your message would be added to it.`, {
      title: "Unsent text",
      kind: "warning",
      okLabel: "Send anyway",
      cancelLabel: "Cancel",
    });
    if (!ok) return false;
    c.draft = false;
    problem = sendProblem(c);
  }
  problem ??= await typeInto(c, text);
  if (problem) {
    await message(`“${c.name}”: ${problem}.`, { title: "Not sent", kind: "warning" });
    return false;
  }
  toast(`Sent to “${c.name}”`);
  return true;
}

let lastBadge = -1;
function updateBadge() {
  const n = S.chats.filter(needsAttention).length;
  if (n === lastBadge) return;
  lastBadge = n;
  void invoke("set_badge", { count: n });
}

function renderEmpty(active: unknown) {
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
    btn.onclick = () => void createChat(`Chat ${projectChats().length + 1}`, null, false);
  }
  btn.appendChild(kbd);
  if (S.current) {
    const past = S.history.slice(0, PAST).flatMap((s) => {
      const sum = S.summaries.get(s.sessionId);
      return sum ? [{ key: s.sessionId, title: s.title, proof: sum.proof }] : [];
    });
    const list = pastCard(past, (id) => {
      const s = S.history.find((x) => x.sessionId === id);
      if (s) void openHistory(s);
    });
    if (list) card.appendChild(list);
  }
}

const PAST = 10;
/** Check how the latest saved chats ended, one at a time, while the start page shows. */
let checkingPast = "";
async function checkPastChats() {
  const project = S.current?.path;
  if (!project || checkingPast === project || activeChat() || activeExternal()) return;
  checkingPast = project;
  for (const s of S.history.slice(0, PAST)) {
    if (S.summaries.has(s.sessionId)) continue;
    const sum = await invoke<ChatSummary>("chat_summary", { project, sessionId: s.sessionId }).catch(() => null);
    if (S.current?.path !== project) return;
    if (sum) S.summaries.set(s.sessionId, sum);
  }
  checkingPast = "";
  render();
}

// ---------------------------------------------------------------- projects
async function pickProject() {
  S.menuOpen = false;
  render();
  // The native picker runs in Rust; only folders picked there become projects.
  let dir: string | null = null;
  try {
    dir = await invoke<string | null>("project_pick");
  } catch (e) {
    await message(String(e), { title: "Cannot open project", kind: "error" });
  }
  if (dir) await switchProject(dir);
  else focusActive();
}

async function switchProject(path: string) {
  S.menuOpen = false;
  S.editing = null;
  try {
    S.projects = await invoke<RecentProject[]>("project_touch", { path });
    forgetRemembered();
  } catch (e) {
    await ask(String(e), { title: "Cannot open project", kind: "error", okLabel: "OK", cancelLabel: "Remove from recents" }).then(
      async (ok) => {
        if (!ok) S.projects = await invoke<RecentProject[]>("project_remove", { path });
    forgetRemembered();
      },
    );
    render();
    return;
  }
  S.current = S.projects.find((p) => p.path === path) ?? null;
  S.history = [];
  S.external = [];
  if (S.view !== "chat") {
    S.view = "chat";
    $("main").classList.remove("desk-mode");
  }
  void invoke("history_watch", { project: path });
  showActiveTerminal();
  updateReview();
  render();
  void refreshHistory();
  void refreshExternal();
  refreshProjectSummaries();
  void checkFolderAccess();
  focusActive();
}

// ---------------------------------------------------------------- chats
function showActiveTerminal() {
  const active = activeChat();
  const ext = activeExternal();
  terminalsEl.hidden = !!ext;
  for (const c of S.chats) if (c !== active) c.term.hide();
  if (active) {
    active.term.show();
    if (active.asleep) void wakeChat(active);
    if (active.unread) active.unread = false;
  }
  if (ext && S.current) {
    updateLiveBanner(ext);
    live.show();
    void live.open(S.current.path, ext.sessionId);
  } else {
    live.hide();
    live.close();
  }
}

function updateLiveBanner(e: ExternalSession) {
  if (e.ended) live.setBanner(`No longer running in ${e.terminal}.`, "Resume here");
  else live.setBanner(`Running in ${e.terminal} — read-only live view`, "Take over");
}

function activateChat(id: string) {
  if (S.view !== "chat") {
    S.view = "chat";
    $("main").classList.remove("desk-mode");
  }
  if (id.startsWith(EXT)) {
    if (!S.current) return;
    S.activeByProject.set(S.current.path, id);
    showActiveTerminal();
    updateReview();
    render();
    return;
  }
  const c = chatById(id);
  if (!c) return;
  if (S.current?.path !== c.project) {
    S.activeByProject.set(c.project, id);
    void switchProject(c.project);
    return;
  }
  S.activeByProject.set(c.project, id);
  showActiveTerminal();
  updateReview();
  render();
}

function startNewChat() {
  if (S.view !== "chat") setView("chat");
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
      if (c.waking) return;
      if (c.exited) {
        if (data.includes("\r")) void (c.asleep ? wakeChat(c) : restartChat(c));
        return;
      }
      if (!binary) trackDraft(c, data);
      if (data === "\x1b" || data === "\x03") void watchForStop(c);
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

const newChat = (): Omit<Chat, "id" | "project" | "name" | "sessionId" | "status" | "unread" | "exited" | "term"> => ({
  asleep: false,
  waking: false,
  sending: false,
  outbox: [] as string[],
  outputMs: 0,
  stopped: false,
  turnMs: 0,
  draft: false,
  asks: 0,
  answered: 0,
  requestMs: 0,
  menu: 0,
  line: "text",
  command: false,
  lastKey: "",
  queue: [] as string[],
  gate: true,
  blocked: null as string | null,
});

// ---------------------------------------------------------------- reopening chats
/** Project list changed, which filters what Rust keeps: save again. */
function forgetRemembered() {
  if (remembered !== null) remembered = "";
}
let remembered: string | null = null; // null until the saved chats are loaded
function rememberChats() {
  if (remembered === null) return;
  const chats: OpenChat[] = S.chats.map((c) => ({
    project: c.project,
    sessionId: c.sessionId,
    name: c.name,
    active: S.activeByProject.get(c.project) === c.id,
    queue: [...c.outbox, ...c.queue],
    gate: c.gate,
    resume: restartingForUpdate && !c.exited && !c.asleep,
  }));
  const json = JSON.stringify(chats);
  if (json === remembered) return;
  remembered = json;
  void invoke("set_open_chats", { chats }).catch(() => {});
}

/** Bring back the chats from last time, without starting their processes. */
async function restoreChats() {
  let saved: OpenChat[];
  try {
    saved = await invoke<OpenChat[]>("open_chats");
  } catch {
    return; // leave what is saved untouched
  }
  for (const o of saved) {
    const base = {
      ...newChat(),
      id: crypto.randomUUID(),
      project: o.project,
      name: o.name,
      sessionId: o.sessionId,
      status: null as ChatStatus,
      unread: false,
      exited: true,
      asleep: true,
      queue: o.queue,
      gate: o.gate,
    };
    const chat = { ...base, term: makeTerminal(base) };
    S.chats.push(chat);
    if (o.active) S.activeByProject.set(o.project, base.id);
    scheduleSummary(o.project, o.sessionId, 800);
    if (o.resume) resumeAfterUpdate.push(chat);
  }
  remembered = "";
}

/** After an update: start the chats that were running, one after another. */
const resumeAfterUpdate: Chat[] = [];
async function resumeChatsAfterUpdate() {
  const list = resumeAfterUpdate.splice(0);
  for (const c of list) {
    if (!S.chats.includes(c) || !c.asleep) continue;
    await wakeChat(c);
    await new Promise((r) => setTimeout(r, 400));
  }
  if (list.length) toast(`Updated. ${list.length} chat${list.length === 1 ? " is" : "s are"} running again where ${list.length === 1 ? "it" : "they"} left off.`);
}

/** Start a restored chat, unless its session is now running somewhere else. */
async function wakeChat(c: Chat) {
  if (!c.asleep || c.waking) return;
  c.waking = true;
  const others = S.chats.filter((x) => x.project === c.project && !x.asleep).map((x) => x.sessionId);
  const list = await invoke<ExternalSession[]>("external_scan", { project: c.project, exclude: others }).catch(() => []);
  const ext = list.find((e) => e.sessionId === c.sessionId);
  let start = !ext;
  if (ext && !ext.exact && S.chats.includes(c)) {
    start = await ask(`This conversation may already be open in ${ext.terminal}. Running it in two places can mix up its history.`, {
      title: `Continue “${c.name}” here?`,
      kind: "warning",
      okLabel: "Continue here",
      cancelLabel: "Keep paused",
    });
  }
  c.waking = false;
  if (!S.chats.includes(c)) return;
  if (start) {
    c.asleep = false;
    c.term.write("\x1bc");
    await restartChat(c);
    focusActive();
    return;
  }
  if (ext?.exact && !c.queue.length) {
    const wasActive = activeChat() === c;
    dropChat(c);
    toast(`“${c.name}” is running in ${ext.terminal}`);
    if (wasActive) {
      ++extSeq; // a scan started before the chat was dropped would miss it
      S.external = list;
      activateChat(EXT + ext.sessionId);
      void refreshExternal();
    } else render();
    return;
  }
  c.term.write(`\x1bc\x1b[2mPaused: this conversation is open in ${ext!.terminal}. Close it there, then press Enter to continue here.\x1b[0m\r\n`);
}

function dropChat(c: Chat) {
  void invoke("pty_kill", { chatId: c.id });
  S.perms = S.perms.filter((p) => p.chatId !== c.id);
  voice.chatClosed(c.id);
  c.term.dispose();
  S.chats = S.chats.filter((x) => x !== c);
  if (S.activeByProject.get(c.project) === c.id) S.activeByProject.delete(c.project);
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
    ...newChat(),
  };
  const chat: Chat = { ...base, term: makeTerminal(base) };
  S.chats.push(chat);
  S.activeByProject.set(project.path, chat.id);
  showActiveTerminal();
  render();
  if (persistName) void invoke("set_chat_name", { sessionId: chat.sessionId, name });
  updateReview();
  await spawnPty(chat, resumeId ? { kind: "resume", sessionId: resumeId } : { kind: "new", sessionId: chat.sessionId });
  scheduleSummary(chat.project, chat.sessionId, 500);
  void refreshHistory();
  void refreshExternal();
  focusActive();
}

/** What a chat runs; Rust turns this into `--session-id=<uuid>` / `--resume=<uuid>`. */
type Launch = { kind: "new" | "resume"; sessionId: string };

async function spawnPty(chat: Chat, launch: Launch) {
  const ch = new Channel<unknown>();
  ch.onmessage = (m) => {
    chat.outputMs = Date.now();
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
      launch,
      cols: chat.term.term.cols,
      rows: chat.term.term.rows,
      onData: ch,
    });
    chat.term.markSizeSent();
    chat.exited = false;
    activity.started(chat.id);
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
  await spawnPty(c, { kind: exists ? "resume" : "new", sessionId: c.sessionId });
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
  S.perms = S.perms.filter((p) => p.chatId !== c.id);
  voice.chatClosed(c.id);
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
  void refreshExternal();
  focusActive();
}

async function openHistory(s: SessionInfo) {
  const open = S.chats.find((c) => c.sessionId === s.sessionId);
  // Never start a second copy of a session that is live in another terminal.
  if (!open) await refreshExternal();
  const ext = S.external.find((e) => e.sessionId === s.sessionId && !e.ended);
  if (open) {
    activateChat(open.id);
  } else if (ext) {
    activateChat(EXT + ext.sessionId);
  } else {
    await createChat(s.title, s.sessionId, false);
  }
  focusActive();
}

function switchByIndex(i: number) {
  const list = projectEntryIds();
  if (list[i]) {
    activateChat(list[i]);
    focusActive();
  }
}

function cycle(delta: number) {
  const list = projectEntryIds();
  if (!list.length || !S.current) return;
  const cur = S.activeByProject.get(S.current.path);
  const i = cur ? list.indexOf(cur) : -1;
  switchByIndex((i + delta + list.length) % list.length);
}

// ---------------------------------------------------------------- external sessions
let extSeq = 0;
async function refreshExternal() {
  const project = S.current?.path;
  if (!project) return;
  const seq = ++extSeq;
  const exclude = S.chats.filter((c) => c.project === project && !c.asleep).map((c) => c.sessionId);
  let list: ExternalSession[];
  try {
    list = await invoke<ExternalSession[]>("external_scan", { project, exclude });
  } catch {
    return;
  }
  if (seq !== extSeq || S.current?.path !== project) return;
  // A paused chat whose session was continued in another terminal is that session now.
  // Only when that is certain, and never when tasks are lined up for it.
  for (const c of S.chats.filter((c) => c.asleep && !c.waking && c.project === project)) {
    const e = list.find((e) => e.sessionId === c.sessionId);
    if (e?.exact && !c.queue.length) dropChat(c);
    else if (e) list = list.filter((x) => x !== e);
  }
  // Keep the session being viewed in the list (marked ended) if its process went away.
  // Sessions open as Deck chats are never shown as external.
  const open = new Set(S.chats.filter((c) => c.project === project).map((c) => c.sessionId));
  list = list.filter((e) => !open.has(e.sessionId));
  // Keep the session being viewed in the list (marked ended) if its process went away.
  const viewed = activeExternal();
  if (viewed && !list.some((e) => e.sessionId === viewed.sessionId)) {
    list = [...list, { ...viewed, ended: true, status: "idle" }];
  }
  const changed = JSON.stringify(list) !== JSON.stringify(S.external);
  S.external = list;
  if (!changed) return;
  const ext = activeExternal();
  if (ext) updateLiveBanner(ext);
  if (!ext && S.activeByProject.get(project)?.startsWith(EXT)) {
    S.activeByProject.delete(project);
    showActiveTerminal();
  }
  updateReview();
  for (const e of list) if (!e.ended) scheduleSummary(project, e.sessionId, 300);
  render();
}

async function takeOverActive() {
  const e = activeExternal();
  const project = S.current?.path;
  if (!e || !project) return;
  if (!e.ended) {
    const how = e.exact ? "" : "\n\n(Claude Deck matched this process to the session by its working folder and recent activity.)";
    const ok = await ask(
      `Stop the Claude Code process running this session in ${e.terminal} (PID ${e.pid}) and continue it here?\n\n` +
        `It receives SIGTERM and exits; the ${e.terminal} window itself stays open. Anything typed there but not sent is lost.${how}`,
      { title: "Take over session", kind: "warning", okLabel: "Stop & take over", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    try {
      await invoke("external_terminate", { pid: e.pid, start: e.start, project });
    } catch (err) {
      await message(String(err), { title: "Could not take over", kind: "error" });
      return;
    }
  }
  S.external = S.external.filter((x) => x.sessionId !== e.sessionId);
  S.activeByProject.delete(project);
  live.close();
  await createChat(e.title, e.sessionId, false);
  void refreshExternal();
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
    void checkPastChats();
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
    m.appendChild(el("h2", undefined, "Live status & approvals (Claude Code hooks)"));
    m.appendChild(
      el(
        "p",
        undefined,
        "Claude Deck shows whether each chat is working, needs you or is done, and lets you answer Claude's permission " +
          "requests (Allow / Deny) from the app, by listening to Claude Code hooks. " +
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
          ? "Status: needs an update for this version. Click Enable to add the new entries."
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

// ---------------------------------------------------------------- updates
/** Chats in the middle of something: working, asking, or waiting for a permission. */
const busyChats = () => S.chats.filter((c) => !c.exited && (c.status === "running" || c.status === "waiting" || hasPerm(c)));

let updateWhenQuiet = false;
let restartingForUpdate = false;

async function installUpdate() {
  if (updater.state.kind !== "installed") {
    const ok = await updater.downloadAndInstall();
    if (!ok) return;
  }
  const busy = busyChats().length;
  if (busy > 0) {
    const ok = await ask(
      `${busy} chat${busy === 1 ? " is" : "s are"} working. Deck can update as soon as ${busy === 1 ? "it finishes" : "they finish"}, then start every chat again where it left off.`,
      { title: "Update when chats finish", kind: "info", okLabel: "Update when they finish", cancelLabel: "Update now" },
    );
    if (ok) {
      updateWhenQuiet = true;
      toast("Deck will update when the working chats finish.");
      focusActive();
      return;
    }
  }
  await restartForUpdate();
}

/** Save which chats were running, stop them, restart: they start again by themselves. */
async function restartForUpdate() {
  if (restartingForUpdate) return;
  restartingForUpdate = true;
  updateWhenQuiet = false;
  remembered = "";
  rememberChats();
  const chats = S.chats.map((c) => ({ project: c.project, sessionId: c.sessionId, name: c.name, active: S.activeByProject.get(c.project) === c.id, queue: [...c.outbox, ...c.queue], gate: c.gate, resume: !c.exited && !c.asleep }));
  await invoke("set_open_chats", { chats }).catch(() => {});
  await invoke("pty_kill_all").catch(() => {});
  await relaunch();
}

async function checkForUpdatesManually() {
  try {
    const v = await updater.check(true);
    if (!v) {
      await message(`You're up to date (v${S.info?.version ?? "?"}).`, { title: "Check for Updates", kind: "info" });
    } else if (updater.state.kind === "available") {
      const ok = await ask(`Claude Deck v${v} is available (you have v${S.info?.version ?? "?"}).`, {
        title: "Update available",
        kind: "info",
        okLabel: "Update now",
        cancelLabel: "Later",
      });
      if (ok) await installUpdate();
    }
  } catch (e) {
    await message(`Could not check for updates.\n\n${String(e)}`, { title: "Check for Updates", kind: "error" });
  }
  focusActive();
}

// ---------------------------------------------------------------- folder access
// macOS can block Deck (and every chat it starts) from Documents, Desktop or
// Downloads. Then Claude fails with "Operation not permitted" mid-task.
let accessTimer = 0;
async function checkFolderAccess() {
  clearTimeout(accessTimer);
  accessTimer = window.setTimeout(() => void checkFolderAccess(), 60_000);
  const path = S.current?.path;
  let b = document.getElementById("access-banner");
  const blocked = !!path && !document.hidden && (await invoke<boolean>("folder_blocked", { path }).catch(() => false));
  if (!blocked) {
    if (b) b.hidden = true;
    return;
  }
  if (!b) {
    b = document.createElement("div");
    b.id = "access-banner";
    $("banner").insertAdjacentElement("afterend", b);
  }
  b.className = "access-banner";
  b.replaceChildren();
  b.appendChild(el("span", "grow", "macOS is blocking Claude Deck from this folder, so Claude can't read or change files here. Turn on this folder for Claude Deck under Files and Folders, then click Check again."));
  const ff = b.appendChild(el("button", "btn", "Open Files and Folders"));
  ff.onclick = () => void invoke("open_privacy_settings", { page: "files" });
  const fd = b.appendChild(el("button", "btn", "Full Disk Access…"));
  fd.title = "Last resort. Every command in your chats could then also read your mail, messages and browser data.";
  fd.onclick = () =>
    void ask("Use this only if Files and Folders doesn't help.\n\nFull Disk Access also lets every command in your chats read your mail, messages and browser data.", {
      title: "Open Full Disk Access?",
      kind: "warning",
      okLabel: "Open Settings",
      cancelLabel: "Cancel",
    }).then((ok) => ok && invoke("open_privacy_settings", { page: "full_disk" }));
  const again = b.appendChild(el("button", "btn", "Check again"));
  again.onclick = () => void checkFolderAccess();
  b.hidden = false;
}
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) void checkFolderAccess();
});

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

// ---------------------------------------------------------------- look & shortcuts
function showThemes() {
  openAppearance(() => {
    render();
    focusActive();
  });
}

/** ⌘J: the next chat (any project) with a permission request, a question or an unread result. */
function nextNeedingYou() {
  const list = S.chats.filter(needsAttention);
  if (!list.length) return toast("No chat needs you right now.");
  const cur = activeChat();
  const i = cur ? list.indexOf(cur) : -1;
  const next = list[(i + 1) % list.length];
  activateChat(next.id);
  focusActive();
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
    case "whats_new":
      setView("news");
      break;
    case "check_updates":
      void checkForUpdatesManually();
      break;
    case "show_inbox":
      setView(S.view === "inbox" ? "chat" : "inbox");
      break;
    case "show_today":
      if (S.view === "today") setView("chat");
      else void openToday();
      break;
    case "command":
      voice.toggle("command");
      break;
    case "voice_input":
      toggleVoice();
      break;
    case "toggle_review":
      if (S.view === "chat" && reviewTarget()) setReview(!S.reviewOpen);
      break;
    case "show_system":
      setView(S.view === "system" ? "chat" : "system");
      break;
    case "close_chat":
      if (active) void closeChat(active.id);
      else if (activeExternal() && S.current) {
        // Just leave the read-only view; the external process keeps running.
        const first = projectChats()[0];
        if (first) S.activeByProject.set(S.current.path, first.id);
        else S.activeByProject.delete(S.current.path);
        showActiveTerminal();
        render();
        focusActive();
      }
      break;
    case "next_chat":
      cycle(1);
      break;
    case "prev_chat":
      cycle(-1);
      break;
    case "appearance":
      showThemes();
      break;
    case "toggle_light_dark":
      toast(`Theme: ${toggleLightDark().name}`);
      break;
    case "show_shortcuts":
      setView(S.view === "keys" ? "chat" : "keys");
      break;
    case "toggle_sidebar":
      toggleSidebar();
      break;
    case "find_chat":
      if (S.view === "inbox") desk.focusSearch();
      else sidebar.openFilter();
      break;
    case "rename_chat":
      if (active) {
        if (S.view !== "chat") setView("chat");
        sidebar.rename(active.id);
      }
      break;
    case "next_attention":
      nextNeedingYou();
      break;
    case "focus_terminal":
      if (S.view !== "chat") setView("chat");
      focusActive();
      break;
    case "select_all": {
      const a = document.activeElement;
      if (a instanceof HTMLInputElement) a.select();
      else if (activeExternal()) live.selectAll();
      else active?.term.selectAll();
      break;
    }
    default:
      if (id.startsWith("chat_")) switchByIndex(Number(id.slice(5)) - 1);
  }
}

async function init() {
  initLayout(() => render());
  // After a reload of the page, nothing may still be listening.
  void invoke("voice_cancel", { run: Date.now() });
  await listen<string>("menu", (e) => onMenu(e.payload));
  await listen<{ chatId: string; usage: Usage }>("chat-usage", (e) => {
    if (!chatById(e.payload.chatId)) return;
    noteUsage(e.payload.chatId, e.payload.usage);
    renderUsage();
  });
  await listen<{ chatId: string; state: string }>("chat-state", (e) => {
    const c = chatById(e.payload.chatId);
    if (!c) return;
    activity.poke(c.id);
    if (e.payload.state === "rest") {
      // Waiting for input without having finished: interrupted, or an error.
      if (c.status === "done" || c.status === "idle" || c.asks || c.menu) return;
      const stopped = c.status === "running";
      c.status = stopped || c.status === "waiting" ? "done" : "idle";
      if (stopped) holdIfPending(c, "Claude stopped before finishing");
      if (stopped) notifier.note(c.id, "stopped", c.name, () => stepLine(c.sessionId, "idle") ?? "Stopped before finishing");
      scheduleSummary(c.project, c.sessionId, 300);
      render();
      return;
    }
    if (e.payload.state === "asking") {
      // Deck normally gets the request a moment later. If not, it is in the terminal.
      c.status = "waiting";
      notifier.note(c.id, "question", c.name, () => "Asks you something");
      const since = Date.now() - 1000;
      window.setTimeout(() => {
        if (c.requestMs < since && !c.asks && !c.exited) c.asks = 1;
      }, 1500);
      render();
      return;
    }
    // Compacting a long conversation restarts the session in the middle of a turn.
    if (e.payload.state === "idle" && c.status === "running") return;
    const prompt = e.payload.state === "prompt";
    const s = (e.payload.state === "clear" ? null : prompt ? "running" : e.payload.state) as ChatStatus;
    if (prompt || s === null) {
      if (s === null || !c.command) c.menu = 0;
      c.draft = false;
    }
    if (s === null) c.asks = 0;
    if (s === "waiting" && !c.asks && !hasPerm(c)) c.asks = 1;
    if (s !== "idle") c.stopped = false;
    if (s === "running") {
      if (prompt || c.status !== "running") c.turnMs = Date.now();
      c.blocked = null;
    }
    const pending = c.queue.length + c.outbox.length > 0;
    const finished = s === "done" && c.status !== "done";
    if (finished && pending) c.unread = false; // onFinished decides
    else if (finished) c.unread = !(c.term.isVisible && document.hasFocus());
    else if (s !== "done") c.unread = false;
    c.status = s;
    if (finished && pending) void onFinished(c);
    if (s === "running") notifier.reset(c.id);
    else if (s === "waiting") notifier.note(c.id, "question", c.name, () => "Asks you something");
    else if (finished && !pending) notifier.note(c.id, "done", c.name, () => finishedNote(c));
    if (s === "waiting" || s === "done" || s === null) scheduleSummary(c.project, c.sessionId, 300);
    else scheduleSummary(c.project, c.sessionId, 2500);
    render();
  });
  await listen<PermRequest>("perm-request", (e) => {
    const p = e.payload;
    if (S.perms.some((x) => x.id === p.id)) return;
    const c = chatById(p.chatId);
    if (c && !hasPerm(c)) c.answered = 0;
    S.perms = [...S.perms, p];
    if (c) {
      c.requestMs = Date.now();
      c.status = "waiting";
      c.unread = false;
    }
    if (!document.hasFocus()) void getCurrentWindow().requestUserAttention(UserAttentionType.Informational).catch(() => {});
    if (c) notifier.note(c.id, "permission", c.name, () => `Wants permission: ${p.summary || p.toolName}`);
    render();
  });
  await listen<string>("perm-gone", (e) => {
    const gone = S.perms.find((p) => p.id === e.payload);
    const c = gone && chatById(gone.chatId);
    // It ended without an answer from Deck: answered in the terminal, or asked there now.
    if (c && c.answered) c.answered--;
    else if (c) c.asks++;
    S.perms = S.perms.filter((p) => p.id !== e.payload);
    if (c && !hasPerm(c)) c.answered = 0;
    render();
  });
  await listen<{ chatId: string; code: number | null }>("pty-exit", (e) => {
    const c = chatById(e.payload.chatId);
    if (!c || c.exited) return;
    c.exited = true;
    c.draft = false;
    c.menu = 0;
    c.asks = 0;
    c.status = null;
    c.unread = false;
    const code = e.payload.code == null ? "" : ` (code ${e.payload.code})`;
    c.term.write(`\r\n\x1b[2m[process exited${code}] — press Enter to restart\x1b[0m\r\n`);
    if (e.payload.code) notifier.note(c.id, "stopped", c.name, () => `Claude Code exited${code}`);
    render();
  });
  await listen("history-changed", () => {
    void refreshHistory();
    void refreshExternal();
    refreshProjectSummaries();
  });
  $("title-command").append(icon("command", 15));
  $("title-command").addEventListener("click", () => voice.toggle("command"));
  $("title-voice").append(icon("mic", 15));
  $("title-voice").addEventListener("click", toggleVoice);
  void invoke<boolean>("voice_supported").then((ok) => {
    S.voiceOk = ok;
    renderVoiceButton();
  });
  $("title-review").addEventListener("click", () => setReview(!S.reviewOpen));
  // Process list check for external sessions: every 5 s, only while focused.
  window.setInterval(() => {
    if (document.hasFocus() && !document.hidden) void refreshExternal();
  }, 5000);

  window.addEventListener("focus", () => {
    const a = activeChat();
    if (a?.unread) {
      a.unread = false;
      render();
    }
    void refreshHistory();
    void refreshExternal();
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
  S.perms = await invoke<PermRequest[]>("approvals_pending").catch(() => []);
  for (const id of await invoke<string[]>("dismissed").catch(() => [])) S.dismissed.add(id);
  await restoreChats();
  render();
  if (S.projects[0]) await switchProject(S.projects[0].path);
  void checkClaude();
  void checkFolderAccess();
  updater.start();
  void resumeChatsAfterUpdate();
  void invoke<Usage>("usage_cached")
    .then((u) => {
      noteCached(u);
      renderUsage();
    })
    .catch(() => {});
}

void init();
