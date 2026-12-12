// Read-only live view of a Claude Code session running in another terminal.
// Rust tails the transcript (.jsonl) and streams view items over a Channel.
import { invoke, Channel } from "@tauri-apps/api/core";

export type ViewItem =
  | { kind: "user"; text: string }
  | { kind: "assistant"; text: string }
  | { kind: "toolUse"; id: string; name: string; summary: string }
  | { kind: "toolResult"; toolUseId: string; text: string; isError: boolean }
  | { kind: "notice"; text: string };

interface LiveUpdate {
  reset: boolean;
  omitted: boolean;
  items: ViewItem[];
}

const MAX_NODES = 3000;

// ------------------------------------------------------------------ markdown
// Minimal, safe Markdown: everything is HTML-escaped first, then a few
// constructs (code fences, inline code, bold, italics, headings, lists) are added.
export function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
}

function inline(s: string): string {
  // **`code`** → `code` (bold around inline code adds nothing).
  s = s.replace(/\*\*(`[^`\n]+`)\*\*/g, "$1");
  const parts = s.split(/(`[^`\n]+`)/g);
  return parts
    .map((p) => {
      if (p.length > 2 && p.startsWith("`") && p.endsWith("`")) return `<code>${escapeHtml(p.slice(1, -1))}</code>`;
      return escapeHtml(p)
        .replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>")
        .replace(/(^|[\s(])\*([^*\n]+)\*(?=[\s).,:;!?]|$)/g, "$1<em>$2</em>");
    })
    .join("");
}

