import "./styles.css";
import { invoke, Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ask, message } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ChatTerminal } from "./terminal";
import { LiveView } from "./liveview";
import { Updater } from "./updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { getCurrentWindow, UserAttentionType } from "@tauri-apps/api/window";
import { Desk, permCard, type Choice, type DeskChat, type PermRequest, type RecapProject, type RecapSession } from "./desk";
import { collisionMessage, findCollisions, proofLabel, PROVE_REQUEST, type Collision } from "./trust";
import { ReviewPanel, type ChatSummary, type ReviewTarget } from "./review";
import {
  Sidebar,
  type ChatStatus,
  type ChatView,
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
  view: "chat" as "chat" | "inbox" | "today",
  perms: [] as PermRequest[],
  /** Transcript summaries by session id. */
  summaries: new Map<string, ChatSummary>(),
  reviewOpen: false,
  collisions: [] as Collision[],
  /** Collisions the user dismissed or already passed on, by key. */
  collisionsDone: new Set<string>(),
  recap: null as RecapProject[] | null,
  recapErr: "",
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
  openInbox: () => setView("inbox"),
  openToday: () => void openToday(),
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
  warnBoth: (c) => void warnBoth(c),
  dismissCollision: (c) => {
    S.collisionsDone.add(c.key);
    render();
  },
  markRead: (id) => {
    const c = chatById(id);
    if (c) c.unread = false;
    render();
  },
});
const review = new ReviewPanel($("review"), {
  send: (key, text) => sendToChat(key, text),
  close: () => setReview(false),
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
/** Sidebar order: Deck chats first, then external sessions. */
const projectEntryIds = (): string[] => [
  ...projectChats().map((c) => c.id),
  ...S.external.map((e) => EXT + e.sessionId),
];
const hasPerm = (c: Chat) => S.perms.some((p) => p.chatId === c.id);
const needsAttention = (c: Chat) => hasPerm(c) || (!c.exited && c.status === "waiting") || (c.unread && c.status === "done");

/** Sidebar/inbox one-liner for what a chat is doing. */
function stepLine(sessionId: string, status: ChatStatus): string | null {
  const s = S.summaries.get(sessionId);
  if (!s) return null;
  if (status === "running") return s.currentStep;
  if (status === "done" && s.files.length) {
    const proof = proofLabel(s.proof)?.text.toLowerCase();
    return `Done · ${s.files.length} file${s.files.length === 1 ? "" : "s"}${proof ? ` · ${proof}` : " changed"}`;
  }
  return null;
}

/** Open chats (and external sessions) that changed the same files recently. */
function currentCollisions(): Collision[] {
  const name = (path: string) => S.projects.find((p) => p.path === path)?.name ?? path.split("/").pop() ?? path;
  const files = (sessionId: string) => S.summaries.get(sessionId)?.files ?? [];
  const all = findCollisions([
    ...S.chats.filter((c) => !c.exited).map((c) => ({ id: c.id, name: c.name, projectName: name(c.project), canSend: true, files: files(c.sessionId) })),
    ...S.external
      .filter((e) => !e.ended)
      .map((e) => ({ id: EXT + e.sessionId, name: e.title, projectName: S.current?.name ?? "", canSend: false, files: files(e.sessionId) })),
  ]);
  return all.filter((c) => !S.collisionsDone.has(c.key));
}

function collisionNote(id: string): string | null {
  const c = S.collisions.find((x) => x.a.id === id || x.b.id === id);
  return c ? `“${(c.a.id === id ? c.b : c.a).name}” also changed ${c.files.join(", ")}` : null;
}

async function warnBoth(c: Collision) {
  const a = !c.a.canSend || (await sendToChat(c.a.id, collisionMessage(c.b.name, c.files)));
  const b = !c.b.canSend || (await sendToChat(c.b.id, collisionMessage(c.a.name, c.files)));
  if (a && b) S.collisionsDone.add(c.key);
  render();
}

function focusActive() {
  requestAnimationFrame(() => {
    const a = document.activeElement;
    if (a instanceof HTMLInputElement || a instanceof HTMLTextAreaElement || a instanceof HTMLSelectElement) return;
    if (S.view !== "chat") return;
    if (activeExternal()) live.focus();
    else activeChat()?.term.focus();
  });
}

function render() {
  S.collisions = currentCollisions();
  const active = activeChat();
  const ext = activeExternal();
  const extIds = new Set(S.external.map((e) => e.sessionId));
  sidebar.render({
    projects: S.projects,
    current: S.current,
    menuOpen: S.menuOpen,
    otherAttention: S.chats.filter((c) => c.project !== S.current?.path && needsAttention(c)).length,
    chats: projectChats().map((c): ChatView => ({
      id: c.id,
      name: c.name,
      status: c.status,
      unread: c.unread,
      exited: c.exited,
      active: c === active,
      step: c.exited ? null : stepLine(c.sessionId, c.status),
      perm: hasPerm(c),
      collision: collisionNote(c.id),
    })).concat(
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
      })),
    ),
    history: S.history.filter((h) => !extIds.has(h.sessionId)),
    editing: S.editing,
    draft: S.draft,
    hooks: S.hooks
      ? { enabled: S.hooks.enabled, partial: S.hooks.partial, error: S.hooks.error ?? (S.info?.statusSocketError ? `Status socket unavailable: ${S.info.statusSocketError}` : null) }
      : null,
    showHooksPrompt: (!S.hooksPromptDismissed || (!!S.hooks?.partial && !S.hooksUpdateLater)) && !!S.info?.statusSocket,
    update: updater.state,
    view: S.view,
    inboxCount: S.chats.filter(needsAttention).length + S.collisions.length,
  });
  const titles = { inbox: "Inbox", today: "Today" } as const;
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
  $("title-path").textContent = S.view !== "chat" ? "All projects" : S.current ? S.current.path.replace(S.info?.home ?? "\0", "~") : "";
  renderEmpty(active || ext);
  renderPermBar(active);
  renderDesk();
  renderReviewButton();
  updateBadge();
}

