// One xterm.js instance per chat. Instances live for the whole chat lifetime;
// hidden chats are display:none (never destroyed/recreated).
import { Terminal, type ITheme } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { CanvasAddon } from "@xterm/addon-canvas";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";

export const THEME: ITheme = {
  background: "#16171b",
  foreground: "#d7d8dd",
  cursor: "#e6e6e6",
  cursorAccent: "#16171b",
  selectionBackground: "#3d4a66",
  black: "#1d1f21",
  red: "#e06c75",
  green: "#98c379",
  yellow: "#e5c07b",
  blue: "#61afef",
  magenta: "#c678dd",
  cyan: "#56b6c2",
  white: "#d0d0d0",
  brightBlack: "#5c6370",
  brightRed: "#ff7b86",
  brightGreen: "#b5e890",
  brightYellow: "#ffd68a",
  brightBlue: "#7cc3ff",
  brightMagenta: "#de94f0",
  brightCyan: "#6fd6e3",
  brightWhite: "#ffffff",
};

// The theme for new terminals; appearance.ts replaces it (setTerminalTheme).
let currentTheme: ITheme = THEME;
let currentMinContrast = 1;
const allTerminals = new Set<ChatTerminal>();

/** Recolor every open terminal (and the ones created later). */
export function setTerminalTheme(theme: ITheme, minContrast: number) {
  currentTheme = theme;
  currentMinContrast = minContrast;
  for (const t of allTerminals) t.setTheme(theme, minContrast);
}

// Browsers cap live WebGL contexts (~16). Keep GPU renderers only for the most
// recently shown terminals; others fall back to the DOM renderer while hidden.
const MAX_GL = 6;
const glLru: ChatTerminal[] = [];

export function isWebUrl(uri: string): boolean {
  try {
    const u = new URL(uri);
    return u.protocol === "https:" || u.protocol === "http:";
  } catch {
    return false;
  }
}

export interface TerminalHooks {
  onInput(data: string, binary: boolean): void;
  onResize(cols: number, rows: number): void;
  openLink(url: string): void;
}

export class ChatTerminal {
  readonly el: HTMLDivElement;
  readonly term: Terminal;
  private fit = new FitAddon();
  private gl: WebglAddon | null = null;
  private canvasLoaded = false;
  private lastSize = { cols: 0, rows: 0 };
  private visible = false;

  constructor(parent: HTMLElement, private hooks: TerminalHooks) {
    this.el = document.createElement("div");
    this.el.className = "term";
    this.el.style.display = "none";
    parent.appendChild(this.el);

    this.term = new Terminal({
      fontFamily: 'ui-monospace, "SF Mono", Menlo, Monaco, monospace',
      fontSize: 13,
      lineHeight: 1.0,
      theme: currentTheme,
      minimumContrastRatio: currentMinContrast,
      cursorBlink: true,
      scrollback: 10000,
      allowProposedApi: true,
      macOptionIsMeta: false,
      macOptionClickForcesSelection: true,
      drawBoldTextInBrightColors: false,
    });
    this.term.loadAddon(this.fit);
    const uni = new Unicode11Addon();
    this.term.loadAddon(uni);
    this.term.unicode.activeVersion = "11";
    // Links open only on Cmd+click, and only http(s) — never file:, javascript:, …
    const openSafe = (ev: MouseEvent, uri: string) => {
      if (ev.metaKey && isWebUrl(uri)) hooks.openLink(uri);
    };
    this.term.loadAddon(new WebLinksAddon(openSafe));
    // OSC 8 hyperlinks printed by programs.
    this.term.options.linkHandler = { activate: openSafe, allowNonHttpProtocols: false };
    this.term.attachCustomKeyEventHandler((e) => this.handleKey(e));
    this.term.onData((d) => hooks.onInput(d, false));
    this.term.onBinary((d) => hooks.onInput(d, true));
    this.term.open(this.el);
    allTerminals.add(this);
  }

  /** Live theme change; the renderers redraw on their own. */
  setTheme(theme: ITheme, minContrast: number) {
    this.term.options.theme = theme;
    this.term.options.minimumContrastRatio = minContrast;
  }

  /** macOS-style editing keys that iTerm users expect. Return false = handled. */
  private handleKey(e: KeyboardEvent): boolean {
    if (e.type !== "keydown") return true;
    const send = (s: string) => {
      e.preventDefault();
      this.hooks.onInput(s, false);
      return false;
    };
    if (e.key === "Enter" && (e.shiftKey || e.altKey) && !e.metaKey && !e.ctrlKey) return send("\x1b\r"); // newline in Claude Code
    if (e.metaKey && !e.ctrlKey && !e.altKey) {
      if (e.key === "ArrowLeft") return send("\x01");
      if (e.key === "ArrowRight") return send("\x05");
      if (e.key === "Backspace") return send("\x15");
      return false; // let menu accelerators (Cmd+C/V/T/W/1-9…) through untouched
    }
    if (e.altKey && !e.metaKey && !e.ctrlKey) {
      if (e.key === "ArrowLeft") return send("\x1bb");
      if (e.key === "ArrowRight") return send("\x1bf");
      if (e.key === "Backspace") return send("\x17");
    }
    return true;
  }

  write(data: Uint8Array | string) {
    this.term.write(data);
  }

  show() {
    this.visible = true;
    this.el.style.display = "";
    this.ensureRenderer();
    this.fitNow();
  }

  hide() {
    this.visible = false;
    this.el.style.display = "none";
  }

  get isVisible() {
    return this.visible;
  }

  focus() {
    this.term.focus();
  }

  /** Fit to the container and report a changed size to the PTY. */
  fitNow() {
    if (!this.visible) return;
    const dims = this.fit.proposeDimensions();
    if (!dims || !isFinite(dims.cols) || !isFinite(dims.rows) || dims.cols < 2 || dims.rows < 2) return;
    if (dims.cols !== this.term.cols || dims.rows !== this.term.rows) {
      this.term.resize(dims.cols, dims.rows);
    }
    if (this.term.cols !== this.lastSize.cols || this.term.rows !== this.lastSize.rows) {
      this.lastSize = { cols: this.term.cols, rows: this.term.rows };
      this.hooks.onResize(this.term.cols, this.term.rows);
    }
  }

  /** Mark the current size as already sent (used right after spawning). */
  markSizeSent() {
    this.lastSize = { cols: this.term.cols, rows: this.term.rows };
  }

  private ensureRenderer() {
    const i = glLru.indexOf(this);
    if (i >= 0) {
      glLru.splice(i, 1);
      glLru.push(this);
      return;
    }
    if (this.canvasLoaded) return;
    try {
      const gl = new WebglAddon();
      gl.onContextLoss(() => this.dropGl());
      this.term.loadAddon(gl);
      this.gl = gl;
      glLru.push(this);
      while (glLru.length > MAX_GL) glLru[0].dropGl();
    } catch {
      // No WebGL2: use the canvas renderer for good.
      try {
        this.term.loadAddon(new CanvasAddon());
      } catch {
        /* DOM renderer fallback */
      }
      this.canvasLoaded = true;
    }
  }

  private dropGl() {
    const i = glLru.indexOf(this);
    if (i >= 0) glLru.splice(i, 1);
    if (this.gl) {
      try {
        this.gl.dispose();
      } catch {
        /* already gone */
      }
      this.gl = null;
    }
  }

  selectAll() {
    this.term.selectAll();
  }

  dispose() {
    allTerminals.delete(this);
    this.dropGl();
    this.term.dispose();
    this.el.remove();
  }
}