export function renderMarkdown(src: string): string {
  const out: string[] = [];
  const lines = src.split("\n");
  let i = 0;
  let list: "ul" | "ol" | null = null;
  let para: string[] = [];
  const flushPara = () => {
    if (para.length) out.push(`<p>${para.map(inline).join("<br>")}</p>`);
    para = [];
  };
  const closeList = () => {
    if (list) out.push(`</${list}>`);
    list = null;
  };
  while (i < lines.length) {
    const line = lines[i];
    const fence = line.match(/^\s*(```|~~~)\s*([\w+-]*)\s*$/);
    if (fence) {
      flushPara();
      closeList();
      const body: string[] = [];
      i++;
      while (i < lines.length && !lines[i].trim().startsWith(fence[1])) body.push(lines[i++]);
      i++; // closing fence
      out.push(`<pre class="md-code"><code>${escapeHtml(body.join("\n"))}</code></pre>`);
      continue;
    }
    const h = line.match(/^(#{1,6})\s+(.*)$/);
    const ul = line.match(/^\s*[-*+]\s+(.*)$/);
    const ol = line.match(/^\s*\d+[.)]\s+(.*)$/);
    if (h) {
      flushPara();
      closeList();
      const lvl = Math.min(h[1].length + 2, 6);
      out.push(`<h${lvl}>${inline(h[2])}</h${lvl}>`);
    } else if (ul || ol) {
      flushPara();
      const kind = ul ? "ul" : "ol";
      if (list !== kind) {
        closeList();
        out.push(`<${kind}>`);
        list = kind;
      }
      out.push(`<li>${inline((ul ?? ol)![1])}</li>`);
    } else if (!line.trim()) {
      flushPara();
      closeList();
    } else {
      closeList();
      para.push(line);
    }
    i++;
  }
  flushPara();
  closeList();
  return out.join("");
}

// ------------------------------------------------------------------ view
function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

export class LiveView {
  readonly root: HTMLElement;
  private bannerText: HTMLElement;
  private bannerBtn: HTMLButtonElement;
  private scroller: HTMLElement;
  private list: HTMLElement;
  private jump: HTMLButtonElement;
  private tools = new Map<string, HTMLDetailsElement>();
  private viewId: string | null = null;
  private seq = 0;
  sessionId: string | null = null;
  onAction: () => void = () => {};

  constructor(root: HTMLElement) {
    this.root = root;
    const banner = root.appendChild(el("div", "live-banner"));
    this.bannerText = banner.appendChild(el("span", "grow"));
    this.bannerBtn = banner.appendChild(el("button", "btn primary"));
    this.bannerBtn.onclick = () => this.onAction();
    this.scroller = root.appendChild(el("div", "live-scroll"));
    this.scroller.tabIndex = -1;
    this.list = this.scroller.appendChild(el("div", "live-list"));
    this.jump = root.appendChild(el("button", "btn live-jump", "↓ Jump to latest"));
    this.jump.hidden = true;
    this.jump.onclick = () => this.scrollToEnd();
    this.scroller.addEventListener("scroll", () => {
      if (this.atBottom()) this.jump.hidden = true;
    });
  }

  setBanner(text: string, action: string) {
    this.bannerText.textContent = text;
    this.bannerBtn.textContent = action;
  }

  async open(project: string, sessionId: string): Promise<void> {
    if (this.sessionId === sessionId && this.viewId) return;
    this.close();
    this.sessionId = sessionId;
    const viewId = `lv-${++this.seq}-${sessionId}`;
    this.viewId = viewId;
    this.list.replaceChildren(el("div", "live-notice", "Loading transcript…"));
    const ch = new Channel<LiveUpdate>();
    ch.onmessage = (u) => {
      if (this.viewId === viewId) this.apply(u);
    };
    try {
      await invoke("live_open", { viewId, project, sessionId, onUpdate: ch });
    } catch (e) {
      if (this.viewId === viewId) this.list.replaceChildren(el("div", "live-notice error", String(e)));
    }
  }

  close() {
    if (this.viewId) void invoke("live_close", { viewId: this.viewId }).catch(() => {});
    this.viewId = null;
    this.sessionId = null;
    this.tools.clear();
    this.jump.hidden = true;
  }

  show() {
    this.root.hidden = false;
  }

  hide() {
    this.root.hidden = true;
  }

  focus() {
    this.scroller.focus({ preventScroll: true });
  }

  selectAll() {
    window.getSelection()?.selectAllChildren(this.list);
  }

  private atBottom() {
    const s = this.scroller;
    return s.scrollHeight - s.scrollTop - s.clientHeight < 40;
  }

  private scrollToEnd() {
    this.scroller.scrollTop = this.scroller.scrollHeight;
    this.jump.hidden = true;
  }

  private apply(u: LiveUpdate) {
    const stick = u.reset || this.atBottom();
    if (u.reset) {
      this.list.replaceChildren();
      this.tools.clear();
      if (u.omitted) this.list.appendChild(el("div", "live-notice", "Earlier messages not shown"));
      if (!u.items.length) this.list.appendChild(el("div", "live-notice", "No messages yet"));
    }
    if (u.omitted && !u.reset) this.list.appendChild(el("div", "live-notice", "Some output was skipped (too large)"));
    for (const it of u.items) this.add(it);
    while (this.list.childElementCount > MAX_NODES) this.list.firstElementChild?.remove();
    if (stick) this.scrollToEnd();
    else if (u.items.length) this.jump.hidden = false;
  }

  private add(it: ViewItem) {
    switch (it.kind) {
      case "user": {
        const d = this.list.appendChild(el("div", "live-user"));
        d.appendChild(el("span", "live-prompt", "›"));
        d.appendChild(el("div", "live-user-text", it.text));
        break;
      }
      case "assistant": {
        const d = this.list.appendChild(el("div", "live-assistant md"));
        d.innerHTML = renderMarkdown(it.text); // safe: renderMarkdown escapes all input
        break;
      }
      case "toolUse": {
        const det = this.list.appendChild(el("details", "live-tool pending"));
        const sum = det.appendChild(el("summary"));
        sum.appendChild(el("span", "live-tool-name", it.name));
        sum.appendChild(el("span", "live-tool-sum", it.summary));
        if (it.id) this.tools.set(it.id, det);
        break;
      }
      case "toolResult": {
        const det = this.tools.get(it.toolUseId);
        if (!det) break;
        det.classList.remove("pending");
        if (it.isError) det.classList.add("error");
        det.appendChild(el("pre", "live-result", it.text || "(no output)"));
        break;
      }
      case "notice":
        this.list.appendChild(el("div", "live-notice", it.text));
        break;
    }
  }
}