// ---------------------------------------------------------------- views
function setView(v: "chat" | "inbox" | "today") {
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
  if (document.activeElement?.classList.contains("perm-reason") && el.contains(document.activeElement)) return;
  if (S.view === "inbox") desk.renderInbox(deskChats(), S.perms, S.collisions);
  else desk.renderToday(S.recap, S.recapErr, (p, s) => void openRecapSession(p, s));
}

function deskChats(): DeskChat[] {
  const projName = (path: string) => S.projects.find((p) => p.path === path)?.name ?? path.split("/").pop() ?? path;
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
      updatedMs: s?.updatedMs ?? null,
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
        updatedMs: s?.updatedMs ?? e.mtimeMs,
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
  bar.replaceChildren(...list.map((p) => permCard(p, { decide: (id, ch, m) => void decide(id, ch, m) }, true)));
  bar.hidden = !list.length;
}

async function decide(id: string, choice: Choice, msg?: string) {
  const p = S.perms.find((x) => x.id === id);
  S.perms = S.perms.filter((x) => x.id !== id);
  try {
    await invoke("approval_decide", { id, choice, message: msg ?? null });
    const c = p && chatById(p.chatId);
    if (c && choice !== "terminal") c.status = "running";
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

/** Type a message into a chat's Claude prompt (bracketed paste) and submit it.
 *  False if it couldn't be sent, so callers keep the draft. */
async function sendToChat(chatId: string, text: string): Promise<boolean> {
  const c = chatById(chatId);
  if (!c || c.exited) {
    await message("That chat isn't running. Open it and press Enter to restart it first.", { title: "Cannot send", kind: "warning" });
    return false;
  }
  // Enter would pick an option in a prompt or menu that is open in the terminal.
  if (hasPerm(c) || c.status === "waiting") {
    await message(`“${c.name}” is waiting for an answer to its own question. Answer that first, then send this.`, { title: "Not sent", kind: "warning" });
    return false;
  }
  // Only printable text, tabs and newlines; no escape sequences can be smuggled in.
  const clean = text.replace(/\r\n?/g, "\n").replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f]/g, "");
  try {
    await invoke("pty_write", { chatId, data: `\x1b[200~${clean}\x1b[201~` });
    await new Promise((r) => setTimeout(r, 150));
    await invoke("pty_write", { chatId, data: "\r" });
  } catch (e) {
    await message(String(e), { title: "Cannot send", kind: "error" });
    return false;
  }
  c.unread = false;
  toast(`Sent to “${c.name}”`);
  render();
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
    btn.onclick = () => startNewChat();
  }
  btn.appendChild(kbd);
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
  const exclude = S.chats.filter((c) => c.project === project).map((c) => c.sessionId);
  let list: ExternalSession[];
  try {
    list = await invoke<ExternalSession[]>("external_scan", { project, exclude });
  } catch {
    return;
  }
  if (seq !== extSeq || S.current?.path !== project) return;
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
async function installUpdate() {
  if (updater.state.kind !== "installed") {
    const ok = await updater.downloadAndInstall();
    if (!ok) return;
  }
  const running = S.chats.filter((c) => !c.exited).length;
  if (running > 0) {
    const ok = await ask(
      `Restarting will stop ${running} running chat${running === 1 ? "" : "s"}; ${running === 1 ? "it" : "they"} can be resumed from History.`,
      { title: "Restart to update", kind: "warning", okLabel: "Restart", cancelLabel: "Later" },
    );
    if (!ok) {
      focusActive();
      return;
    }
  }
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
    case "toggle_review":
      if (S.view === "chat" && reviewTarget()) setReview(!S.reviewOpen);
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
    if (s === "waiting" || s === "done" || s === null) scheduleSummary(c.project, c.sessionId, 300);
    else scheduleSummary(c.project, c.sessionId, 2500);
    render();
  });
  await listen<PermRequest>("perm-request", (e) => {
    const p = e.payload;
    if (S.perms.some((x) => x.id === p.id)) return;
    S.perms = [...S.perms, p];
    const c = chatById(p.chatId);
    if (c) {
      c.status = "waiting";
      c.unread = false;
    }
    if (!document.hasFocus()) void getCurrentWindow().requestUserAttention(UserAttentionType.Informational).catch(() => {});
    render();
  });
  await listen<string>("perm-gone", (e) => {
    S.perms = S.perms.filter((p) => p.id !== e.payload);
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
  await listen("history-changed", () => {
    void refreshHistory();
    void refreshExternal();
    refreshProjectSummaries();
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
  render();
  if (S.projects[0]) await switchProject(S.projects[0].path);
  void checkClaude();
  updater.start();
}

void init();
