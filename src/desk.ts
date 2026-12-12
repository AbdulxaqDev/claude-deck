// The Inbox (what needs you, across every project) and the Today recap.
// All user/Claude text goes through textContent or the escaping Markdown renderer.
import { clickable, h, remembered } from "./dom";
import { renderMarkdown } from "./liveview";
import { unsaidCard, whyRequest, type Unsaid } from "./unsaid";
import { proofChip, proofTone, unproven, type Collision, type Proof } from "./trust";
import { relTime, statusIcon, type ChatStatus } from "./sidebar";

export interface PermRequest {
  id: string;
  chatId: string;
  sessionId: string | null;
  toolName: string;
  summary: string;
  detail: string;
  /** Claude's own explanation of the request (not verified). */
  description: string | null;
  /** Too long to show in full, so it can only be denied or answered in the terminal. */
  cut: boolean;
  always: string[];
  createdMs: number;
}

export type Choice = "allow" | "allowAlways" | "deny" | "terminal";

export interface DeskChat {
  id: string;
  name: string;
  projectName: string;
  status: ChatStatus;
  unread: boolean;
  exited: boolean;
  /** External (other terminal) sessions are read-only. */
  tag?: string;
  step: string | null;
  lastAssistant: string | null;
  files: number;
  proof: Proof | null;
  /** Open "not mentioned" items. */
  unsaid: Unsaid[];
  queued: number;
  /** Why the task queue stopped. */
  blocked: string | null;
  updatedMs: number | null;
}

export interface DeskActions {
  decide(id: string, choice: Choice, message?: string): void;
  open(chatId: string): void;
  review(chatId: string): void;
  /** Resolves to false if the text was not sent. */
  reply(chatId: string, text: string): Promise<boolean>;
  markRead(chatId: string): void;
  prove(chatId: string): void;
  sendNext(chatId: string): void;
  warnBoth(c: Collision): void;
  openSetup(): void;
  dismiss(ids: string[]): void;
  dismissCollision(c: Collision): void;
}

export interface RecapSession {
  sessionId: string;
  title: string;
  prompts: number;
  files: string[];
  lastAssistant: string | null;
  updatedMs: number;
}

export interface RecapProject {
  path: string;
  name: string;
  sessions: RecapSession[];
}

