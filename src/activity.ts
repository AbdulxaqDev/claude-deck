// What each chat is running right now: background shells, agents, monitors,
// scheduled wakeups — as a strip above the terminal, a drawer with live output,
// sidebar badges and a cross-chat section in the Inbox. Data comes from the
// chat's transcript (src-tauri/src/activity.rs). All text via textContent.

import "./activity.css";
import { invoke } from "@tauri-apps/api/core";
import { clickable, h } from "./dom";
import { claudeGlyph } from "./sidebar";

export type ActKind = "shell" | "agent" | "monitor" | "wakeup" | "cron" | "tool";
export type ActStatus = "running" | "scheduled" | "completed" | "failed" | "killed" | "stopped" | "unknown";

export interface ActItem {
  kind: ActKind;
  id: string;
  taskId: string | null;
  title: string;
  sub: string | null;
  status: ActStatus;
  background: boolean;
  startedMs: number;
  endedMs: number | null;
  detail: string | null;
  exitCode: number | null;
  toolCount: number | null;
  hasOutput: boolean;
  dueMs: number | null;
}

type Output =
  | { kind: "text"; text: string; size: number; truncated: boolean; mtimeMs: number }
  | { kind: "steps"; steps: { ms: number; kind: "tool" | "text" | "error"; name: string | null; text: string }[]; mtimeMs: number }
  | { kind: "none"; reason: string };

/** What Activity needs to know about an open chat. */
export interface ActChat {
  id: string;
  name: string;
  project: string;
  projectName: string;
  sessionId: string;
  /** A Claude process runs in it. */
  alive: boolean;
  /** Shown in the chat view right now. */
  active: boolean;
}

export interface ActBadge {
  text: string;
  live: boolean;
  title: string;
}

interface Actions {
  chats(): ActChat[];
  /** Data changed: re-render (sidebar badges, Inbox). */
  changed(): void;
  /** Show this chat in the chat view. */
  open(chatId: string): void;
}

/** Failed items stay in the strip this long (evidence); finished ones leave at once
 *  and are listed behind the "✓ N" button in the title bar. */
const RECENT_MS = 90_000;
const NOUN: Record<ActKind, [string, string]> = {
  shell: ["shell", "shells"],
  agent: ["agent", "agents"],
  monitor: ["monitor", "monitors"],
  wakeup: ["wakeup", "wakeups"],
  cron: ["scheduled task", "scheduled tasks"],
  tool: ["tool", "tools"],
};
const ICON: Record<ActKind, string> = { shell: "$", agent: "✦", monitor: "◉", wakeup: "⏱", cron: "↻", tool: "›" };
const MARK: Record<string, string> = { completed: "✓", failed: "✗", killed: "■", stopped: "■", unknown: "?" };

const isLive = (i: ActItem) => i.status === "running" || i.status === "scheduled";

export function elapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  const hh = Math.floor(m / 60);
  return `${hh}h ${String(m % 60).padStart(2, "0")}m`;
}

/** Live time label of an item: running time, countdown, or how long it ran. */
function timeLabel(i: ActItem, now: number): string {
  if (i.status === "scheduled" && i.dueMs) return i.dueMs > now ? `in ${elapsed(i.dueMs - now)}` : "now";
  if (isLive(i)) return elapsed(now - i.startedMs);
  return i.endedMs ? elapsed(i.endedMs - i.startedMs) : "";
}

function statusWord(i: ActItem): string {
  switch (i.status) {
    case "running":
      return "Running";
    case "scheduled":
      return "Scheduled";
    case "completed":
      return "Finished";
    case "failed":
      return i.exitCode != null ? `Failed · exit ${i.exitCode}` : "Failed";
    case "killed":
      return "Stopped";
    case "stopped":
      return "Ended";
    default:
      return "Unknown";
  }
}

