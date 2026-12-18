// Voice input: a floating panel with two tabs.
// "Write to Claude" writes what you say into Claude's prompt, never sent by itself.
// "Command" tells Deck itself what to do: rules first, Apple's on-device model for the rest.
import "./voice.css";
import { Channel, invoke } from "@tauri-apps/api/core";
import { describe, fromModel, learn, match, ordinal, type Action, type Lists } from "./commands";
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
  /** The chat that gets the text now; null = none is open. */
  target(): VoiceTarget | null;
  /** This Mac can listen. Without it, commands can still be typed. */
  canListen(): boolean;
  lists(): Lists;
  run(a: Action): void;
}

export type Mode = "write" | "command";

type Event =
  | { type: "ready" | "asking" | "quiet" | "installed" }
  | { type: "level" | "download"; v: number }
  | { type: "text"; final: string; partial: string }
  | { type: "done"; text: string; guesses: string[]; reason: string }
  | { type: "command"; action: string; value: string }
  | { type: "error"; code: string };

/** starting → listening → finishing → (inserted, or edit). `stuck` = needs the user. */
type Phase = "starting" | "asking" | "listening" | "finishing" | "edit" | "download" | "stuck" | "pick" | "thinking";

const AI_KEY = "deck.commands.ai";
const EXAMPLES = ["open project …", "open … chat", "new chat called …", "inbox", "dark theme", "next chat"];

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

  private mode: Mode = "write";
  private rows: Action[] = [];
  private sel = 0;
  /** What was said for the rows shown, to remember the user's choice. */
  private said = "";
  /** The text in the command field was typed, not heard. */
  private typed = false;
  /** Rows are on screen and "one", "two" or "three" may be said. */
  private choosing = false;
  private matchSeq = 0;
  private noModel = false;

  private tabs!: Record<Mode, HTMLButtonElement>;
  private input!: HTMLInputElement;
  private list!: HTMLElement;
  private status!: HTMLElement;
  private time!: HTMLElement;
  private text!: HTMLElement;
  private box!: HTMLTextAreaElement;
  private foot!: HTMLElement;

  constructor(private parent: HTMLElement, private host: VoiceHost) {}

  get open() {
    return !!this.el;
  }

  /** The open tab, or null. */
  get openMode(): Mode | null {
    return this.el ? this.mode : null;
  }

  /** The keyboard is in the panel, not in the terminal. */
  get focused() {
    return !!this.el?.contains(document.activeElement);
  }

  /** The shortcuts and the buttons: start, change the tab, or finish. */
  toggle(mode: Mode) {
    if (!this.el) this.start(mode);
    else if (mode !== this.mode) this.switchTo(mode);
    else this.primary();
  }

  private start(mode: Mode) {
    this.mode = mode;
    this.target = this.host.target();
    this.build();
    this.begin();
    this.host.changed();
  }

  private begin() {
    if (this.mode === "write" || this.host.canListen()) this.listen();
    else this.offer([], "Type what you want");
  }

  /** The other tab, with the same words: nothing has to be said twice. */
  private switchTo(mode: Mode) {
    if (!this.el || mode === this.mode) return;
    if (mode === "write") {
      this.target = this.host.target();
      if (!this.target || !this.host.canListen()) return;
    }
    const words = (this.mode === "write" ? (this.phase === "edit" ? this.box.value : this.heard) : this.typed ? this.input.value : this.heard).trim();
    this.cancel();
    this.mode = mode;
    this.choosing = false;
    this.rows = [];
    this.el.dataset.mode = mode;
    this.wave?.recolor();
    this.host.changed();
    if (!words) return this.begin();
    this.heard = words;
    if (mode === "write") return this.edit(words);
    this.input.value = words;
    this.typed = true;
    void this.resolve([words], false);
  }

  private listen() {
    this.heard = "";
    this.insertWhenDone = false;
    this.startedMs = 0;
    this.text.replaceChildren();
    if (this.mode === "command") {
      this.typed = false;
      this.input.value = "";
      if (!this.choosing) this.rows = [];
      this.setPhase("starting");
      const l = this.host.lists();
      this.call("voice_command", { projects: l.projects.map((p) => p.name), chats: l.chats.map((c) => c.name) });
      return;
    }
    this.setPhase("starting");
    this.call("voice_start", { project: this.target!.project });
  }

  private call(cmd: "voice_start" | "voice_command" | "voice_understand" | "voice_install", args: Record<string, unknown>) {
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
        if (this.mode === "command") return this.commandHeard(e.text.trim(), e.guesses, e.reason);
        return this.done(e.text.trim(), e.reason);
      case "command":
        return this.modelSaid(fromModel(e.action, e.value, this.host.lists()));
      case "error":
        if (this.phase === "thinking") {
          if (e.code === "no_model") this.noModel = true;
          return this.modelSaid([]);
        }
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
    if (this.mode === "command") {
      if (!this.typed && !this.choosing) this.input.value = this.heard;
      return;
    }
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

  // ------------------------------------------------------------ commands
  private commandHeard(text: string, guesses: string[], reason: string) {
    this.heard = text;
    const texts = guesses.length ? guesses : text ? [text] : [];
    if (this.choosing) {
      this.choosing = false;
      const n = ordinal(texts);
      if (n === "cancel") return this.close();
      if (typeof n === "number" && this.rows[n]) return this.choose(this.rows[n]);
      // Silence, or something unclear: the list stays, to click.
      if (!texts.length || n !== null) return this.offer(this.rows, "Which one?");
    }
    if (!texts.length) return this.offer([], reason === "silence" ? "I didn't hear anything. Say it again or type it." : "Say it again or type it");
    this.input.value = texts[0];
    void this.resolve(texts, true);
  }

  /** Find the command. Spoken and clear: do it. Otherwise show it and wait. */
  private async resolve(texts: string[], spoken: boolean) {
    const seq = ++this.matchSeq;
    const o = await match(texts, this.host.lists()).catch(() => null);
    if (seq !== this.matchSeq || !this.el || this.mode !== "command") return;
    this.said = texts[0];
    if (!o) return this.offer([], "Something went wrong. Please try again.");
    switch (o.kind) {
      case "do":
        this.said = ""; // clear already: nothing to remember
        if (spoken) return this.execute(o.action);
        return this.offer([o.action], "Press Enter");
      case "choose":
        this.said = o.heard;
        this.offer(o.actions, o.actions.length > 1 ? "Which one?" : "Did you mean this?");
        if (spoken && this.host.canListen()) {
          this.choosing = true;
          this.listen();
        }
        return;
      case "refused":
        return this.offer([], `Deck never does “${o.word}” by command. Please do that with a click.`);
      case "unknown":
        if (spoken) return this.think(texts[0]);
        return this.offer([], !texts[0].trim() ? "Type what you want" : this.aiOn() ? "Press Enter to look further" : "No command found");
    }
  }

  private aiOn() {
    return !this.noModel && this.host.canListen() && localStorage.getItem(AI_KEY) !== "off";
  }

  /** The rules found nothing: ask Apple's on-device model. It only suggests. */
  private think(text: string) {
    if (!this.aiOn()) return this.modelSaid([]);
    this.rows = [];
    this.setPhase("thinking");
    const l = this.host.lists();
    this.call("voice_understand", { text, projects: l.projects.map((p) => p.name), chats: l.chats.map((c) => c.name) });
  }

  private modelSaid(found: Action[]) {
    if (found.length) return this.offer(found, "Did you mean this? Press Enter");
    this.offer([], this.host.target() ? "That isn't a command I know. Is it for Claude? Use the other tab." : "That isn't a command I know. Try one of these:");
  }

  private offer(rows: Action[], status: string) {
    this.rows = rows;
    this.sel = 0;
    this.setPhase("pick");
    this.status.textContent = status;
  }

  private choose(a: Action) {
    learn(this.said, a);
    this.execute(a);
  }

  /** Show for a moment what was understood, then do it. */
  private execute(a: Action) {
    this.cancel();
    this.matchSeq++;
    this.rows = [a];
    this.sel = 0;
    this.setPhase("finishing");
    this.status.textContent = "OK";
    this.el?.classList.add("did");
    const el = this.el;
    window.setTimeout(() => {
      if (this.el !== el) return;
      this.close();
      this.host.run(a);
    }, 420);
  }

  private onType() {
    if (!this.typed) {
      this.typed = true;
      this.choosing = false;
      this.cancel();
    }
    void this.resolve([this.input.value], false);
  }

  private drawRows() {
    const lists = this.host.lists();
    const rows = this.rows.map((a, i) => {
      const d = describe(a, lists);
      const r = h("button", `vo-row${i === this.sel ? " sel" : ""}`);
      r.type = "button";
      r.appendChild(icon(d.icon, 16));
      r.appendChild(h("span", "vo-row-name", d.title));
      r.appendChild(h("span", "vo-row-sub", d.sub));
      if (this.rows.length > 1) r.appendChild(h("kbd", "vo-num", String(i + 1)));
      r.onclick = () => this.choose(a);
      return r;
    });
    if (!rows.length && this.phase !== "finishing" && this.phase !== "thinking" && !this.heard && !this.input.value) {
      const ex = h("div", "vo-examples");
      for (const e of EXAMPLES) ex.appendChild(h("span", "", e));
      this.list.replaceChildren(ex);
    } else this.list.replaceChildren(...rows);
  }

  private move(d: number) {
    if (!this.rows.length) return;
    this.sel = (this.sel + d + this.rows.length) % this.rows.length;
    this.drawRows();
  }

  /** Enter, the shortcut or the main button. */
  private primary() {
    if (this.mode === "command" && this.choosing && this.rows[this.sel]) return this.choose(this.rows[this.sel]);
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
      case "pick": {
        const a = this.rows[this.sel];
        if (a) return this.choose(a);
        if (this.typed && this.input.value.trim()) return this.think(this.input.value.trim());
        if (this.host.canListen()) return this.listen();
      }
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
      if (this.mode === "command") this.commandHeard(this.heard, [], "stop");
      else this.done(this.heard, "stop");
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
    this.choosing = false;
    this.rows = [];
    el.classList.add("out");
    el.inert = true;
    window.setTimeout(() => el.remove(), 220);
    this.host.changed();
    this.host.closed();
  }

  /** The chat was closed: there is nowhere to put the text. */
  chatClosed(id: string) {
    if (this.mode === "write" && this.target?.id === id) this.close();
  }

  // ------------------------------------------------------------ view
  private build() {
    const el = h("section", "voice");
    el.setAttribute("role", "dialog");
    el.setAttribute("aria-label", "Voice input");
    el.tabIndex = -1;
    const canvas = el.appendChild(h("canvas", "vo-wave"));
    canvas.setAttribute("aria-hidden", "true");
    el.dataset.mode = this.mode;
    const bar = h("div", "vo-tabs");
    bar.setAttribute("role", "tablist");
    const tab = (m: Mode, ico: string, label: string, key: string) => {
      const b = bar.appendChild(h("button", "vo-tab"));
      b.setAttribute("role", "tab");
      b.append(icon(ico, 14), h("span", "", label), h("kbd", "vo-key", key));
      b.onclick = () => this.switchTo(m);
      return b;
    };
    this.tabs = { write: tab("write", "mic", "Write to Claude", "⌘⇧D"), command: tab("command", "command", "Command", "⌘⇧Space") };
    el.prepend(bar);
    const head = el.appendChild(h("div", "vo-head"));
    head.appendChild(h("span", "vo-dot")).append(icon("mic", 15));
    this.status = head.appendChild(h("span", "vo-status"));
    this.status.setAttribute("role", "status");
    this.time = head.appendChild(h("span", "vo-time"));
    this.text = el.appendChild(h("div", "vo-text"));
    this.box = el.appendChild(h("textarea", "vo-box"));
    this.box.setAttribute("aria-label", "What you said");
    this.box.maxLength = 20000;
    this.input = el.appendChild(h("input", "vo-input"));
    this.input.placeholder = "Say or type a command";
    this.input.setAttribute("aria-label", "Command");
    this.input.spellcheck = false;
    this.input.maxLength = 300;
    this.input.oninput = () => this.onType();
    this.list = el.appendChild(h("div", "vo-list"));
    this.foot = el.appendChild(h("div", "vo-foot"));
    el.onkeydown = (e) => {
      if (e.isComposing) return;
      if (e.key === "Escape") this.close();
      else if (e.key === "Enter" && !e.shiftKey && !(e.target instanceof HTMLButtonElement)) this.primary();
      else if (this.mode === "command" && (e.key === "ArrowDown" || e.key === "ArrowUp")) this.move(e.key === "ArrowDown" ? 1 : -1);
      else if (this.mode === "command" && !this.typed && /^[1-3]$/.test(e.key) && this.rows[+e.key - 1]) this.choose(this.rows[+e.key - 1]);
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
    const cmd = this.mode === "command";
    this.tabs.write.disabled = cmd && (!this.host.canListen() || !this.host.target());
    this.tabs.write.title = this.tabs.write.disabled ? "Open a running chat first" : "";
    for (const m of ["write", "command"] as const) this.tabs[m].setAttribute("aria-selected", String(m === this.mode));
    this.wave?.mode(p === "listening" ? "live" : p === "edit" || p === "stuck" || p === "download" || p === "pick" ? "rest" : "busy");
    this.status.textContent = {
      starting: "Getting ready…",
      asking: "Click Allow in the macOS window to use the microphone",
      listening: this.choosing ? ["Did you mean this? Say yes or no", "Which one? Say one or two"][this.rows.length - 1] ?? "Which one? Say one, two or three" : "Listening",
      finishing: "Finishing…",
      edit: "Check the text, then insert it",
      download: PROBLEMS.needs_download,
      stuck: "",
      pick: "",
      thinking: "Thinking…",
    }[p];
    const ask = cmd && p !== "download" && p !== "stuck";
    this.input.hidden = this.list.hidden = !ask;
    if (ask) this.drawRows();
    this.text.hidden = cmd || p === "edit" || p === "download" || p === "stuck";
    this.box.hidden = p !== "edit";
    this.tick();
    const b = (label: string, fn: () => void, key = "", main = false) => {
      const x = h("button", main ? "btn vo-main" : "btn", label);
      if (key) x.appendChild(h("kbd", "vo-key", key));
      x.onclick = fn;
      return x;
    };
    const row: HTMLElement[] = [cmd ? this.aiSwitch() : h("span", "vo-to", this.target ? `To: ${this.target.name}` : "")];
    row.push(b(p === "stuck" ? "Close" : "Cancel", () => this.close(), "esc"));
    if (p === "listening" && !cmd) row.push(b("Stop and edit", () => this.finish(false)));
    if (cmd && p === "pick" && this.host.canListen()) row.push(b("Speak again", () => this.listen(), "", !this.rows.length && !this.typed));
    if (cmd && p === "listening" && !this.choosing) row.push(b("Done", () => this.primary(), "⏎", true));
    if (!cmd && (p === "starting" || p === "listening" || p === "edit")) row.push(b("Insert", () => this.primary(), "⏎", true));
    if (p === "download") row.push(b("Download", () => this.primary(), "⏎", true));
    if (p === "stuck") {
      if (code === "denied") row.push(b("Open Settings", () => void invoke("open_privacy_settings", { page: "microphone" })));
      if (code !== "unsupported") row.push(b("Try again", () => this.primary(), "⏎", true));
    }
    this.foot.replaceChildren(...row);
    if (ask) this.input.focus({ preventScroll: true });
    else if (p !== "edit") el.focus({ preventScroll: true });
  }

  private aiSwitch(): HTMLElement {
    const l = h("label", "vo-to vo-ai");
    if (!this.host.canListen() || this.noModel) return l;
    l.title = "When the rules find nothing, Apple's on-device model suggests a command. Offline; it never does anything by itself.";
    const c = l.appendChild(h("input"));
    c.type = "checkbox";
    c.checked = localStorage.getItem(AI_KEY) !== "off";
    c.onchange = () => {
      localStorage.setItem(AI_KEY, c.checked ? "on" : "off");
      this.input.focus({ preventScroll: true });
    };
    l.append("AI suggestions");
    return l;
  }
}