/** First ~n chars of Markdown-ish text as one plain line. */
function excerpt(s: string, n: number): string {
  const t = s.replace(/```[\s\S]*?```/g, " ").replace(/[#*`>_-]+/g, " ").replace(/\s+/g, " ").trim();
  return t.length > n ? `${t.slice(0, n - 1)}…` : t;
}

const PERM_TITLE: Record<string, string> = {
  Bash: "Claude wants to run a command",
  Edit: "Claude wants to change a file",
  MultiEdit: "Claude wants to change a file",
  NotebookEdit: "Claude wants to change a notebook",
  Write: "Claude wants to write a file",
  Read: "Claude wants to read a file",
  WebFetch: "Claude wants to open a web page",
  WebSearch: "Claude wants to search the web",
};

// When the visible requests change, buttons move; a click meant for the previous
// card must not approve the next one.
let shown = "";
let shownAt = 0;
export function notePerms(perms: PermRequest[]) {
  const key = perms.map((p) => p.id).join();
  if (key === shown) return;
  shown = key;
  shownAt = Date.now();
}
const tooSoon = (e: MouseEvent) => e.detail > 1 || Date.now() - shownAt < 600;

export function permCard(p: PermRequest, a: Pick<DeskActions, "decide">): HTMLElement {
  const card = h("div", "perm");
  const top = card.appendChild(h("div", "perm-top"));
  top.appendChild(h("span", "perm-icon", "?"));
  const t = top.appendChild(h("div", "grow"));
  t.appendChild(h("div", "perm-title", PERM_TITLE[p.toolName] ?? `Claude wants to use ${p.toolName}`));
  if (p.description) t.appendChild(h("div", "perm-desc", `Claude says: ${p.description}`));
  // The full request is always visible: a summary could hide the dangerous part.
  const pre = card.appendChild(h("pre", "perm-detail", p.detail));
  const more = card.appendChild(h("div", "perm-more", "There is more: scroll to see everything before you allow it"));
  more.hidden = true;
  new ResizeObserver(() => (more.hidden = pre.scrollHeight <= pre.clientHeight + 2)).observe(pre);
  if (p.cut) card.appendChild(h("div", "perm-more", "This request is too long to show in full. Answer it in the terminal."));
  pre.tabIndex = 0;
  const reason = h("input", "perm-reason");
  reason.placeholder = "Optional: tell Claude what to do instead";
  reason.hidden = true;
  const row = card.appendChild(h("div", "perm-actions"));
  if (!p.cut) {
    const allow = row.appendChild(h("button", "btn primary", "Allow"));
    allow.onclick = (e) => {
      if (!tooSoon(e)) a.decide(p.id, "allow");
    };
    if (p.always.length) {
      const al = row.appendChild(h("button", "btn", p.always.join(" + ")));
      al.onclick = (e) => {
        if (!tooSoon(e)) a.decide(p.id, "allowAlways");
      };
    }
  }
  const deny = row.appendChild(h("button", "btn danger", "Deny"));
  deny.onclick = () => {
    if (reason.hidden) {
      reason.hidden = false;
      deny.textContent = "Deny & send";
      reason.focus();
      return;
    }
    a.decide(p.id, "deny", reason.value);
  };
  reason.onkeydown = (e) => {
    e.stopPropagation();
    if (e.key === "Enter") a.decide(p.id, "deny", reason.value);
    if (e.key === "Escape") {
      reason.hidden = true;
      deny.textContent = "Deny";
    }
  };
  row.appendChild(h("span", "grow"));
  const term = row.appendChild(h("button", "link", "Answer in terminal"));
  term.title = "Show Claude Code's own prompt in the chat instead";
  term.onclick = () => a.decide(p.id, "terminal");
  card.appendChild(reason);
  return card;
}

export class Desk {
  private drafts = new Map<string, string>();
  private openReports = new Set<string>();

  constructor(
    private root: HTMLElement,
    private a: DeskActions,
  ) {}

  renderInbox(chats: DeskChat[], perms: PermRequest[], collisions: Collision[], live: boolean) {
    const focusKey = (document.activeElement as HTMLElement | null)?.dataset?.draft;
    const r = this.root;
    const scroll = r.querySelector(".desk-scroll")?.scrollTop ?? 0;
    r.replaceChildren();
    const page = r.appendChild(h("div", "desk-scroll"));
    const inner = page.appendChild(h("div", "desk"));
    inner.appendChild(h("h1", undefined, "Inbox"));

    const byChat = new Map<string, PermRequest[]>();
    for (const p of perms) byChat.set(p.chatId, [...(byChat.get(p.chatId) ?? []), p]);
    const needs = chats.filter((c) => byChat.has(c.id) || (!c.exited && c.status === "waiting") || (c.unread && c.status === "done") || !!c.blocked);
    const rank = (c: DeskChat) => (byChat.has(c.id) ? 0 : c.status === "waiting" ? 1 : 2);
    needs.sort((a, b) => rank(a) - rank(b));
    const working = chats.filter((c) => !needs.includes(c) && !c.exited && c.status === "running");
    const rest = chats.filter((c) => !needs.includes(c) && !working.includes(c));

    inner.appendChild(h("div", "desk-sec", `NEEDS YOU · ${needs.length}`));
    if (!live) {
      const box = inner.appendChild(h("div", "desk-card"));
      box.appendChild(h("p", "desk-clear", "Deck can't see when Claude needs you. Turn on live status to fill this Inbox."));
      const on = box.appendChild(h("button", "btn primary", "Turn on live status"));
      on.onclick = () => this.a.openSetup();
    } else if (!needs.length) inner.appendChild(h("p", "desk-clear", "All clear — nothing is waiting on you."));
    for (const c of needs) inner.appendChild(this.needCard(c, byChat.get(c.id) ?? []));
    if (collisions.length) {
      inner.appendChild(h("div", "desk-sec", `COLLISIONS · ${collisions.length}`));
      for (const c of collisions) inner.appendChild(this.collisionCard(c));
    }

    if (working.length) {
      inner.appendChild(h("div", "desk-sec", `WORKING · ${working.length}`));
      for (const c of working) inner.appendChild(this.slimRow(c));
    }
    if (rest.length) {
      inner.appendChild(h("div", "desk-sec", "OTHER CHATS"));
      for (const c of rest) inner.appendChild(this.slimRow(c));
    }
    if (!chats.length) inner.appendChild(h("p", "desk-clear", "No chats open. Open a project and start a chat — everything that needs you shows up here."));
    requestAnimationFrame(() => {
      page.scrollTop = scroll;
      if (focusKey) {
        const ta = r.querySelector<HTMLTextAreaElement>(`[data-draft="${CSS.escape(focusKey)}"]`);
        if (ta) {
          ta.focus();
          ta.setSelectionRange(ta.value.length, ta.value.length);
        }
      }
    });
  }

  private head(c: DeskChat, parent: HTMLElement) {
    const top = parent.appendChild(h("div", "desk-head"));
    top.appendChild(statusIcon({ ...c, tone: c.proof ? proofTone(c.proof) : undefined }));
    const name = top.appendChild(h("button", "desk-name", c.name));
    name.onclick = () => this.a.open(c.id);
    top.appendChild(h("span", "desk-proj", c.projectName));
    if (c.tag) top.appendChild(h("span", "tag", c.tag));
    top.appendChild(h("span", "grow"));
    if (c.updatedMs) top.appendChild(h("span", "desk-time", relTime(c.updatedMs)));
  }

  private needCard(c: DeskChat, perms: PermRequest[]): HTMLElement {
    const card = h("div", "desk-card");
    this.head(c, card);
    for (const p of perms) card.appendChild(permCard(p, this.a));
    if (!perms.length && c.status === "waiting") {
      card.appendChild(h("div", "desk-why", "Waiting for your answer in the chat"));
      if (c.lastAssistant) card.appendChild(this.report(c.lastAssistant, c.id));
    } else if (!perms.length) {
      card.appendChild(h("div", c.proof && proofTone(c.proof) !== "good" && c.proof.verdict !== "idle" ? "desk-why" : "desk-why done", c.files ? `Finished · ${c.files} file${c.files === 1 ? "" : "s"} changed` : "Finished"));
      const why = card.lastElementChild!;
      const chip = c.proof && proofChip(c.proof);
      if (chip) why.append(" ", chip);
      if (c.proof && unproven(c.proof)) card.appendChild(h("div", "desk-why proof-claim", "Claude says the tests pass, but the record doesn't prove it."));
      if (c.lastAssistant) card.appendChild(this.report(c.lastAssistant, c.id));
      const un = unsaidCard(c.unsaid, "", c.tag ? null : (shown) => this.a.reply(c.id, whyRequest(shown)), (ids) => this.a.dismiss(ids));
      if (un) card.appendChild(un);
    }
    if (c.blocked) card.appendChild(h("div", "desk-why proof-claim", `${c.queued} task${c.queued === 1 ? "" : "s"} waiting. ${c.blocked}.`));
    const actions = card.appendChild(h("div", "desk-actions"));
    if (!c.tag && !perms.length && c.status !== "waiting") {
      const ta = actions.appendChild(h("textarea", "desk-reply"));
      ta.rows = 1;
      ta.placeholder = "Reply to Claude…  (Enter to send)";
      ta.dataset.draft = c.id;
      ta.value = this.drafts.get(c.id) ?? "";
      ta.oninput = () => this.drafts.set(c.id, ta.value);
      ta.onkeydown = (e) => {
        e.stopPropagation();
        if (e.key === "Enter" && !e.shiftKey) {
          e.preventDefault();
          const text = ta.value.trim();
          if (!text) return;
          this.drafts.delete(c.id);
          void this.a.reply(c.id, text).then((sent) => {
            if (!sent) this.drafts.set(c.id, text);
          });
        }
      };
    }
    const btns = actions.appendChild(h("div", "row"));
    const open = btns.appendChild(h("button", "btn", "Open chat"));
    open.onclick = () => this.a.open(c.id);
    if (c.files) {
      const rv = btns.appendChild(h("button", "btn", "Review changes"));
      rv.onclick = () => this.a.review(c.id);
    }
    const v = c.proof?.verdict;
    if (!c.tag && !perms.length && c.status === "done" && v && v !== "idle" && v !== "passed") {
      const pv = btns.appendChild(h("button", "btn", "Ask for proof"));
      pv.title = "Ask Claude to run the tests and report the real results";
      pv.onclick = () => this.a.prove(c.id);
    }
    if (c.blocked && !perms.length && (c.status === "done" || c.status === "idle")) {
      const nx = btns.appendChild(h("button", "btn", "Send next anyway"));
      nx.onclick = () => this.a.sendNext(c.id);
    }
    if (c.unread && !perms.length && c.status === "done") {
      const mr = btns.appendChild(h("button", "link", "Mark as read"));
      mr.onclick = () => this.a.markRead(c.id);
    }
    return card;
  }

  private collisionCard(c: Collision): HTMLElement {
    const card = h("div", "desk-card collision");
    const top = card.appendChild(h("div", "desk-head"));
    top.appendChild(h("span", "warn-ico", "⚠"));
    for (const [i, t] of [c.a, c.b].entries()) {
      if (i) top.appendChild(h("span", "desk-proj", "and"));
      const b = top.appendChild(h("button", "desk-name", t.name));
      b.onclick = () => this.a.open(t.id);
    }
    top.appendChild(h("span", "desk-proj", c.a.projectName));
    card.appendChild(h("div", "desk-why", `Both changed ${c.files.length === 1 ? "this file" : `these ${c.files.length} files`} in the last hour. One may overwrite the other.`));
    const fl = card.appendChild(h("div", "desk-files"));
    for (const f of c.files.slice(0, 12)) fl.appendChild(h("code", undefined, f));
    const row = card.appendChild(h("div", "desk-actions")).appendChild(h("div", "row"));
    if (c.a.canSend || c.b.canSend) {
      const both = c.a.canSend && c.b.canSend;
      const tell = row.appendChild(h("button", "btn primary", both ? "Tell both chats" : `Tell “${c.a.canSend ? c.a.name : c.b.name}”`));
      tell.title = "Ask them to re-read the shared files and keep each other's changes";
      tell.onclick = () => this.a.warnBoth(c);
    }
    const no = row.appendChild(h("button", "link", "Dismiss"));
    no.onclick = () => this.a.dismissCollision(c);
    return card;
  }

  private report(text: string, key: string): HTMLElement {
    const det = h("details", "desk-report");
    remembered(det, this.openReports, key);
    det.appendChild(h("summary", undefined, excerpt(text, 220)));
    const body = det.appendChild(h("div", "md"));
    body.innerHTML = renderMarkdown(text); // escaped by renderMarkdown
    return det;
  }

  private slimRow(c: DeskChat): HTMLElement {
    const row = h("div", "desk-slim");
    this.head(c, row);
    if (c.step) row.appendChild(h("div", "desk-step", c.step));
    clickable(row, c.id, (e) => {
      if ((e.target as HTMLElement).closest("button")) return;
      this.a.open(c.id);
    });
    return row;
  }

  renderPage(content: HTMLElement) {
    const scroll = this.root.querySelector(".desk-scroll")?.scrollTop ?? 0;
    const page = h("div", "desk-scroll");
    page.appendChild(content);
    this.root.replaceChildren(page);
    requestAnimationFrame(() => (page.scrollTop = scroll));
  }

  renderToday(list: RecapProject[] | null, err: string, openSession: (project: string, s: RecapSession) => void) {
    const r = this.root;
    const scroll = r.querySelector(".desk-scroll")?.scrollTop ?? 0;
    r.replaceChildren();
    const page = r.appendChild(h("div", "desk-scroll"));
    requestAnimationFrame(() => (page.scrollTop = scroll));
    const inner = page.appendChild(h("div", "desk"));
    inner.appendChild(h("h1", undefined, "Today"));
    const date = new Date().toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric" });
    if (err) inner.appendChild(h("p", "error", err));
    if (!list) {
      inner.appendChild(h("p", "desk-clear", "Reading today's conversations…"));
      return;
    }
    const sessions = list.reduce((n, p) => n + p.sessions.length, 0);
    const prompts = list.reduce((n, p) => n + p.sessions.reduce((m, s) => m + s.prompts, 0), 0);
    const files = new Set(list.flatMap((p) => p.sessions.flatMap((s) => s.files.map((f) => `${p.path}/${f}`)))).size;
    inner.appendChild(
      h("p", "desk-sub", `${date} · ${sessions} chat${sessions === 1 ? "" : "s"} · ${prompts} prompt${prompts === 1 ? "" : "s"} · ${files} file${files === 1 ? "" : "s"} changed across ${list.length} project${list.length === 1 ? "" : "s"}`),
    );
    if (!list.length) inner.appendChild(h("p", "desk-clear", "No Claude Code activity yet today in your recent projects."));
    for (const p of list) {
      const sec = inner.appendChild(h("div", "desk-sec"));
      sec.textContent = p.name.toUpperCase();
      sec.title = p.path;
      for (const s of p.sessions) {
        const card = inner.appendChild(h("div", "desk-card recap"));
        const top = card.appendChild(h("div", "desk-head"));
        const name = top.appendChild(h("button", "desk-name", s.title));
        name.title = "Open this conversation";
        name.onclick = () => openSession(p.path, s);
        top.appendChild(h("span", "grow"));
        top.appendChild(h("span", "desk-time", relTime(s.updatedMs)));
        const meta = card.appendChild(h("div", "desk-why"));
        meta.textContent = `${s.prompts} prompt${s.prompts === 1 ? "" : "s"}${s.files.length ? ` · ${s.files.length} file${s.files.length === 1 ? "" : "s"}` : ""}`;
        if (s.files.length) {
          const fl = card.appendChild(h("div", "desk-files"));
          for (const f of s.files.slice(0, 12)) fl.appendChild(h("code", undefined, f));
          if (s.files.length > 12) fl.appendChild(h("span", "rv-dim", `+${s.files.length - 12} more`));
        }
        if (s.lastAssistant) card.appendChild(this.report(s.lastAssistant, s.sessionId));
      }
    }
  }
}
