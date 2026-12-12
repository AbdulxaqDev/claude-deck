// Sidebar rendering: project switcher, CHATS, HISTORY, hooks footer.
// Rebuilt from a plain model on every change (lists are small). All user text
// goes through textContent — never innerHTML.

import { clickable, h, keepFocus } from "./dom";
import type { UpdateState } from "./updater";

export type ChatStatus = "running" | "waiting" | "done" | "idle" | null;

export interface RecentProject {
  path: string;
  name: string;
  lastOpened: number;
}

export interface SessionInfo {
  sessionId: string;
  title: string;
  mtimeMs: number;
  size: number;
}

export interface ChatView {
  id: string;
  name: string;
  status: ChatStatus;
  unread: boolean;
  exited: boolean;
  active: boolean;
  /** Set for sessions running in another terminal (e.g. "iTerm"). */
  tag?: string;
  /** What the chat is doing now (from its transcript). */
  step?: string | null;
  /** How the proof check went, for finished chats. */
  tone?: "good" | "warn" | "bad";
  /** A permission request is waiting in the app. */
  perm?: boolean;
  /** Another open chat changed the same file. */
  collision?: string | null;
}

export type Editing = { kind: "new" } | { kind: "rename"; chatId: string } | null;

export interface SidebarModel {
  projects: RecentProject[];
  current: RecentProject | null;
  menuOpen: boolean;
  otherAttention: number;
  chats: ChatView[];
  history: SessionInfo[];
  editing: Editing;
  draft: string;
  hooks: { enabled: boolean; partial: boolean; error: string | null } | null;
  showHooksPrompt: boolean;
  update: UpdateState;
  view: "chat" | "inbox" | "today" | "news";
  version: string;
  /** New features the user hasn't checked yet. */
  newsCount: number;
  inboxCount: number;
}

export interface SidebarActions {
  toggleMenu(open?: boolean): void;
  selectProject(path: string): void;
  removeProject(path: string): void;
  openProject(): void;
  selectChat(id: string): void;
  startNewChat(): void;
  startRename(id: string): void;
  draftChanged(v: string): void;
  commitEdit(): void;
  cancelEdit(): void;
  closeChat(id: string): void;
  openHistory(s: SessionInfo): void;
  openHooks(): void;
  openInbox(): void;
  openToday(): void;
  openNews(): void;
  dismissHooksPrompt(): void;
  installUpdate(): void;
  dismissUpdate(): void;
}

