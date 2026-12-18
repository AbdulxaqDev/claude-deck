// Themes at runtime: applies the chosen theme to the page (CSS variables), every
// terminal and the native window, remembers the choice, follows macOS light/dark
// when asked, and shows the theme picker.
import { getCurrentWindow } from "@tauri-apps/api/window";
import { h } from "./dom";
import { icon } from "./icons";
import { setTerminalTheme } from "./terminal";
import { DEFAULT_DARK, DEFAULT_LIGHT, THEMES, termContrast, termTheme, themeById, uiTokens, type ThemeDef } from "./themes";

interface Prefs {
  /** "fixed": one theme. "system": follow macOS, with a light and a dark choice. */
  mode: "fixed" | "system";
  theme: string;
  light: string;
  dark: string;
}

const KEY = "deck.appearance";
const media = window.matchMedia("(prefers-color-scheme: dark)");
let prefs: Prefs = load();
let applied = "";
const listeners = new Set<() => void>();

function load(): Prefs {
  const d: Prefs = { mode: "fixed", theme: DEFAULT_DARK, light: DEFAULT_LIGHT, dark: DEFAULT_DARK };
  try {
    const p = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Prefs>;
    return {
      mode: p.mode === "system" ? "system" : "fixed",
      theme: themeById(p.theme)?.id ?? d.theme,
      light: themeById(p.light)?.dark === false ? p.light! : d.light,
      dark: themeById(p.dark)?.dark ? p.dark! : d.dark,
    };
  } catch {
    return d;
  }
}

function save() {
  try {
    localStorage.setItem(KEY, JSON.stringify(prefs));
  } catch {
    /* private mode: the choice lasts for this run */
  }
}

/** The theme in use right now. */
export function currentTheme(): ThemeDef {
  const id = prefs.mode === "system" ? (media.matches ? prefs.dark : prefs.light) : prefs.theme;
  return themeById(id) ?? THEMES[0];
}

function apply() {
  const t = currentTheme();
  const root = document.documentElement;
  for (const [k, v] of Object.entries(uiTokens(t))) root.style.setProperty(`--${k}`, v);
  root.style.colorScheme = t.dark ? "dark" : "light";
  root.dataset.theme = t.id;
  setTerminalTheme(termTheme(t), termContrast(t));
  const key = `${prefs.mode}:${t.id}`;
  if (key !== applied) {
    applied = key;
    try {
      const w = getCurrentWindow();
      // In "system" mode the window must follow macOS, or the page can't see changes.
      void w.setTheme(prefs.mode === "system" ? null : t.dark ? "dark" : "light").catch(() => {});
      void w.setBackgroundColor(t.ui.bg).catch(() => {});
    } catch {
      /* not running inside Tauri */
    }
  }
  for (const f of listeners) f();
}

media.addEventListener("change", () => {
  if (prefs.mode === "system") apply();
});
apply();

function choose(t: ThemeDef) {
  if (prefs.mode === "system") {
    if (t.dark) prefs.dark = t.id;
    else prefs.light = t.id;
  } else {
    prefs.theme = t.id;
    // Remember it as this kind's favourite, for "Switch light/dark".
    if (t.dark) prefs.dark = t.id;
    else prefs.light = t.id;
  }
  save();
  apply();
}

function setMode(mode: Prefs["mode"]) {
  if (mode === prefs.mode) return;
  if (mode === "fixed") prefs.theme = currentTheme().id;
  prefs.mode = mode;
  save();
  apply();
}

/** ⌘⇧L: the other kind of theme (your last light or dark choice). */
/** Change to your dark or your light theme. */
export function setDark(dark: boolean): ThemeDef {
  return currentTheme().dark === dark ? currentTheme() : toggleLightDark();
}

export function toggleLightDark(): ThemeDef {
  const now = currentTheme();
  prefs.mode = "fixed";
  prefs.theme = now.dark ? prefs.light : prefs.dark;
  save();
  apply();
  return currentTheme();
}

// ---------------------------------------------------------------- picker
/** A tiny picture of the app in theme `t`. Colors are set as inline styles. */
function preview(t: ThemeDef): HTMLElement {
  const k = uiTokens(t);
  const tt = termTheme(t);
  const box = h("div", "tc-prev");
  box.style.background = k.bg;
  box.style.borderColor = k.border;
  const side = box.appendChild(h("div", "tc-side"));
  side.style.background = k["bg-sidebar"];
  side.style.borderColor = k.border;
  const rows: [string, number, boolean][] = [
    [k["st-running"], 70, true],
    [k["st-waiting"], 52, false],
    [k["st-done"], 62, false],
  ];
  for (const [dot, w, active] of rows) {
    const r = side.appendChild(h("div", "tc-row"));
    if (active) r.style.background = k["bg-active"];
    const d = r.appendChild(h("span", "tc-dot"));
    d.style.background = dot;
    const bar = r.appendChild(h("span", "tc-bar"));
    bar.style.width = `${w}%`;
    bar.style.background = active ? k.fg : k["fg-dim"];
  }
  const term = box.appendChild(h("div", "tc-term"));
  term.style.background = tt.background!;
  term.style.color = tt.foreground!;
  const line = (parts: [string, string?, string?][]) => {
    const l = term.appendChild(h("div", "tc-line"));
    for (const [text, color, bg] of parts) {
      const s = l.appendChild(h("span", undefined, text));
      if (color) s.style.color = color;
      if (bg) s.style.background = bg;
    }
  };
  line([["> ", k.accent], ["fix the login bug"]]);
  line([["● ", tt.green], ["Edit ", undefined], ["auth.ts", tt.blue]]);
  line([["+ return user;", tt.green, k["diff-add-bg"]]]);
  line([["- return null;", tt.red, k["diff-del-bg"]]]);
  line([["✓ 12 passed ", tt.green], ["2.1s", tt.brightBlack]]);
  const sw = term.appendChild(h("div", "tc-swatches"));
  for (const c of [tt.red, tt.green, tt.yellow, tt.blue, tt.magenta, tt.cyan]) {
    const s = sw.appendChild(h("span"));
    s.style.background = c!;
  }
  return box;
}

