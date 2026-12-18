// Voice input: a floating panel that shows what you say while you say it.
// Nothing is ever sent by itself: the text goes into Claude's prompt, unsent.
import "./voice.css";
import { Channel, invoke } from "@tauri-apps/api/core";
import { h } from "./dom";
import { icon } from "./icons";
import { Wave } from "./wave";

export interface VoiceTarget {
  id: string;
  name: string;
  project: string;
}

export interface VoiceHost {
  /** Put text into the chat's prompt without sending it. Returns a problem, or null. */
  insert(chatId: string, text: string): Promise<string | null>;
  /** The panel closed: give the keyboard back to the chat. */
  closed(): void;
  changed(): void;
}

type Event =
  | { type: "ready" | "asking" | "quiet" | "installed" }
  | { type: "level" | "download"; v: number }
  | { type: "text"; final: string; partial: string }
  | { type: "done"; text: string; reason: string }
  | { type: "error"; code: string };

/** starting → listening → finishing → (inserted, or edit). `stuck` = needs the user. */
type Phase = "starting" | "asking" | "listening" | "finishing" | "edit" | "download" | "stuck";

const PROBLEMS: Record<string, string> = {
  denied: "macOS is not letting Claude Deck Voice use the microphone. Turn it on in System Settings, then try again.",
  microphone: "No working microphone was found. Connect one, or choose it in System Settings → Sound → Input.",
  unsupported: "This Mac doesn't have Apple's offline speech engine.",
  download: "The language file could not be downloaded. Check your internet connection and try again.",
  needs_download: "Apple's English speech file is needed once. After that, voice works offline.",
};
const FAILED = "Voice input stopped unexpectedly. Please try again.";

export class VoiceInput {
  private el: HTMLElement | null = null;
  private target: VoiceTarget | null = null;
  private phase: Phase = "starting";
  /** Events of an earlier recording are ignored. */
  private run = 0;
  private wave: Wave | null = null;
  private insertWhenDone = false;
  private heard = "";
  private startedMs = 0;
  private clock = 0;

  private status!: HTMLElement;
  private time!: HTMLElement;
  private text!: HTMLElement;
  private box!: HTMLTextAreaElement;
  private foot!: HTMLElement;

  constructor(private parent: HTMLElement, private host: VoiceHost) {}

  get open() {
    return !!this.el;
  }

  /** The keyboard is in the panel, not in the terminal. */
  get focused() {
    return !!this.el?.contains(document.activeElement);
  }

  /** The shortcut and the mic button: start, or finish and insert. */
  toggle(target: VoiceTarget) {
    if (!this.el) this.start(target);
    else this.primary();
  }

  private start(target: VoiceTarget) {
    this.target = target;
    this.build();
    this.listen();
    this.host.changed();
  }

  private listen() {
    this.heard = "";
    this.insertWhenDone = false;
    this.startedMs = 0;
    this.text.replaceChildren();
    this.setPhase("starting");
    this.call("voice_start", { project: this.target!.project });
  }

  private call(cmd: "voice_start" | "voice_install", args: Record<string, unknown>) {
    // Grows across page reloads too: the backend refuses runs that were cancelled.
    const run = (this.run = Math.max(this.run + 1, Date.now()));
    const events = new Channel<Event>();
    events.onmessage = (e) => {
      if (run === this.run && this.el) this.on(e);
    };
    invoke(cmd, { ...args, run, events }).catch((e) => {
      if (run === this.run && this.el) this.problem(String(e));
    });
  }

