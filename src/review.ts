// Review panel: what a chat is doing and what it changed. Diffs are read-only;
// clicking a line adds a review comment that can be sent back to the chat.
import { clickable, h, keepFocus, quoted, remembered } from "./dom";
import { invoke } from "@tauri-apps/api/core";
import { renderMarkdown } from "./liveview";
import { relTime } from "./sidebar";
import { proofCard, PROVE_REQUEST, type Proof } from "./trust";
import { openUnsaid, unsaidCard, whyRequest, type Unsaid } from "./unsaid";
import { queueCard, type QueueActions, type QueueView } from "./queue";
import { highlightLine, langFor, parseDiff, type DiffLine } from "./diff";

export interface FileTouch {
  path: string;
  rel: string | null;
  edits: number;
  created: boolean;
  lastMs?: number | null;
}

export interface ChatSummary {
  goal: string | null;
  lastPrompt: string | null;
  currentStep: string | null;
  lastAssistant: string | null;
  asksQuestion: boolean;
  /** The last turn was cut short. */
  stopped: "interrupted" | "error" | null;
  prompts: number;
  toolCalls: number;
  files: FileTouch[];
  proof: Proof;
  unsaid: Unsaid[];
  startedMs: number | null;
  updatedMs: number | null;
}

export interface FileDiff {
  rel: string;
  status: string;
  diff: string;
  additions: number;
  deletions: number;
  binary: boolean;
  source: string;
}

export interface Changes {
  git: boolean;
  files: FileDiff[];
}

export interface ReviewTarget {
  /** Chat id (Deck chat) or "ext:<session>" (external, read-only). */
  key: string;
  project: string;
  sessionId: string;
  name: string;
  /** Deck chats can receive comments and hand-offs. */
  canSend: boolean;
  /** Other Deck chats of the project (hand-off targets). */
  others: { id: string; name: string }[];
}

export interface ReviewActions {
  /** Resolves to false if the text was not sent. */
  send(chatKey: string, text: string): Promise<boolean>;
  close(): void;
  dismissed: Set<string>;
  dismiss(ids: string[]): void;
  /** Names of other chats that changed code after this time. */
  changedSince(chatKey: string, ms: number): string[];
  /** The chat's task queue; null for read-only sessions. */
  queue(chatKey: string): { view: QueueView; actions: QueueActions } | null;
}

interface Comment {
  file: string;
  /** Index of the diff line it is attached to (display only). */
  idx: number;
  line?: number;
  code: string;
  text: string;
}