export function countLabel(items: ActItem[]): string {
  const counts = new Map<ActKind, number>();
  for (const i of items) if (isLive(i) && i.kind !== "tool") counts.set(i.kind, (counts.get(i.kind) ?? 0) + 1);
  const order: ActKind[] = ["shell", "agent", "monitor", "wakeup", "cron"];
  return order
    .filter((k) => counts.get(k))
    .map((k) => {
      const n = counts.get(k)!;
      return `${n} ${NOUN[k][n === 1 ? 0 : 1]}`;
    })
    .join(" · ");
}

interface ChatState {
  items: ActItem[];
  sig: string;
  nextMs: number;
  busy: boolean;
  /** When its current Claude process started (anything older is over). */
  sinceMs: number | null;
}

export class Activity {
  private state = new Map<string, ChatState>();
  private strip: HTMLElement;
  private drawer: HTMLElement;
  private showFinished = false;
  private open: { chatId: string; itemId: string } | null = null;
  private outSeq = 0;
  private outTimer = 0;
  private stripKey = "";
  private recentUntil = 0;
  private outKey = "";

  constructor(
    main: HTMLElement,
    before: HTMLElement,
    private a: Actions,
  ) {
    this.strip = main.insertBefore(h("div", "act-strip"), before);
    this.strip.id = "act-strip";
    this.strip.hidden = true;
    this.strip.setAttribute("aria-label", "Running in this chat");
    this.drawer = main.appendChild(h("aside", "act-drawer"));
    this.drawer.id = "act-drawer";
    this.drawer.hidden = true;
    this.drawer.addEventListener("keydown", (e) => {
      if (e.key === "Escape") this.closeDrawer();
    });
    window.setInterval(() => this.tick(), 1000);
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) this.tick();
    });
  }

  /** A Claude process was (re)started in this chat. */
  started(chatId: string) {
    const st = this.get(chatId);
    st.sinceMs = Date.now();
    st.nextMs = 0;
  }

  /** How many items of this chat have finished (title-bar button). */
  finishedCount(chatId: string): number {
    return this.items(chatId).filter((i) => !isLive(i)).length;
  }

  get finishedShown(): boolean {
    return this.showFinished;
  }

  /** Show or hide the finished items in the strip. */
  toggleFinished(active: ActChat | null) {
    this.showFinished = !this.showFinished;
    this.stripKey = "";
    this.update(active);
  }

  /** Something happened in the chat (hook event): look again soon. */
  poke(chatId: string) {
    const st = this.state.get(chatId);
    if (st) st.nextMs = Math.min(st.nextMs, Date.now() + 400);
  }

  items(chatId: string): ActItem[] {
    return this.state.get(chatId)?.items ?? [];
  }

  badge(chatId: string): ActBadge | null {
    const items = this.items(chatId);
    const text = countLabel(items);
    if (!text) return null;
    const live = items.some((i) => i.status === "running" && i.kind !== "tool");
    const title = items
      .filter((i) => isLive(i) && i.kind !== "tool")
      .map((i) => `${ICON[i.kind]} ${i.title}`)
      .join("\n");
    return { text, live, title };
  }

  private get(chatId: string): ChatState {
    let st = this.state.get(chatId);
    if (!st) {
      st = { items: [], sig: "", nextMs: 0, busy: false, sinceMs: null };
      this.state.set(chatId, st);
    }
    return st;
  }

  private tick() {
    const now = Date.now();
    // Live labels move every second without rebuilding anything.
    for (const el of document.querySelectorAll<HTMLElement>("[data-act-since]")) {
      const since = Number(el.dataset.actSince);
      const due = el.dataset.actDue ? Number(el.dataset.actDue) : 0;
      el.textContent = due ? (due > now ? `in ${elapsed(due - now)}` : "now") : elapsed(now - since);
    }
    if (document.hidden) return;
    // A failed item that has been shown for 90 s leaves the strip without waiting for another event.
    if (this.recentUntil && now > this.recentUntil) {
      this.recentUntil = 0;
      this.stripKey = "";
      this.a.changed();
    }
    const chats = this.a.chats();
    const ids = new Set(chats.map((c) => c.id));
    for (const id of [...this.state.keys()]) if (!ids.has(id)) this.state.delete(id);
    for (const c of chats) {
      const st = this.get(c.id);
      if (st.busy || now < st.nextMs) continue;
      void this.poll(c, st);
    }
  }

  private async poll(c: ActChat, st: ChatState) {
    st.busy = true;
    try {
      const items = await invoke<ActItem[]>("chat_activity", {
        project: c.project,
        sessionId: c.sessionId,
        alive: c.alive,
        sinceMs: st.sinceMs,
      });
      const sig = items.map((i) => `${i.id}|${i.status}|${i.detail}|${i.toolCount}|${i.hasOutput}`).join("\n");
      st.items = items;
      if (sig !== st.sig) {
        st.sig = sig;
        this.a.changed();
      }
    } catch {
      // No transcript yet, or the project was closed.
    } finally {
      st.busy = false;
      const live = st.items.some(isLive);
      const delay = !c.alive ? 30_000 : c.active ? 1500 : live ? 4000 : 10_000;
      st.nextMs = Date.now() + delay;
    }
  }

  // ------------------------------------------------------------ strip

  /** Rebuild the strip for the chat in view (null: no chat in view). */
  update(active: ActChat | null) {
    const strip = this.strip;
    if (this.open && active && this.open.chatId !== active.id) this.closeDrawer();
    const items = active ? this.items(active.id) : [];
    const now = Date.now();
    const live = items.filter(isLive);
    // Only failures stay for a while (they are evidence); finished work leaves at once.
    const recent = items.filter((i) => !isLive(i) && i.status === "failed" && (i.endedMs ?? 0) > now - RECENT_MS);
    const older = items.filter((i) => !isLive(i) && !recent.includes(i));
    const bg = live.filter((i) => i.kind !== "tool");
    this.recentUntil = recent.length ? Math.min(...recent.map((i) => (i.endedMs ?? 0) + RECENT_MS)) : 0;
    // Rebuild only when something visible changed (render() runs often).
    const key = [active?.id, this.state.get(active?.id ?? "")?.sig, recent.length, older.length, this.showFinished, this.open?.itemId].join("\u0000");
    if (key === this.stripKey) return;
    this.stripKey = key;
    if (!active || (!bg.length && !recent.length && !(this.showFinished && older.length))) {
      strip.hidden = true;
      strip.replaceChildren();
      return;
    }
    strip.hidden = false;
    // The strip is rebuilt while agents work: keep the row where the user scrolled it.
    const was = strip.querySelector<HTMLElement>(".act-chips")?.scrollLeft ?? 0;
    strip.replaceChildren();
    const head = strip.appendChild(h("div", "act-head"));
    if (bg.length) {
      head.appendChild(h("span", "act-dot live"));
      head.appendChild(h("span", "act-head-text", countLabel(items)));
      // Narrow windows show only the number.
      head.appendChild(h("span", "act-head-short", `${bg.length} running`));
      head.title = countLabel(items);
    } else {
      head.appendChild(h("span", "act-dot"));
      head.appendChild(h("span", "act-head-text", this.showFinished ? "Finished" : "Failed recently"));
    }
    const row = strip.appendChild(h("div", "act-chips"));
    for (const i of live) row.appendChild(this.chip(active, i, now));
    for (const i of recent) row.appendChild(this.chip(active, i, now));
    if (this.showFinished) for (const i of older) row.appendChild(this.chip(active, i, now));
    // One row that scrolls sideways (never stacks over the chat); the mouse wheel
    // scrolls it too, and a soft edge shows there is more.
    const edges = () => {
      const more = row.scrollWidth - row.clientWidth;
      row.classList.toggle("more-left", row.scrollLeft > 2);
      row.classList.toggle("more-right", more > 2 && row.scrollLeft < more - 2);
    };
    row.onscroll = edges;
    row.addEventListener(
      "wheel",
      (e) => {
        if (Math.abs(e.deltaY) <= Math.abs(e.deltaX) || row.scrollWidth <= row.clientWidth) return;
        e.preventDefault();
        row.scrollLeft += e.deltaY;
      },
      { passive: false },
    );
    requestAnimationFrame(() => {
      row.scrollLeft = was;
      edges();
    });
  }

  private chip(chat: ActChat, i: ActItem, now: number): HTMLElement {
    const el = h("div", `act-chip k-${i.kind} s-${i.status}${this.open?.itemId === i.id ? " open" : ""}`);
    const agentAtWork = i.kind === "agent" && i.status === "running";
    const ico = el.appendChild(agentAtWork ? claudeGlyph("act-ico st-agent") : h("span", "act-ico", ICON[i.kind]));
    if (isLive(i) && i.status === "running" && !agentAtWork) ico.classList.add("pulse");
    const text = el.appendChild(h("span", "act-text"));
    const top = text.appendChild(h("span", "act-title", i.kind === "tool" ? `${i.sub ?? "Tool"} · ${i.title}` : i.title));
    top.title = i.title;
    const sub = this.subline(i);
    if (sub) text.appendChild(h("span", "act-sub", sub));
    const right = el.appendChild(h("span", "act-time", timeLabel(i, now)));
    if (isLive(i)) {
      right.dataset.actSince = String(i.startedMs);
      if (i.status === "scheduled" && i.dueMs) right.dataset.actDue = String(i.dueMs);
    } else el.appendChild(h("span", `act-mark m-${i.status}`, MARK[i.status] ?? ""));
    el.title = [i.title, i.sub, statusWord(i), i.detail].filter(Boolean).join("\n");
    if (i.kind === "tool") el.title = `Claude is using ${i.sub ?? "a tool"} now\n${i.title}`;
    if (i.hasOutput || i.kind === "agent") {
      el.title += i.kind === "agent" ? "\n\nClick to see what this agent is doing" : "\n\nClick to see its output";
      clickable(el, `act:${i.id}`, () => this.openDrawer(chat, i.id));
    }
    else el.classList.add("static");
    return el;
  }

  private subline(i: ActItem): string {
    const parts: string[] = [];
    if (i.kind === "agent") {
      parts.push(i.sub ?? "agent");
      if (i.toolCount) parts.push(`${i.toolCount} step${i.toolCount === 1 ? "" : "s"}`);
      if (!i.background && isLive(i)) parts.push("foreground");
    }
    if (!isLive(i)) parts.push(statusWord(i));
    else if (i.detail) parts.push(i.detail);
    else if (i.kind === "shell" && i.sub && i.sub !== i.title) parts.push(i.sub);
    if (i.kind === "tool") return "";
    return parts.join(" · ");
  }

  // ------------------------------------------------------------ drawer

  private openDrawer(chat: ActChat, itemId: string) {
    if (!chat.active) this.a.open(chat.id);
    this.open = { chatId: chat.id, itemId };
    this.drawer.hidden = false;
    this.drawer.classList.remove("in");
    requestAnimationFrame(() => this.drawer.classList.add("in"));
    this.drawer.replaceChildren();
    this.renderDrawer(true);
    this.update({ ...chat, active: true });
  }

  closeDrawer() {
    if (!this.open) return;
    const id = this.open.chatId;
    this.open = null;
    window.clearTimeout(this.outTimer);
    this.drawer.hidden = true;
    this.drawer.replaceChildren();
    const chat = this.a.chats().find((c) => c.id === id && c.active);
    this.update(chat ?? null);
  }

  private async renderDrawer(first: boolean) {
    const o = this.open;
    if (!o) return;
    const chat = this.a.chats().find((c) => c.id === o.chatId);
    const item = this.items(o.chatId).find((i) => i.id === o.itemId);
    if (!chat || !item) return this.closeDrawer();
    const seq = ++this.outSeq;
    let out: Output;
    try {
      out = await invoke<Output>("activity_output", { project: chat.project, sessionId: chat.sessionId, itemId: item.id, maxBytes: 96 * 1024 });
    } catch (e) {
      out = { kind: "none", reason: String(e) };
    }
    if (seq !== this.outSeq || this.open !== o) return;
    const outKey = [item.id, item.status, item.detail, JSON.stringify(out).length, "mtimeMs" in out ? out.mtimeMs : 0].join("|");
    const same = !first && outKey === this.outKey;
    this.outKey = outKey;
    const d = this.drawer;
    const schedule = () => {
      window.clearTimeout(this.outTimer);
      if (isLive(item)) this.outTimer = window.setTimeout(() => void this.renderDrawer(false), document.hidden ? 5000 : 1000);
    };
    // Nothing new: keep the page as it is (selection, scroll).
    if (same) return schedule();
    const body0 = d.querySelector<HTMLElement>(".act-body");
    const stick = !body0 || body0.scrollTop + body0.clientHeight >= body0.scrollHeight - 40;
    const prevScroll = body0?.scrollTop ?? 0;
    d.replaceChildren();

    const head = d.appendChild(h("div", "act-dhead"));
    head.appendChild(h("span", `act-ico big k-${item.kind}${item.status === "running" ? " pulse" : ""}`, ICON[item.kind]));
    const ht = head.appendChild(h("div", "act-dtitles"));
    ht.appendChild(h("div", "act-dtitle", item.title));
    const meta = ht.appendChild(h("div", "act-dmeta"));
    meta.appendChild(h("span", `act-pill s-${item.status}`, statusWord(item)));
    const t = meta.appendChild(h("span", "act-dtime", timeLabel(item, Date.now())));
    if (isLive(item)) t.dataset.actSince = String(item.startedMs);
    if (item.kind === "agent") meta.appendChild(h("span", "act-dkind", [item.sub, item.background ? "background" : "foreground"].filter(Boolean).join(" · ")));
    else meta.appendChild(h("span", "act-dkind", NOUN[item.kind][0]));
    const close = head.appendChild(h("button", "act-close", "×"));
    close.title = "Close (Esc)";
    close.setAttribute("aria-label", "Close");
    close.onclick = () => this.closeDrawer();

    if (item.kind === "shell" && item.sub) {
      const cmd = d.appendChild(h("div", "act-cmd"));
      cmd.appendChild(h("span", "act-prompt", "$"));
      cmd.appendChild(h("span", undefined, item.sub));
    }
    if (item.detail && !isLive(item)) d.appendChild(h("div", "act-note", item.detail));

    const body = d.appendChild(h("div", "act-body"));
    if (out.kind === "text") {
      const pre = body.appendChild(h("pre", "act-out", out.text || "(no output yet)"));
      if (!out.text) pre.classList.add("empty");
      if (out.truncated) body.prepend(h("div", "act-trunc", `Showing the last part · ${(out.size / 1024).toFixed(0)} KB in total`));
    } else if (out.kind === "steps") {
      if (!out.steps.length) body.appendChild(h("div", "act-empty", "No steps yet."));
      const list = body.appendChild(h("ol", "act-steps"));
      for (const s of out.steps) {
        const li = list.appendChild(h("li", `act-step st-${s.kind}`));
        if (s.name) li.appendChild(h("span", "act-step-name", s.name));
        else if (s.kind === "error") li.appendChild(h("span", "act-step-name err", "error"));
        li.appendChild(h("span", "act-step-text", s.text));
      }
    } else body.appendChild(h("div", "act-empty", out.reason));

    const foot = d.appendChild(h("div", "act-foot"));
    foot.appendChild(h("span", "act-foot-note", isLive(item) ? "Live · read-only" : "Finished · read-only"));
    if (out.kind === "text" && out.text) {
      const copy = foot.appendChild(h("button", "btn", "Copy"));
      const text = out.text;
      copy.onclick = () => {
        void navigator.clipboard.writeText(text).then(() => {
          copy.textContent = "Copied";
          window.setTimeout(() => (copy.textContent = "Copy"), 1200);
        });
      };
    }
    requestAnimationFrame(() => {
      body.scrollTop = first || stick ? body.scrollHeight : prevScroll;
    });
    if (first) close.focus();
    schedule();
  }
}