function card(t: ThemeDef, selected: boolean, tag: string | null, pick: () => void): HTMLElement {
  const c = h("button", `tc${selected ? " on" : ""}`);
  c.type = "button";
  c.dataset.key = `theme:${t.id}`;
  c.setAttribute("aria-pressed", String(selected));
  c.title = `${t.name}: ${t.note}`;
  c.appendChild(preview(t));
  const foot = c.appendChild(h("div", "tc-foot"));
  foot.appendChild(h("span", "tc-name", t.name));
  if (tag) foot.appendChild(h("span", "tc-tag", tag));
  if (selected) foot.appendChild(icon("check", 14));
  c.appendChild(h("div", "tc-note", t.note));
  c.onclick = pick;
  return c;
}

let open: (() => void) | null = null;

/** The theme picker. `onClose` runs once it is closed. */
export function openAppearance(onClose: () => void) {
  if (open) return;
  const back = h("div", "modal-back soft");
  const m = back.appendChild(h("div", "modal themes-modal"));
  m.setAttribute("role", "dialog");
  m.setAttribute("aria-label", "Themes");
  const close = () => {
    back.remove();
    document.removeEventListener("keydown", onKey, true);
    listeners.delete(draw);
    open = null;
    onClose();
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

  const body = h("div", "themes-body");
  function draw() {
    const scroll = body.scrollTop;
    const focusKey = (document.activeElement as HTMLElement | null)?.dataset?.key;
    body.replaceChildren();
    const now = currentTheme();
    const sys = prefs.mode === "system";

    const seg = body.appendChild(h("div", "seg"));
    seg.setAttribute("role", "radiogroup");
    const opt = (mode: Prefs["mode"], label: string, tip: string) => {
      const b = seg.appendChild(h("button", `seg-btn${prefs.mode === mode ? " on" : ""}`, label));
      b.type = "button";
      b.dataset.key = `mode:${mode}`;
      b.setAttribute("role", "radio");
      b.setAttribute("aria-checked", String(prefs.mode === mode));
      b.title = tip;
      b.onclick = () => setMode(mode);
    };
    opt("fixed", "One theme", "Always use the theme you click");
    opt("system", "Match macOS", "Light theme by day, dark theme at night, like your Mac");
    body.appendChild(
      h(
        "p",
        "themes-help",
        sys
          ? `Following macOS (now ${media.matches ? "dark" : "light"}). Click one light and one dark theme.`
          : "Click a theme to use it. It changes at once, terminals too.",
      ),
    );

    for (const dark of [false, true]) {
      const head = body.appendChild(h("div", "desk-sec themes-sec"));
      head.textContent = dark ? "DARK" : "LIGHT";
      const grid = body.appendChild(h("div", "tc-grid"));
      for (const t of THEMES.filter((x) => x.dark === dark)) {
        const chosenSlot = sys && (dark ? prefs.dark : prefs.light) === t.id;
        const selected = sys ? chosenSlot : now.id === t.id;
        const tag = sys && chosenSlot ? (dark ? "Dark" : "Light") : null;
        grid.appendChild(card(t, selected, tag, () => choose(t)));
      }
    }
    const tip = body.appendChild(h("div", "themes-tip"));
    tip.appendChild(h("strong", undefined, "Tip: "));
    tip.append("Claude Code has its own colors too. With a light theme, type ");
    tip.appendChild(h("code", undefined, "/theme"));
    tip.append(" in a chat and choose a light option, so Claude's text matches. ");
    tip.append("Switch light and dark quickly with ");
    tip.appendChild(h("kbd", "key", "⌘"));
    tip.appendChild(h("kbd", "key", "⇧"));
    tip.appendChild(h("kbd", "key", "L"));
    tip.append(".");
    requestAnimationFrame(() => (body.scrollTop = scroll));
    if (focusKey) body.querySelector<HTMLElement>(`[data-key="${CSS.escape(focusKey)}"]`)?.focus();
  }

  const head = m.appendChild(h("div", "modal-head"));
  head.appendChild(h("h2", undefined, "Themes"));
  head.appendChild(h("span", "grow"));
  const x = head.appendChild(h("button", "icon", undefined));
  x.type = "button";
  x.title = "Close (Esc)";
  x.setAttribute("aria-label", "Close");
  x.appendChild(icon("close", 16));
  x.onclick = close;
  m.appendChild(body);
  const actions = m.appendChild(h("div", "actions"));
  const done = actions.appendChild(h("button", "btn primary", "Done"));
  done.type = "button";
  done.onclick = close;

  listeners.add(draw);
  draw();
  document.getElementById("modal-root")!.appendChild(back);
  open = close;
  requestAnimationFrame(() => body.querySelector<HTMLElement>(".tc.on")?.focus());
}