export function relTime(ms: number): string {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return "now";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  if (s < 86400 * 30) return `${Math.floor(s / 86400)}d`;
  return new Date(ms).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

export function statusIcon(c: { status: ChatStatus; unread: boolean; exited: boolean; tone?: "good" | "warn" | "bad" }): HTMLElement {
  const st = c.exited ? "exited" : (c.status ?? "none");
  const el = h("span", `st st-${st}${c.unread && st === "done" ? " unread" : ""}${st === "done" && c.tone ? ` tone-${c.tone}` : ""}`);
  el.title = {
    running: "Working…",
    waiting: "Needs your input",
    done: c.unread ? "Finished (unread)" : "Finished",
    idle: "Idle",
    exited: "Process exited",
    none: "",
  }[st] ?? "";
  return el;
}

export class Sidebar {
  constructor(
    private root: HTMLElement,
    private a: SidebarActions,
  ) {
    // Close the project menu on outside clicks.
    document.addEventListener("mousedown", (e) => {
      if (!this.menuOpen) return;
      const t = e.target as HTMLElement;
      if (!t.closest(".sb-project")) this.a.toggleMenu(false);
    });
  }

  private menuOpen = false;

  render(m: SidebarModel) {
    keepFocus(this.root, () => this.draw(m));
  }

  private draw(m: SidebarModel) {
    this.menuOpen = m.menuOpen;
    const r = this.root;
    r.replaceChildren();
    r.appendChild(h("div", "sb-drag")).setAttribute("data-tauri-drag-region", "");

    // Project switcher
    const proj = r.appendChild(h("div", "sb-project"));
    const btn = proj.appendChild(h("button", "sb-project-btn"));
    btn.appendChild(h("span", "name", m.current ? m.current.name : "No project"));
    if (m.otherAttention > 0) {
      const b = btn.appendChild(h("span", "attn", String(m.otherAttention)));
      b.title = "Chats in other projects need attention";
    }
    btn.appendChild(h("span", "chev", "▾"));
    if (m.current) btn.title = m.current.path;
    btn.onclick = () => this.a.toggleMenu(!m.menuOpen);
    if (m.menuOpen) proj.appendChild(this.projectMenu(m));

    const nav = r.appendChild(h("div", "sb-nav"));
    const inbox = nav.appendChild(h("div", `sb-item nav${m.view === "inbox" ? " active" : ""}`));
    inbox.appendChild(h("span", "st nav-ico", "◉"));
    inbox.appendChild(h("span", "label", "Inbox"));
    if (m.inboxCount) inbox.appendChild(h("span", "attn", String(m.inboxCount)));
    inbox.appendChild(h("span", "meta", "⌘I"));
    inbox.title = "Everything that needs you, across all projects";
    clickable(inbox, "inbox", () => this.a.openInbox());
    const today = nav.appendChild(h("div", `sb-item nav${m.view === "today" ? " active" : ""}`));
    today.appendChild(h("span", "st nav-ico", "◷"));
    today.appendChild(h("span", "label", "Today"));
    today.appendChild(h("span", "meta", "⌘D"));
    today.title = "What Claude did today, per project";
    clickable(today, "today", () => this.a.openToday());
    if (m.newsCount || m.view === "news") {
      const news = nav.appendChild(h("div", `sb-item nav${m.view === "news" ? " active" : ""}`));
      news.appendChild(h("span", "st nav-ico", "✦"));
      news.appendChild(h("span", "label", "What's new"));
      if (m.newsCount) news.appendChild(h("span", "meta", `${m.newsCount} to try`));
      news.title = "What this version added, and how to try it";
      clickable(news, "news", () => this.a.openNews());
    }

    const scroll = r.appendChild(h("div", "sb-scroll"));
    if (m.current) {
      // CHATS
      const sec = scroll.appendChild(h("div", "sb-section"));
      sec.appendChild(h("span", "grow", "CHATS"));
      const plus = sec.appendChild(h("button", undefined, "+"));
      plus.title = "New chat (⌘T)";
      plus.onclick = () => this.a.startNewChat();
      m.chats.forEach((c, i) => scroll.appendChild(this.chatRow(m, c, i)));
      if (m.editing?.kind === "new") {
        const row = scroll.appendChild(h("div", "sb-item"));
        row.appendChild(h("span", "st st-none"));
        row.appendChild(this.input(m, "Name (optional), then Enter"));
      } else {
        const add = scroll.appendChild(h("div", "sb-item sb-new"));
        add.appendChild(h("span", "st", "+"));
        add.appendChild(h("span", "label", "New chat"));
        add.appendChild(h("span", "meta", "⌘T"));
        clickable(add, "new", () => this.a.startNewChat());
      }

      // HISTORY
      const hs = scroll.appendChild(h("div", "sb-section"));
      hs.appendChild(h("span", "grow", "HISTORY"));
      if (m.history.length === 0) scroll.appendChild(h("div", "sb-empty", "No saved sessions"));
      for (const s of m.history) {
        const row = scroll.appendChild(h("div", "sb-item history"));
        row.title = `${s.title}\nResume session ${s.sessionId}`;
        row.appendChild(h("span", "label", s.title));
        row.appendChild(h("span", "meta", relTime(s.mtimeMs)));
        clickable(row, `h:${s.sessionId}`, () => this.a.openHistory(s));
      }
    }

    // Footer: status-hooks state
    const f = r.appendChild(h("div", "sb-footer"));
    this.updateBanner(f, m.update);
    if (m.showHooksPrompt && m.hooks && !m.hooks.enabled) {
      const p = f.appendChild(h("div", "sb-prompt"));
      p.appendChild(
        h(
          "p",
          undefined,
          m.hooks.partial
            ? "New: approve Claude's permission requests right from Deck. Update the hooks to turn it on?"
            : "Show live status (working / needs you / done) and approve Claude's permission requests from Deck?",
        ),
      );
      const row = p.appendChild(h("div", "row"));
      const en = row.appendChild(h("button", "btn primary", "Enable…"));
      en.onclick = () => this.a.openHooks();
      const no = row.appendChild(h("button", "btn", "Not now"));
      no.onclick = () => this.a.dismissHooksPrompt();
    }
    const row = f.appendChild(h("div", "row"));
    const state = !m.hooks ? "off" : m.hooks.error ? "err" : m.hooks.enabled ? "on" : "off";
    row.appendChild(h("span", `dot ${state}`));
    row.appendChild(
      h("span", "grow", state === "on" ? "Live status on" : state === "err" ? "Live status: problem" : "Live status off"),
    );
    if (m.hooks?.error) row.title = m.hooks.error;
    const ver = row.appendChild(h("button", "link", `v${m.version}`));
    ver.title = "What's new";
    ver.onclick = () => this.a.openNews();
    const set = row.appendChild(h("button", "link", "Setup"));
    set.onclick = () => this.a.openHooks();
  }

  private updateBanner(f: HTMLElement, u: UpdateState) {
    if (u.kind === "none") return;
    const p = f.appendChild(h("div", "sb-prompt sb-update"));
    const row = () => p.appendChild(h("div", "row"));
    switch (u.kind) {
      case "available": {
        p.appendChild(h("p", undefined, `Update v${u.version} available`));
        const r = row();
        const go = r.appendChild(h("button", "btn primary", "Restart to update"));
        go.onclick = () => this.a.installUpdate();
        const later = r.appendChild(h("button", "btn", "Later"));
        later.onclick = () => this.a.dismissUpdate();
        break;
      }
      case "downloading": {
        p.appendChild(h("p", undefined, `Downloading v${u.version}${u.percent == null ? "…" : ` — ${u.percent}%`}`));
        const bar = p.appendChild(h("div", "progress"));
        const fill = bar.appendChild(h("div", u.percent == null ? "fill indeterminate" : "fill"));
        if (u.percent != null) fill.style.width = `${u.percent}%`;
        break;
      }
      case "installed": {
        p.appendChild(h("p", undefined, `v${u.version} is installed. Restart to finish updating.`));
        const go = row().appendChild(h("button", "btn primary", "Restart now"));
        go.onclick = () => this.a.installUpdate();
        break;
      }
      case "error": {
        const e = p.appendChild(h("p", "error", `Update to v${u.version} failed.`));
        e.title = u.message;
        const r = row();
        const retry = r.appendChild(h("button", "btn", "Retry"));
        retry.onclick = () => this.a.installUpdate();
        const later = r.appendChild(h("button", "btn", "Later"));
        later.onclick = () => this.a.dismissUpdate();
        break;
      }
    }
  }

  private projectMenu(m: SidebarModel): HTMLElement {
    const menu = h("div", "sb-menu");
    for (const p of m.projects) {
      const it = menu.appendChild(h("div", "sb-menu-item"));
      const g = it.appendChild(h("div", "grow"));
      g.appendChild(h("div", "title", p.name));
      g.appendChild(h("div", "sub", p.path));
      it.title = p.path;
      clickable(it, `p:${p.path}`, () => this.a.selectProject(p.path));
      const x = it.appendChild(h("button", "x", "×"));
      x.title = "Remove from recent projects";
      x.onclick = (e) => {
        e.stopPropagation();
        this.a.removeProject(p.path);
      };
    }
    if (m.projects.length) menu.appendChild(h("div", "sb-menu-sep"));
    const open = menu.appendChild(h("div", "sb-menu-item"));
    open.appendChild(h("span", "grow", "Open project…"));
    open.appendChild(h("span", "kbd", "⌘O"));
    clickable(open, "open", () => this.a.openProject());
    return menu;
  }

  private chatRow(m: SidebarModel, c: ChatView, i: number): HTMLElement {
    const row = h(
      "div",
      `sb-item${c.active && m.view === "chat" ? " active" : ""}${c.unread ? " unread" : ""}${c.exited ? " exited" : ""}${c.step ? " two" : ""}`,
    );
    row.appendChild(c.perm ? h("span", "st st-waiting") : statusIcon(c));
    if (m.editing?.kind === "rename" && m.editing.chatId === c.id) {
      row.appendChild(this.input(m, "Chat name"));
      return row;
    }
    const tip = [c.name, c.step, i < 9 ? `⌘${i + 1}` : ""].filter(Boolean).join("\n");
    row.title = `${tip}\nDouble-click to rename`;
    const text = row.appendChild(h("span", "label"));
    text.appendChild(h("span", "name", c.name));
    if (c.perm) text.appendChild(h("span", "step perm-note", "Needs permission"));
    else if (c.step) text.appendChild(h("span", "step", c.step));
    if (c.collision) row.appendChild(h("span", "warn-ico", "⚠")).title = c.collision;
    if (c.tag) {
      row.title = `${tip}\nRunning in ${c.tag} — read-only live view`;
      row.appendChild(h("span", "tag", c.tag));
    }
    if (c.tag) {
      clickable(row, c.id, () => this.a.selectChat(c.id));
      return row;
    }
    const x = row.appendChild(h("button", "close", "×"));
    x.title = "Close chat (⌘W)";
    x.setAttribute("aria-label", `Close ${c.name}`);
    x.onclick = (e) => {
      e.stopPropagation();
      this.a.closeChat(c.id);
    };
    clickable(row, c.id, () => this.a.selectChat(c.id));
    row.ondblclick = (e) => {
      e.preventDefault();
      this.a.startRename(c.id);
    };
    return row;
  }

  private input(m: SidebarModel, placeholder: string): HTMLInputElement {
    const inp = h("input", "sb-input");
    inp.placeholder = placeholder;
    inp.value = m.draft;
    inp.spellcheck = false;
    inp.maxLength = 80;
    inp.oninput = () => this.a.draftChanged(inp.value);
    let done = false;
    inp.onkeydown = (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        done = true;
        this.a.commitEdit();
      } else if (e.key === "Escape") {
        e.preventDefault();
        done = true;
        this.a.cancelEdit();
      }
    };
    inp.onblur = () => {
      if (done || !inp.isConnected) return;
      done = true;
      // Commits on blur (like Finder); a new chat without a name is cancelled.
      if (m.editing?.kind === "rename" || inp.value.trim()) this.a.commitEdit();
      else this.a.cancelEdit();
    };
    requestAnimationFrame(() => {
      if (!inp.isConnected) return;
      inp.focus();
      inp.setSelectionRange(inp.value.length, inp.value.length);
    });
    return inp;
  }
}