export function composeReview(comments: Comment[]): string {
  const lines = ["Review comments on your changes (from Claude Deck):", ""];
  comments.forEach((c, i) => {
    const where = `${quoted(c.file)}${c.line ? ` line ${c.line}` : ""}`;
    const code = c.code.trim().slice(0, 160);
    lines.push(`${i + 1}. ${where}${code ? ` — \`${code.replace(/`/g, "'")}\`` : ""}`);
    for (const t of c.text.trim().split("\n")) lines.push(`   ${t}`);
  });
  lines.push("", "Please address these.");
  return lines.join("\n");
}

export function composeHandoff(from: string, s: ChatSummary): string {
  const parts = [`Context hand-off from the chat “${from}” (via Claude Deck):`, ""];
  if (s.goal) parts.push(`Its task: ${s.goal}`, "");
  const files = s.files.map((f) => f.rel ?? f.path);
  if (files.length) parts.push(`Files it changed: ${files.slice(0, 30).map(quoted).join(", ")}`, "");
  if (s.lastAssistant) parts.push("Its latest report:", s.lastAssistant.slice(0, 4000), "");
  parts.push("Take this into account for your work. Reply briefly that you have it.");
  return parts.join("\n");
}

export class ReviewPanel {
  private target: ReviewTarget | null = null;
  private summary: ChatSummary | null = null;
  private changes: Changes | null = null;
  private error = "";
  private loading = false;
  private expanded = new Set<string>();
  private comments = new Map<string, Comment[]>();
  private editing: { file: string; idx: number } | null = null;
  private openReports = new Set<string>();
  private handoffTo = new Map<string, string>();
  private queueDrafts = new Map<string, { text: string }>();
  private seq = 0;

  constructor(
    private root: HTMLElement,
    private a: ReviewActions,
  ) {}

  get key() {
    return this.target?.key ?? null;
  }

  summaryFor() {
    return this.summary;
  }

  async show(t: ReviewTarget) {
    const same = this.target?.key === t.key;
    this.target = t;
    if (!same) {
      this.summary = null;
      this.changes = null;
      this.expanded.clear();
      this.editing = null;
    }
    this.root.hidden = false;
    await this.refresh();
  }

  hide() {
    this.root.hidden = true;
    this.target = null;
  }

  /** Redraw with current data; only the queue while a comment is being written. */
  redraw() {
    if (!this.target) return;
    if (!this.editing) return this.render();
    const old = this.root.querySelector(".queue");
    const card = this.queueSection(this.target);
    if (old && card) old.replaceWith(card);
  }

  /** Re-read summary + diffs (debounce at the caller). */
  async refresh() {
    const t = this.target;
    if (!t) return;
    const seq = ++this.seq;
    this.loading = true;
    if (!this.summary) this.render();
    try {
      const [summary, changes] = await Promise.all([
        invoke<ChatSummary>("chat_summary", { project: t.project, sessionId: t.sessionId }),
        invoke<Changes>("chat_changes", { project: t.project, sessionId: t.sessionId }),
      ]);
      if (seq !== this.seq || this.target?.key !== t.key) return;
      const first = !this.changes;
      this.summary = summary;
      this.changes = changes;
      this.error = "";
      if (first && changes.files.length <= 3) for (const f of changes.files) this.expanded.add(f.rel);
    } catch (e) {
      if (seq !== this.seq) return;
      this.error = String(e);
    }
    this.loading = false;
    if (!this.editing) this.render();
  }

  private render() {
    keepFocus(this.root, () => this.draw());
  }

  private draw() {
    const t = this.target;
    const r = this.root;
    const scrollTop = r.querySelector(".rv-scroll")?.scrollTop ?? 0;
    const typing = r.contains(document.activeElement) && !!(document.activeElement as HTMLElement).dataset.queue;
    r.replaceChildren();
    if (!t) return;
    const head = r.appendChild(h("div", "rv-head"));
    head.appendChild(h("span", "grow", "Review"));
    const re = head.appendChild(h("button", "icon", "↻"));
    re.title = "Refresh";
    re.onclick = () => void this.refresh();
    const x = head.appendChild(h("button", "icon", "×"));
    x.title = "Close review (⌘E)";
    x.onclick = () => this.a.close();

    const scroll = r.appendChild(h("div", "rv-scroll"));
    if (this.error) scroll.appendChild(h("p", "error pad", this.error));
    const s = this.summary;
    const queue = this.queueSection(t);
    if (typing) {
      requestAnimationFrame(() => {
        const ta = r.querySelector<HTMLTextAreaElement>("[data-queue]");
        ta?.focus();
        ta?.setSelectionRange(ta.value.length, ta.value.length);
      });
    }
    if (!s) {
      if (queue) scroll.appendChild(queue);
      scroll.appendChild(h("p", "rv-dim pad", this.loading ? "Reading the conversation…" : "No conversation yet."));
      return;
    }
    scroll.appendChild(this.summaryCard(t, s));
    const unsaid = openUnsaid(s.unsaid, s.updatedMs, this.a.dismissed);
    const unsaidEl = unsaidCard(
      unsaid,
      "rv-card",
      t.canSend ? (shown) => this.a.send(t.key, whyRequest(shown)) : null,
      (ids) => this.a.dismiss(ids),
    );
    if (unsaidEl) scroll.appendChild(unsaidEl);
    const tested = s.proof.checks.find((c) => c.kind === "test")?.tsMs;
    const others = s.proof.verdict === "passed" && tested ? this.a.changedSince(t.key, tested) : [];
    const proof = proofCard(s.proof, others, t.canSend ? () => void this.a.send(t.key, PROVE_REQUEST) : null);
    if (proof) scroll.appendChild(proof);
    if (queue) scroll.appendChild(queue);
    scroll.appendChild(this.changesList(t));
    requestAnimationFrame(() => (scroll.scrollTop = scrollTop));

    const list = this.comments.get(t.key) ?? [];
    if (list.length && t.canSend) {
      const foot = r.appendChild(h("div", "rv-foot"));
      foot.appendChild(h("span", "grow", `${list.length} comment${list.length === 1 ? "" : "s"}`));
      const clear = foot.appendChild(h("button", "btn", "Discard"));
      clear.onclick = () => {
        this.comments.delete(t.key);
        this.render();
      };
      const send = foot.appendChild(h("button", "btn primary", "Send to chat"));
      send.onclick = async () => {
        send.disabled = true;
        if (await this.a.send(t.key, composeReview(list))) this.comments.delete(t.key);
        this.render();
      };
    }
  }

  private queueSection(t: ReviewTarget): HTMLElement | null {
    const q = this.a.queue(t.key);
    if (!q) return null;
    let draft = this.queueDrafts.get(t.key);
    if (!draft) this.queueDrafts.set(t.key, (draft = { text: "" }));
    return queueCard(q.view, draft, q.actions);
  }

  private summaryCard(t: ReviewTarget, s: ChatSummary): HTMLElement {
    const card = h("div", "rv-card");
    card.appendChild(h("div", "rv-label", "TASK"));
    card.appendChild(h("div", "rv-goal", s.goal ?? "—"));
    if (s.lastPrompt && s.lastPrompt !== s.goal) {
      card.appendChild(h("div", "rv-label", "LATEST ASK"));
      card.appendChild(h("div", "rv-text", s.lastPrompt));
    }
    if (s.currentStep) {
      card.appendChild(h("div", "rv-label", "NOW"));
      card.appendChild(h("div", "rv-text", s.currentStep));
    }
    const stats = card.appendChild(h("div", "rv-stats"));
    const add = (v: string) => stats.appendChild(h("span", undefined, v));
    add(`${s.prompts} prompt${s.prompts === 1 ? "" : "s"}`);
    add(`${s.toolCalls} tool call${s.toolCalls === 1 ? "" : "s"}`);
    add(`${s.files.length} file${s.files.length === 1 ? "" : "s"} touched`);
    if (s.updatedMs) add(`active ${relTime(s.updatedMs)}${relTime(s.updatedMs) === "now" ? "" : " ago"}`);

    if (s.lastAssistant) {
      const det = card.appendChild(h("details", "rv-report"));
      remembered(det, this.openReports, t.key);
      det.appendChild(h("summary", undefined, "Latest report"));
      const body = det.appendChild(h("div", "md"));
      body.innerHTML = renderMarkdown(s.lastAssistant); // escaped by renderMarkdown
    }
    if (t.others.length && (s.lastAssistant || s.files.length)) {
      const row = card.appendChild(h("div", "rv-handoff"));
      const sel = row.appendChild(h("select"));
      sel.appendChild(h("option", undefined, "Hand off to chat…")).value = "";
      for (const o of t.others) sel.appendChild(h("option", undefined, o.name)).value = o.id;
      sel.dataset.key = "handoff";
      sel.value = t.others.some((o) => o.id === this.handoffTo.get(t.key)) ? this.handoffTo.get(t.key)! : "";
      sel.onchange = () => this.handoffTo.set(t.key, sel.value);
      const go = row.appendChild(h("button", "btn", "Send context"));
      go.title = "Paste this chat's task, changed files and latest report into another chat";
      go.onclick = () => {
        if (!sel.value) return;
        void this.a.send(sel.value, composeHandoff(t.name, s));
        sel.value = "";
        this.handoffTo.delete(t.key);
      };
    }
    return card;
  }

  private changesList(t: ReviewTarget): HTMLElement {
    const box = h("div", "rv-changes");
    const c = this.changes;
    const files = c?.files ?? [];
    const head = box.appendChild(h("div", "rv-label pad"));
    const adds = files.reduce((n, f) => n + f.additions, 0);
    const dels = files.reduce((n, f) => n + f.deletions, 0);
    head.textContent = `CHANGES · ${files.length} file${files.length === 1 ? "" : "s"}`;
    if (files.length) {
      head.appendChild(h("span", "add", ` +${adds}`));
      head.appendChild(h("span", "del", ` −${dels}`));
    }
    if (c && !c.git && files.length) box.appendChild(h("p", "rv-dim pad", "Not a git repository — showing the edits recorded in the conversation."));
    if (!files.length) box.appendChild(h("p", "rv-dim pad", "This chat hasn't changed any files."));
    for (const f of files) box.appendChild(this.fileBlock(t, f));
    return box;
  }

  private fileBlock(t: ReviewTarget, f: FileDiff): HTMLElement {
    const wrap = h("div", "rv-file");
    const row = wrap.appendChild(h("div", "rv-file-head"));
    const open = this.expanded.has(f.rel);
    row.appendChild(h("span", "chev", open ? "▾" : "▸"));
    const name = row.appendChild(h("span", "path"));
    const slash = f.rel.lastIndexOf("/");
    if (slash >= 0) name.appendChild(h("span", "dir", f.rel.slice(0, slash + 1)));
    name.appendChild(h("span", "base", f.rel.slice(slash + 1)));
    if (f.status !== "modified") row.appendChild(h("span", `badge ${f.status}`, f.status));
    row.appendChild(h("span", "add", `+${f.additions}`));
    row.appendChild(h("span", "del", `−${f.deletions}`));
    row.setAttribute("aria-expanded", String(open));
    clickable(row, `f:${f.rel}`, () => {
      if (open) this.expanded.delete(f.rel);
      else this.expanded.add(f.rel);
      this.render();
    });
    if (!open) return wrap;
    if (f.binary) {
      wrap.appendChild(h("p", "rv-dim pad", "Binary file"));
      return wrap;
    }
    if (!f.diff) {
      wrap.appendChild(h("p", "rv-dim pad", f.status === "unchanged" ? "No uncommitted changes (already committed or reverted)." : f.status === "outside" ? "Outside the project folder." : "No diff."));
      return wrap;
    }
    const lang = langFor(f.rel);
    const table = wrap.appendChild(h("div", "rv-diff"));
    const lines = parseDiff(f.diff);
    const comments = (this.comments.get(t.key) ?? []).filter((c) => c.file === f.rel);
    lines.forEach((l, idx) => {
      table.appendChild(this.diffRow(t, f.rel, l, idx, lang));
      for (const c of comments.filter((c) => c.idx === idx)) {
        const cm = table.appendChild(h("div", "rv-comment"));
        cm.appendChild(h("span", "grow", c.text));
        const del = cm.appendChild(h("button", "icon", "×"));
        del.title = "Remove comment";
        del.onclick = () => {
          const all = this.comments.get(t.key) ?? [];
          this.comments.set(t.key, all.filter((x) => x !== c));
          this.render();
        };
      }
      if (this.editing && this.editing.file === f.rel && this.editing.idx === idx) table.appendChild(this.commentBox(t, f.rel, l, idx));
    });
    return wrap;
  }

  private diffRow(t: ReviewTarget, file: string, l: DiffLine, idx: number, lang: string | null): HTMLElement {
    const row = h("div", `dl ${l.kind}`);
    const no = l.kind === "del" ? l.oldNo : l.newNo;
    row.appendChild(h("span", "no", no === undefined || l.kind === "hunk" || l.kind === "meta" ? "" : String(no)));
    row.appendChild(h("span", "sign", l.kind === "add" ? "+" : l.kind === "del" ? "−" : ""));
    const code = row.appendChild(h("span", "code"));
    const hl = l.kind === "hunk" || l.kind === "meta" ? null : highlightLine(l.text, lang);
    if (hl !== null) code.innerHTML = hl; // escaped by highlight.js
    else code.textContent = l.text;
    if (t.canSend && (l.kind === "add" || l.kind === "ctx" || l.kind === "del")) {
      row.classList.add("commentable");
      row.title = "Click to comment on this line";
      row.onclick = () => {
        if (window.getSelection()?.toString()) return;
        const open = this.root.querySelector<HTMLTextAreaElement>(".rv-comment-edit textarea");
        if (open?.value.trim()) return open.focus(); // don't lose an unfinished comment
        this.editing = { file, idx };
        this.render();
      };
    }
    return row;
  }

  private commentBox(t: ReviewTarget, file: string, l: DiffLine, idx: number): HTMLElement {
    const box = h("div", "rv-comment-edit");
    const ta = box.appendChild(h("textarea"));
    ta.placeholder = "Comment for Claude — Enter to add, Shift+Enter for a new line, Esc to cancel";
    ta.rows = 2;
    const finish = (save: boolean) => {
      const text = ta.value.trim();
      if (save && text) {
        const list = this.comments.get(t.key) ?? [];
        const c: Comment = { file, line: l.kind === "del" ? undefined : l.newNo, code: l.text, text, idx };
        list.push(c);
        this.comments.set(t.key, list);
      }
      this.editing = null;
      this.render();
    };
    ta.onkeydown = (e) => {
      e.stopPropagation();
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        finish(true);
      } else if (e.key === "Escape") {
        e.preventDefault();
        finish(false);
      }
    };
    const row = box.appendChild(h("div", "row"));
    const cancel = row.appendChild(h("button", "btn", "Cancel"));
    cancel.onclick = () => finish(false);
    const ok = row.appendChild(h("button", "btn primary", "Add comment"));
    ok.onclick = () => finish(true);
    requestAnimationFrame(() => ta.focus());
    return box;
  }
}
