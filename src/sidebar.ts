// Sidebar rendering: project switcher, search, chats grouped by state
// (needs you, working, ready, ended), HISTORY, hooks footer.
// Rebuilt from a plain model on every change (lists are small). All user text
// goes through textContent — never innerHTML.

import { clickable, h, keepFocus } from "./dom";
import { icon } from "./icons";
import { folded as isFolded, GROUP_LABEL, GROUPS, plainLine, search, setFolded, type Group, type Searchable } from "./order";
import { isCollapsed, resizeHandle, showRail, toggleSidebar } from "./layout";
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
  /** Running shells/agents (activity.ts). */
  activity?: { text: string; live: boolean; title: string } | null;
  /** Where it is listed (see order.ts). */
  group: Group;
}

/** One thing ⌘K can find: an open chat in any project, or a saved session. */
export interface SearchRow extends Searchable {
  key: string;
  projectPath: string;
  /** In the project that is open now. */
  here: boolean;
  chat?: ChatView;
  history?: SessionInfo;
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
  /** "chat", or the page shown instead (inbox, today, news, keys, …). */
  view: string;
  version: string;
  /** New features the user hasn't checked yet. */
  newsCount: number;
  inboxCount: number;
  /** The system monitor strip, shown above the footer (kept across rebuilds). */
  monitor?: HTMLElement;
  /** Everything search can find, across recent projects. */
  search: SearchRow[];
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
  /** A saved session of any recent project (switches project first). */
  openHistoryIn(project: string, s: SessionInfo): void;
  /** Search was opened: load the other projects' history. */
  searchOpened(): void;
  openHooks(): void;
  openInbox(): void;
  openToday(): void;
  openNews(): void;
  openShortcuts(): void;
  openThemes(): void;
  openSystem(): void;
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

/** Claude at work: Claude Code's own spinner glyphs (· ✢ ✳ ✶ ✻ ✽ and back), not
 *  Anthropic's logo. One shared timer sets the glyph as a CSS variable on the
 *  page, so every icon moves together, rebuilt rows never restart, and nothing
 *  runs while no Claude is working, the window is hidden or motion is reduced. */
const GLYPHS = ["·", "✢", "✳\uFE0E", "✶", "✻", "✽", "✻", "✶", "✳\uFE0E", "✢"];
let glyphTimer = 0;
let glyphFrame = 0;
const reduceMotion = matchMedia("(prefers-reduced-motion: reduce)");

function glyphTick() {
  if (document.hidden || reduceMotion.matches || !document.querySelector(".st-agent")) {
    window.clearInterval(glyphTimer);
    glyphTimer = 0;
    return;
  }
  glyphFrame = (glyphFrame + 1) % GLYPHS.length;
  document.documentElement.style.setProperty("--claude-glyph", `"${GLYPHS[glyphFrame]}"`);
}

function startGlyphs() {
  if (!glyphTimer && !reduceMotion.matches && !document.hidden) glyphTimer = window.setInterval(glyphTick, 120);
}
document.addEventListener("visibilitychange", () => {
  if (!document.hidden && document.querySelector(".st-agent")) startGlyphs();
});

export function claudeGlyph(cls = "st st-agent"): HTMLElement {
  const el = h("span", cls);
  el.setAttribute("aria-hidden", "true");
  queueMicrotask(startGlyphs);
  return el;
}

export function statusIcon(c: { status: ChatStatus; unread: boolean; exited: boolean; tone?: "good" | "warn" | "bad" }): HTMLElement {
  const st = c.exited ? "exited" : (c.status ?? "none");
  if (st === "running") {
    const el = claudeGlyph();
    el.title = "Claude is working…";
    return el;
  }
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

/** Two letters for a chat or project icon: "Fix login" → "FL", "api" → "Ap". */
export function initials(name: string): string {
  const words = name.trim().split(/[\s_\-/.]+/).filter(Boolean);
  if (!words.length) return "?";
  const first = [...words[0]];
  const s = words.length === 1 ? first.slice(0, 2).join("") : first[0] + [...words[1]][0];
  return s.charAt(0).toUpperCase() + s.slice(1);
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
  private scrollTop = 0;
  private scrollKey = "list";
  private last: SidebarModel | null = null;
  /** Find chat (⌘K): a filter over chats and history. */
  private filterOpen = false;
  private filter = "";
  private filterSel = 0;
  private filterEl: HTMLInputElement | null = null;

  render(m: SidebarModel) {
    this.last = m;
    const f = this.filterEl;
    const had = !!f && document.activeElement === f;
    const sel = had ? [f.selectionStart, f.selectionEnd] : null;
    keepFocus(this.root, () => this.draw(m));
    // The filter field is reused across redraws, so typing is never interrupted.
    if (had && f && f.isConnected) {
      f.focus();
      if (sel) f.setSelectionRange(sel[0], sel[1]);
    }
  }

  private redraw() {
    if (this.last) this.render(this.last);
  }

  /** Rename a chat (⌘R). */
  rename(id: string) {
    this.a.startRename(id);
  }

  /** Open "Find chat" and put the cursor in it (⌘K). */
  openFilter() {
    if (!this.filterOpen) this.a.searchOpened();
    this.filterOpen = true;
    this.filterSel = 0;
    this.redraw();
    requestAnimationFrame(() => {
      this.filterEl?.focus();
      this.filterEl?.select();
    });
  }

  private closeFilter() {
    this.filterOpen = false;
    this.filter = "";
    this.filterSel = 0;
    this.a.cancelEdit();
  }

  private draw(m: SidebarModel) {
    this.menuOpen = m.menuOpen;
    const r = this.root;
    const rail = isCollapsed() && !m.editing && !this.filterOpen;
    showRail(rail);
    const old = r.querySelector<HTMLElement>(".sb-scroll");
    if (old) this.scrollTop = old.scrollTop;
    r.replaceChildren();
    r.appendChild(h("div", "sb-drag")).setAttribute("data-tauri-drag-region", "");
    const tog = r.appendChild(h("button", "sb-toggle"));
    tog.type = "button";
    tog.dataset.key = "sb-toggle";
    const folded = isCollapsed();
    tog.title = folded ? "Show sidebar (⌘B)" : "Hide sidebar (⌘B)";
    tog.setAttribute("aria-label", folded ? "Show sidebar" : "Hide sidebar");
    tog.setAttribute("aria-expanded", String(!folded));
    tog.appendChild(icon("sidebar", 16));
    tog.onclick = () => toggleSidebar();
    if (rail) {
      this.drawRail(m);
      return;
    }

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
    inbox.appendChild(h("span", "st nav-ico")).appendChild(icon("inbox", 15));
    inbox.appendChild(h("span", "label", "Inbox"));
    if (m.inboxCount) inbox.appendChild(h("span", "attn", String(m.inboxCount)));
    inbox.appendChild(h("span", "meta", "⌘I"));
    inbox.title = "Everything that needs you, across all projects";
    clickable(inbox, "inbox", () => this.a.openInbox());
    const today = nav.appendChild(h("div", `sb-item nav${m.view === "today" ? " active" : ""}`));
    today.appendChild(h("span", "st nav-ico")).appendChild(icon("clock", 15));
    today.appendChild(h("span", "label", "Today"));
    today.appendChild(h("span", "meta", "⌘D"));
    today.title = "What Claude did today, per project";
    clickable(today, "today", () => this.a.openToday());
    if (m.newsCount || m.view === "news") {
      const news = nav.appendChild(h("div", `sb-item nav${m.view === "news" ? " active" : ""}`));
      news.appendChild(h("span", "st nav-ico")).appendChild(icon("sparkle", 15));
      news.appendChild(h("span", "label", "What's new"));
      if (m.newsCount) news.appendChild(h("span", "meta", `${m.newsCount} to try`));
      news.title = "What this version added, and how to try it";
      clickable(news, "news", () => this.a.openNews());
    }

    // Search: always visible, across every recent project (⌘K).
    r.appendChild(this.searchBox(m));

    const scroll = r.appendChild(h("div", "sb-scroll"));
    // Keep the list where the user scrolled it (it is rebuilt on every change):
    // the position is tracked here, so two rebuilds in one frame can't lose it.
    const key = this.filterOpen ? "search" : "list";
    if (key !== this.scrollKey) {
      this.scrollKey = key;
      this.scrollTop = 0;
    }
    scroll.onscroll = () => (this.scrollTop = scroll.scrollTop);
    const keepScroll = () => (scroll.scrollTop = this.scrollTop);
    if (this.filterOpen) {
      this.drawFiltered(m, scroll);
      keepScroll();
      if (m.monitor) r.appendChild(m.monitor);
      this.drawFooter(m, r);
      r.appendChild(resizeHandle());
      return;
    }
    if (m.current) {
      const order = m.chats; // already in display order (order.ts)
      const index = new Map(order.map((c, i) => [c.id, i]));
      for (const g of GROUPS) {
        const list = order.filter((c) => c.group === g);
        if (!list.length) continue;
        // "New chat" sits above finished chats, or at the end when there are none (below).
        if (g === "ended") this.drawNewRow(m, scroll);
        const foldable = g === "ended";
        const shut = foldable && isFolded("ended");
        scroll.appendChild(this.section(`${GROUP_LABEL[g]} · ${list.length}`, foldable ? "ended" : null, shut, g));
        if (!shut) for (const c of list) scroll.appendChild(this.chatRow(m, c, index.get(c.id) ?? 99));
      }
      if (!order.some((c) => c.group === "ended")) this.drawNewRow(m, scroll);
      if (!order.length) scroll.appendChild(h("div", "sb-empty", "No chats yet. Start one with ⌘T."));

      // HISTORY (folded until opened; remembered)
      const shut = isFolded("history");
      scroll.appendChild(this.section(`HISTORY · ${m.history.length}`, "history", shut, "history"));
      if (!shut) {
        if (m.history.length === 0) scroll.appendChild(h("div", "sb-empty", "No saved sessions"));
        for (const s of m.history) scroll.appendChild(this.historyRow(s, () => this.a.openHistory(s)));
      }
    }
    keepScroll();

    if (m.monitor) r.appendChild(m.monitor);
    this.drawFooter(m, r);
    r.appendChild(resizeHandle());
  }

  private drawNewRow(m: SidebarModel, scroll: HTMLElement) {
    if (m.editing?.kind === "new") {
      const row = scroll.appendChild(h("div", "sb-item"));
      row.appendChild(h("span", "st st-none"));
      row.appendChild(this.input(m, "Name (optional), then Enter"));
    } else {
      const add = scroll.appendChild(h("div", "sb-item sb-new"));
      add.appendChild(h("span", "st")).appendChild(icon("plus", 14));
      add.appendChild(h("span", "label", "New chat"));
      add.appendChild(h("span", "meta", "⌘T"));
      clickable(add, "new", () => this.a.startNewChat());
    }
  }

  /** A group header; foldable ones show ▸/▾ and remember their state. */
  private section(text: string, foldKey: string | null, shut: boolean, kind: string): HTMLElement {
    const sec = h("div", `sb-section sb-group g-${kind}${foldKey ? " foldable" : ""}`);
    if (foldKey) {
      sec.appendChild(h("span", `chev${shut ? "" : " open"}`, "▸"));
      sec.setAttribute("role", "button");
      sec.setAttribute("aria-expanded", String(!shut));
      sec.title = shut ? "Show" : "Hide";
      clickable(sec, `fold:${foldKey}`, () => {
        setFolded(foldKey, !shut);
        this.redraw();
      });
    }
    sec.appendChild(h("span", "grow", text));
    return sec;
  }

  private historyRow(s: SessionInfo, go: () => void, project?: string): HTMLElement {
    const row = h("div", "sb-item history");
    row.title = `${s.title}\nResume session ${s.sessionId}`;
    row.appendChild(h("span", "label", s.title));
    if (project) row.appendChild(h("span", "tag proj", project));
    row.appendChild(h("span", "meta", relTime(s.mtimeMs)));
    clickable(row, `h:${s.sessionId}`, go);
    return row;
  }

  private drawFooter(m: SidebarModel, r: HTMLElement) {
    // Footer: updates, hooks prompt, themes and shortcuts, status-hooks state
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
    const tools = f.appendChild(h("div", "row sb-tools"));
    const th = tools.appendChild(h("button", "sb-tool"));
    th.type = "button";
    th.dataset.key = "sb-themes";
    th.title = "Choose a color theme (⌘,)";
    th.appendChild(icon("contrast", 14));
    th.append("Themes");
    th.onclick = () => this.a.openThemes();
    const ks = tools.appendChild(h("button", `sb-tool${m.view === "keys" ? " on" : ""}`));
    ks.type = "button";
    ks.dataset.key = "sb-keys";
    ks.title = "All keyboard shortcuts (⌘/)";
    ks.appendChild(icon("keyboard", 14));
    ks.append("Shortcuts");
    ks.onclick = () => this.a.openShortcuts();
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

  /** Collapsed sidebar: a slim rail of icons. Everything still works by click. */
  private drawRail(m: SidebarModel) {
    const r = this.root;
    const proj = r.appendChild(h("div", "sb-project rail-proj"));
    const pb = proj.appendChild(h("button", "rail-btn rail-avatar", initials(m.current?.name ?? "")));
    pb.type = "button";
    pb.dataset.key = "rail-proj";
    pb.title = m.current ? `${m.current.name}\n${m.current.path}\nClick to switch project` : "Open a project";
    pb.setAttribute("aria-label", m.current ? `Project ${m.current.name}` : "Open a project");
    pb.onclick = () => (m.current || m.projects.length ? this.a.toggleMenu(!m.menuOpen) : this.a.openProject());
    if (m.otherAttention > 0) pb.appendChild(h("span", "rail-badge", String(m.otherAttention))).title = "Chats in other projects need attention";
    if (m.menuOpen) proj.appendChild(this.projectMenu(m));

    const btn = (parent: HTMLElement, key: string, ico: string, tip: string, active: boolean, fn: () => void, badge?: number) => {
      const b = parent.appendChild(h("div", `rail-btn${active ? " active" : ""}`));
      b.appendChild(icon(ico, 17));
      b.title = tip;
      b.setAttribute("aria-label", tip);
      if (badge) b.appendChild(h("span", "rail-badge", String(badge)));
      clickable(b, key, fn);
      return b;
    };
    const nav = r.appendChild(h("div", "rail-nav"));
    btn(nav, "inbox", "inbox", "Inbox (⌘I)", m.view === "inbox", () => this.a.openInbox(), m.inboxCount);
    btn(nav, "today", "clock", "Today (⌘D)", m.view === "today", () => this.a.openToday());
    if (m.newsCount || m.view === "news") {
      const news = btn(nav, "news", "sparkle", "What's new", m.view === "news", () => this.a.openNews(), m.newsCount);
      // Features to try are not urgent: no red badge like the Inbox.
      news.querySelector(".rail-badge")?.classList.add("soft");
    }

    const sc = r.appendChild(h("div", "rail-scroll"));
    if (m.current) {
      const shut = isFolded("ended");
      m.chats.forEach((c, i) => {
        if (!(shut && c.group === "ended" && !c.active)) sc.appendChild(this.railChat(m, c, i));
      });
      const add = sc.appendChild(h("div", "rail-btn rail-new"));
      add.appendChild(icon("plus", 17));
      add.title = "New chat (⌘T)";
      add.setAttribute("aria-label", "New chat");
      clickable(add, "new", () => this.a.startNewChat());
    }

    const foot = r.appendChild(h("div", "rail-foot"));
    if (m.update.kind !== "none") {
      const u = btn(foot, "rail-update", "sparkle", "Update available: show it", false, () => toggleSidebar());
      u.classList.add("accent");
    }
    btn(foot, "rail-system", "monitor", "System monitor (⌘⇧M)", m.view === "system", () => this.a.openSystem());
    btn(foot, "sb-themes", "contrast", "Themes (⌘,)", false, () => this.a.openThemes());
    btn(foot, "sb-keys", "keyboard", "Shortcuts (⌘/)", m.view === "keys", () => this.a.openShortcuts());
    const state = !m.hooks ? "off" : m.hooks.error ? "err" : m.hooks.enabled ? "on" : "off";
    const st = foot.appendChild(h("div", "rail-btn rail-status"));
    st.appendChild(h("span", `dot ${state}`));
    st.title = (state === "on" ? "Live status on" : state === "err" ? "Live status: problem" : "Live status off") + " · Setup";
    clickable(st, "rail-setup", () => this.a.openHooks());
  }

  private railChat(m: SidebarModel, c: ChatView, i: number): HTMLElement {
    const b = h("div", `rail-btn rail-chat${c.active && m.view === "chat" ? " active" : ""}${c.unread ? " unread" : ""}${c.exited ? " exited" : ""}`);
    b.appendChild(h("span", "rail-initials", initials(c.name)));
    b.appendChild(c.perm ? h("span", "st st-waiting") : statusIcon(c));
    const what = c.perm ? "Needs permission" : c.step;
    b.title = [c.name, what, c.tag ? `Running in ${c.tag}` : "", i < 9 ? `⌘${i + 1}` : ""].filter(Boolean).join("\n");
    b.setAttribute("aria-label", c.name);
    clickable(b, c.id, () => this.a.selectChat(c.id));
    return b;
  }

  /** The search field and the + button; the field is reused so typing is never interrupted. */
  private searchBox(m: SidebarModel): HTMLElement {
    const row = h("div", "sb-search");
    let inp = this.filterEl;
    if (!inp) {
      inp = this.filterEl = h("input", "sb-input sb-filter");
      inp.placeholder = "Search all chats   ⌘K";
      inp.spellcheck = false;
      inp.maxLength = 80;
      inp.setAttribute("aria-label", "Search all chats");
      inp.onfocus = () => {
        if (this.filterOpen) return;
        this.filterOpen = true;
        this.filterSel = 0;
        this.a.searchOpened();
        this.redraw();
      };
      inp.oninput = () => {
        this.filter = this.filterEl!.value;
        this.filterSel = 0;
        this.redraw();
      };
      inp.onblur = () => {
        // An empty search closes when you click away (after any click on a row).
        window.setTimeout(() => {
          if (this.filterOpen && !this.filter.trim() && document.activeElement !== this.filterEl) {
            this.filterOpen = false;
            this.filterSel = 0;
            this.redraw();
          }
        }, 200);
      };
      inp.onkeydown = (e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          if (this.filter) {
            this.filter = this.filterEl!.value = "";
            this.filterSel = 0;
            this.redraw();
          } else {
            this.closeFilter();
            this.filterEl?.blur();
          }
        } else if (e.key === "Enter") {
          e.preventDefault();
          this.picks[this.filterSel]?.();
        } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
          e.preventDefault();
          const n = this.picks.length;
          if (n) this.filterSel = (this.filterSel + (e.key === "ArrowDown" ? 1 : n - 1)) % n;
          this.redraw();
        }
      };
    }
    inp.value = this.filter;
    row.appendChild(h("span", "sb-search-ico")).appendChild(icon("search", 13));
    row.appendChild(inp);
    if (m.current) {
      const plus = row.appendChild(h("button", "sb-plus"));
      plus.type = "button";
      plus.dataset.key = "sb-plus";
      plus.title = "New chat (⌘T)";
      plus.setAttribute("aria-label", "New chat");
      plus.appendChild(icon("plus", 15));
      plus.onclick = () => this.a.startNewChat();
    }
    return row;
  }

  /** Search results: open chats of every recent project, then saved sessions. */
  private drawFiltered(m: SidebarModel, scroll: HTMLElement) {
    const q = this.filter.trim();
    const pick = (fn: () => void) => () => {
      this.filterOpen = false;
      this.filter = "";
      this.filterSel = 0;
      if (this.filterEl) this.filterEl.value = "";
      fn();
    };
    this.picks = [];
    if (!q) {
      scroll.appendChild(h("div", "sb-empty sb-hint", "Type a chat or project name. Every recent project is searched, on this Mac only."));
      return;
    }
    const found = search(m.search, q);
    const groups: [string, SearchRow[]][] = [
      ["THIS PROJECT", found.filter((r) => r.chat && r.here)],
      ["OTHER PROJECTS", found.filter((r) => r.chat && !r.here)],
      ["HISTORY", found.filter((r) => r.history)],
    ];
    let selEl: HTMLElement | null = null;
    for (const [title, rows] of groups) {
      if (!rows.length) continue;
      scroll.appendChild(h("div", "sb-section", `${title} · ${rows.length}`));
      for (const r of rows) {
        let row: HTMLElement;
        let go: () => void;
        if (r.chat) {
          const c = r.chat;
          go = pick(() => this.a.selectChat(c.id));
          row = this.chatRow(m, c, 99, true);
          if (!r.here) row.querySelector(".label")?.after(h("span", "tag proj", r.projectName));
        } else {
          const s = r.history!;
          go = pick(() => (r.here ? this.a.openHistory(s) : this.a.openHistoryIn(r.projectPath, s)));
          row = this.historyRow(s, go, r.here ? undefined : r.projectName);
        }
        if (this.picks.length === this.filterSel) {
          row.classList.add("kbd-sel");
          selEl = row;
        }
        clickable(row, `s:${r.key}`, go);
        scroll.appendChild(row);
        this.picks.push(go);
      }
    }
    if (!this.picks.length) scroll.appendChild(h("div", "sb-empty", `Nothing matches “${q}”`));
    else scroll.appendChild(h("div", "sb-empty sb-hint", "Enter opens · ↑ ↓ choose · Esc clears"));
    const sel = selEl;
    if (sel) {
      // After the caller restored the old position.
      queueMicrotask(() => {
        sel.scrollIntoView({ block: "nearest" });
        this.scrollTop = scroll.scrollTop;
      });
    }
  }

  private picks: (() => void)[] = [];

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

  private chatRow(m: SidebarModel, c: ChatView, i: number, inSearch = false): HTMLElement {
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
    row.title = `${tip}\nDouble-click or ✎ to rename`;
    const text = row.appendChild(h("span", "label"));
    text.appendChild(h("span", "name", c.name));
    if (c.perm) text.appendChild(h("span", "step perm-note", "Needs permission"));
    else if (c.step) text.appendChild(h("span", "step", plainLine(c.step)));
    if (c.activity) {
      const act = text.appendChild(h("span", "act-line"));
      act.appendChild(h("span", `act-dot${c.activity.live ? " live" : ""}`));
      act.appendChild(h("span", "act-line-text", c.activity.text));
      act.title = c.activity.title;
      row.classList.add("two");
    }
    if (c.collision) row.appendChild(h("span", "warn-ico", "⚠\uFE0E")).title = c.collision;
    if (c.tag) {
      row.title = `${tip}\nRunning in ${c.tag} — read-only live view`;
      row.appendChild(h("span", "tag", c.tag));
    }
    if (c.tag || inSearch) {
      if (!inSearch) clickable(row, c.id, () => this.a.selectChat(c.id));
      return row;
    }
    const ren = row.appendChild(h("button", "close rename"));
    ren.type = "button";
    ren.title = c.active ? "Rename (⌘R)" : "Rename";
    ren.setAttribute("aria-label", `Rename ${c.name}`);
    ren.appendChild(icon("pencil", 13));
    ren.onclick = (e) => {
      e.stopPropagation();
      this.a.startRename(c.id);
    };
    const x = row.appendChild(h("button", "close"));
    x.type = "button";
    x.title = "Close chat (⌘W)";
    x.setAttribute("aria-label", `Close ${c.name}`);
    x.appendChild(icon("close", 13));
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