  private on(e: Event) {
    switch (e.type) {
      case "asking":
        return this.setPhase("asking");
      case "ready":
        this.startedMs = Date.now();
        // Finished before the microphone was even ready.
        if (this.phase !== "finishing") this.setPhase("listening");
        else void invoke("voice_stop");
        return;
      case "level":
        return this.wave?.level(e.v);
      case "quiet":
        if (this.phase === "listening") this.status.textContent = "I can't hear anything. Is your microphone on?";
        return;
      case "text":
        return this.show(e.final, e.partial);
      case "download":
        this.status.textContent = `Downloading… ${Math.round(e.v * 100)}%`;
        return this.wave?.level(0.15 + e.v * 0.5);
      case "installed":
        return this.listen();
      case "done":
        return this.done(e.text.trim(), e.reason);
      case "error":
        if (e.code === "needs_download") return this.setPhase("download");
        return this.problem(PROBLEMS[e.code] ?? FAILED, e.code);
    }
  }

  private done(text: string, reason: string) {
    this.heard = text;
    if (text && this.insertWhenDone) return void this.insert(text);
    if (!text) return this.problem("I didn't hear any words.");
    this.edit(text);
    if (reason === "silence") this.status.textContent = "Stopped after a minute of silence";
    if (reason === "limit") this.status.textContent = "Stopped after 10 minutes";
  }

  /** Show the words: settled ones solid, the ones still being heard dimmed. */
  private show(final: string, partial: string) {
    this.heard = (final + partial).trim();
    if (this.phase === "listening") this.status.textContent = "Listening";
    const words = (final + partial).split(/\s+/).filter(Boolean);
    const solid = final.split(/\s+/).filter(Boolean).length;
    words.forEach((w, i) => {
      let s = this.text.children[i] as HTMLElement | undefined;
      if (!s) s = this.text.appendChild(h("span", "vo-word"));
      // Only touch what changed, so a word fades in once.
      if (s.textContent !== `${w} `) s.textContent = `${w} `;
      s.classList.toggle("soft", i >= solid);
    });
    while (this.text.children.length > words.length) this.text.lastChild!.remove();
    this.text.scrollTop = this.text.scrollHeight;
  }

  private edit(text: string) {
    this.box.value = text;
    this.setPhase("edit");
    this.box.focus();
    this.box.setSelectionRange(text.length, text.length);
  }

  /** Enter, the shortcut or the main button. */
  private primary() {
    switch (this.phase) {
      case "starting":
      case "listening":
        return this.finish(true);
      case "edit":
        return void this.insert(this.box.value);
      case "download":
        this.setPhase("starting");
        this.status.textContent = "Downloading…";
        return this.call("voice_install", {});
      case "stuck":
        return this.listen();
    }
  }

  private finish(insert: boolean) {
    this.insertWhenDone = insert;
    this.setPhase("finishing");
    void invoke("voice_stop");
    // Never leave the user waiting: keep what was heard so far.
    const run = this.run;
    window.setTimeout(() => {
      if (run !== this.run || this.phase !== "finishing") return;
      this.cancel();
      this.done(this.heard, "stop");
    }, 6000);
  }

  private async insert(raw: string) {
    const text = raw.replace(/\s+/g, " ").trim();
    if (!text || !this.target) return this.close();
    const run = this.run;
    const problem = await this.host.insert(this.target.id, text);
    if (run !== this.run || !this.el) return;
    if (!problem) return this.close();
    // Keep the words: the user can try again in a moment.
    this.edit(text);
    this.status.textContent = `Not inserted: ${problem}`;
    void this.el.offsetWidth; // restart the animation on every try
    this.el.classList.add("warn");
  }

  private problem(text: string, code = "") {
    this.setPhase("stuck", code);
    this.status.textContent = text;
  }

  /** Stop the microphone, also if it is only about to start. */
  private cancel() {
    void invoke("voice_cancel", { run: this.run });
    this.run++;
  }

  close() {
    if (!this.el) return;
    this.cancel();
    clearInterval(this.clock);
    this.wave?.stop();
    this.wave = null;
    const el = this.el;
    this.el = null;
    this.target = null;
    this.heard = "";
    el.classList.add("out");
    el.inert = true;
    window.setTimeout(() => el.remove(), 220);
    this.host.changed();
    this.host.closed();
  }

  /** The chat was closed: there is nowhere to put the text. */
  chatClosed(id: string) {
    if (this.target?.id === id) this.close();
  }

  // ------------------------------------------------------------ view
  private build() {
    const el = h("section", "voice");
    el.setAttribute("role", "dialog");
    el.setAttribute("aria-label", "Voice input");
    el.tabIndex = -1;
    const canvas = el.appendChild(h("canvas", "vo-wave"));
    canvas.setAttribute("aria-hidden", "true");
    const head = el.appendChild(h("div", "vo-head"));
    head.appendChild(h("span", "vo-dot")).appendChild(icon("mic", 15));
    this.status = head.appendChild(h("span", "vo-status"));
    this.status.setAttribute("role", "status");
    this.time = head.appendChild(h("span", "vo-time"));
    this.text = el.appendChild(h("div", "vo-text"));
    this.box = el.appendChild(h("textarea", "vo-box"));
    this.box.setAttribute("aria-label", "What you said");
    this.box.maxLength = 20000;
    this.foot = el.appendChild(h("div", "vo-foot"));
    el.onkeydown = (e) => {
      if (e.isComposing) return;
      if (e.key === "Escape") this.close();
      else if (e.key === "Enter" && !e.shiftKey && !(e.target instanceof HTMLButtonElement)) this.primary();
      else return;
      e.preventDefault();
      e.stopPropagation();
    };
    // A click on the panel must not move the keyboard to the terminal behind it.
    el.onmouseup = (e) => e.stopPropagation();
    this.parent.appendChild(el);
    this.el = el;
    this.wave = new Wave(canvas);
    this.clock = window.setInterval(() => this.tick(), 500);
    el.focus({ preventScroll: true });
  }

  private tick() {
    const s = this.startedMs && this.phase === "listening" ? Math.floor((Date.now() - this.startedMs) / 1000) : -1;
    this.time.textContent = s < 0 ? "" : `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  }

  private setPhase(p: Phase, code = "") {
    this.phase = p;
    const el = this.el;
    if (!el) return;
    el.dataset.phase = p;
    el.classList.remove("warn");
    this.wave?.mode(p === "listening" ? "live" : p === "edit" || p === "stuck" || p === "download" ? "rest" : "busy");
    this.status.textContent = {
      starting: "Getting ready…",
      asking: "Click Allow in the macOS window to use the microphone",
      listening: "Listening",
      finishing: "Finishing…",
      edit: "Check the text, then insert it",
      download: PROBLEMS.needs_download,
      stuck: "",
    }[p];
    this.text.hidden = p === "edit" || p === "download" || p === "stuck";
    this.box.hidden = p !== "edit";
    this.tick();
    const b = (label: string, fn: () => void, key = "", main = false) => {
      const x = h("button", main ? "btn vo-main" : "btn", label);
      if (key) x.appendChild(h("kbd", "vo-key", key));
      x.onclick = fn;
      return x;
    };
    const row: HTMLElement[] = [h("span", "vo-to", this.target ? `To: ${this.target.name}` : "")];
    row.push(b(p === "stuck" ? "Close" : "Cancel", () => this.close(), "esc"));
    if (p === "listening") row.push(b("Stop and edit", () => this.finish(false)));
    if (p === "starting" || p === "listening" || p === "edit") row.push(b("Insert", () => this.primary(), "⏎", true));
    if (p === "download") row.push(b("Download", () => this.primary(), "⏎", true));
    if (p === "stuck") {
      if (code === "denied") row.push(b("Open Settings", () => void invoke("open_privacy_settings", { page: "microphone" })));
      if (code !== "unsupported") row.push(b("Try again", () => this.primary(), "⏎", true));
    }
    this.foot.replaceChildren(...row);
    if (p !== "edit") el.focus({ preventScroll: true });
  }
}
