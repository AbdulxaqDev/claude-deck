// Color themes: one palette per theme, for the app and for the terminals.
// Pure data and color math, with no DOM access, so scripts/theme-contrast.mjs can
// check every theme's contrast. Most UI tokens are derived from a few base colors,
// which keeps all themes consistent; a theme can override any token in `over`.
import type { ITheme } from "@xterm/xterm";

export interface ThemeUi {
  /** Main area and terminal background. */
  bg: string;
  sidebar: string;
  fg: string;
  /** Secondary text. */
  dim: string;
  /** Hints, timestamps, section titles. Still AA (4.5:1) on the sidebar. */
  faint: string;
  accent: string;
  /** Text on an accent-colored button. */
  accentText: string;
  success: string;
  warning: string;
  danger: string;
  info: string;
}

/** The 16 ANSI colors, in xterm.js names. */
export interface Ansi {
  black: string;
  red: string;
  green: string;
  yellow: string;
  blue: string;
  magenta: string;
  cyan: string;
  white: string;
  brightBlack: string;
  brightRed: string;
  brightGreen: string;
  brightYellow: string;
  brightBlue: string;
  brightMagenta: string;
  brightCyan: string;
  brightWhite: string;
}

export interface ThemeDef {
  id: string;
  name: string;
  dark: boolean;
  /** One short line for the picker. */
  note: string;
  ui: ThemeUi;
  ansi: Ansi;
  /** Optional terminal overrides (default: background = ui.bg, foreground = ui.fg). */
  term?: Partial<ITheme>;
  /** xterm.js minimumContrastRatio: lifts any text color too close to its background,
   *  including Claude Code's own truecolor and dim text. */
  minContrast?: number;
  /** Exact values for derived CSS tokens (name without the leading "--"). */
  over?: Record<string, string>;
}

// ---------------------------------------------------------------- color math
type Rgb = [number, number, number];

export function parseHex(hex: string): Rgb {
  let s = hex.replace("#", "");
  if (s.length === 3) s = s.replace(/./g, "$&$&");
  const n = parseInt(s.slice(0, 6), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

const toHex = (c: Rgb) => "#" + c.map((v) => Math.round(Math.min(255, Math.max(0, v))).toString(16).padStart(2, "0")).join("");

/** `a` mixed with `t` of `b` (t = 0 gives a). */
export function mix(a: string, b: string, t: number): string {
  const x = parseHex(a);
  const y = parseHex(b);
  return toHex([0, 1, 2].map((i) => x[i] + (y[i] - x[i]) * t) as Rgb);
}

export function alpha(hex: string, a: number): string {
  const [r, g, b] = parseHex(hex);
  return `rgba(${r},${g},${b},${a})`;
}

export function luminance(hex: string): number {
  const lin = (v: number) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  const [r, g, b] = parseHex(hex);
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

/** WCAG contrast ratio, 1 to 21. */
export function contrast(a: string, b: string): number {
  const x = luminance(a);
  const y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

/** Dark or light ink, whichever reads better on `bg`. */
export function inkOn(bg: string, dark = "#16110e", light = "#ffffff"): string {
  return contrast(bg, dark) >= contrast(bg, light) ? dark : light;
}

// ---------------------------------------------------------------- tokens
/** Every CSS custom property a theme sets (names without "--"). Other parts of the
 *  app may rely on all of these existing. */
export function uiTokens(t: ThemeDef): Record<string, string> {
  const u = t.ui;
  const d = t.dark;
  const a = t.ansi;
  const ink = d ? "#000000" : "#ffffff";
  const k: Record<string, string> = {
    // surfaces
    bg: u.bg,
    "bg-sidebar": u.sidebar,
    "bg-elev": d ? mix(u.sidebar, u.fg, 0.035) : mix(u.bg, "#ffffff", 0.7),
    "bg-hover": mix(u.sidebar, u.fg, d ? 0.07 : 0.06),
    "bg-active": mix(u.sidebar, u.fg, d ? 0.12 : 0.1),
    "bg-active-hover": mix(u.sidebar, u.fg, d ? 0.17 : 0.14),
    "bg-input": d ? mix(u.bg, ink, 0.18) : mix(u.bg, ink, 0.65),
    "bg-code": mix(u.bg, u.fg, d ? 0.07 : 0.06),
    surface: u.sidebar,
    border: mix(u.sidebar, u.fg, d ? 0.09 : 0.13),
    "border-strong": mix(u.sidebar, u.fg, d ? 0.16 : 0.24),
    // text
    fg: u.fg,
    "fg-strong": d ? mix(u.fg, "#ffffff", 0.7) : mix(u.fg, "#000000", 0.6),
    "fg-dim": u.dim,
    "fg-faint": u.faint,
    // accent
    accent: u.accent,
    "accent-hover": d ? mix(u.accent, "#ffffff", 0.14) : mix(u.accent, "#000000", 0.12),
    "accent-text": u.accentText,
    "accent-soft": alpha(u.accent, d ? 0.16 : 0.12),
    // states
    success: u.success,
    warning: u.warning,
    danger: u.danger,
    info: u.info,
    green: u.success,
    red: u.danger,
    "success-soft": alpha(u.success, d ? 0.15 : 0.13),
    "warning-soft": alpha(u.warning, d ? 0.15 : 0.14),
    "danger-soft": alpha(u.danger, d ? 0.16 : 0.12),
    "info-soft": alpha(u.info, d ? 0.15 : 0.12),
    "on-danger": inkOn(u.danger),
    "on-success": inkOn(u.success),
    "danger-text": d ? mix(u.danger, "#ffffff", 0.35) : mix(u.danger, "#000000", 0.15),
    "warning-text": d ? u.warning : mix(u.warning, "#000000", 0.1),
    "info-text": d ? mix(u.info, u.fg, 0.55) : mix(u.info, "#000000", 0.25),
    // tinted panels
    "danger-bg": mix(u.bg, u.danger, d ? 0.17 : 0.1),
    "danger-border": mix(u.bg, u.danger, d ? 0.32 : 0.35),
    "warning-bg": mix(u.bg, u.warning, d ? 0.08 : 0.1),
    "warning-border": mix(u.bg, u.warning, d ? 0.3 : 0.4),
    "info-bg": mix(u.bg, u.info, d ? 0.12 : 0.1),
    "info-border": mix(u.bg, u.info, d ? 0.28 : 0.3),
    "perm-bg": mix(u.bg, u.accent, d ? 0.06 : 0.06),
    "perm-card": mix(u.bg, u.accent, d ? 0.1 : 0.1),
    "perm-border": mix(u.bg, u.accent, d ? 0.3 : 0.35),
    "comment-bg": mix(u.bg, u.warning, d ? 0.11 : 0.12),
    "comment-border": mix(u.bg, u.warning, d ? 0.3 : 0.4),
    "tag-bg": mix(u.sidebar, u.info, d ? 0.13 : 0.12),
    "tag-fg": d ? mix(u.info, u.fg, 0.3) : mix(u.info, "#000000", 0.2),
    "tag-border": mix(u.sidebar, u.info, d ? 0.25 : 0.3),
    // chrome
    selection: alpha(u.info, d ? 0.32 : 0.25),
    shadow: d ? "rgba(0,0,0,.45)" : "rgba(30,30,40,.14)",
    "shadow-lg": d ? "0 20px 60px rgba(0,0,0,.5)" : "0 20px 50px rgba(30,30,40,.18)",
    overlay: d ? "rgba(0,0,0,.5)" : "rgba(30,30,40,.25)",
    scrollbar: alpha(u.fg, d ? 0.13 : 0.18),
    "scrollbar-hover": alpha(u.fg, d ? 0.24 : 0.32),
    "focus-ring": u.accent,
    // status icons
    "st-running": u.accent,
    "st-running-track": alpha(u.accent, 0.25),
    "st-waiting": u.danger,
    "st-done": u.success,
    "st-idle": u.faint,
    "st-none": mix(u.sidebar, u.fg, d ? 0.18 : 0.25),
    // diffs
    "diff-add": u.success,
    "diff-del": u.danger,
    "diff-add-bg": alpha(u.success, d ? 0.11 : 0.12),
    "diff-del-bg": alpha(u.danger, d ? 0.11 : 0.1),
    "diff-hunk": u.info,
    "diff-hunk-bg": alpha(u.info, d ? 0.07 : 0.08),
    // charts and temperatures (used by the system monitor)
    "chart-cpu": u.accent,
    "chart-gpu": a.magenta,
    "chart-ram": a.blue,
    "chart-net": a.cyan,
    "temp-cool": u.info,
    "temp-warm": u.warning,
    "temp-hot": u.danger,
    // syntax highlighting, from the terminal palette
    "syn-keyword": a.magenta,
    "syn-string": a.green,
    "syn-number": mix(a.red, a.yellow, 0.5),
    "syn-comment": u.faint,
    "syn-title": a.blue,
    "syn-type": a.yellow,
    "syn-attr": a.red,
    "syn-tag": a.cyan,
    "syn-meta": u.dim,
    "tool-name": a.green,
  };
  return { ...k, ...(t.over ?? {}) };
}

/** The full xterm.js theme. */
export function termTheme(t: ThemeDef): ITheme {
  const u = t.ui;
  return {
    background: u.bg,
    foreground: u.fg,
    cursor: t.dark ? mix(u.fg, "#ffffff", 0.4) : u.accent,
    cursorAccent: u.bg,
    selectionBackground: t.dark ? mix(u.bg, u.info, 0.32) : mix(u.bg, u.info, 0.22),
    ...t.ansi,
    ...(t.term ?? {}),
  };
}

export const termContrast = (t: ThemeDef) => t.minContrast ?? (t.dark ? 3 : 4.5);

// ---------------------------------------------------------------- the themes
export const THEMES: ThemeDef[] = [
  // ======================= dark
  {
    id: "claude",
    name: "Claude",
    dark: true,
    note: "The original. Warm orange on charcoal.",
    ui: { bg: "#16171b", sidebar: "#1c1d22", fg: "#d7d8dd", dim: "#b0b2bc", faint: "#999ba6", accent: "#d97757", accentText: "#1a120e", success: "#5fcf80", warning: "#e6b450", danger: "#ef5b5b", info: "#7aa2d6" },
    ansi: {
      black: "#1d1f21", red: "#e06c75", green: "#98c379", yellow: "#e5c07b", blue: "#61afef", magenta: "#c678dd", cyan: "#56b6c2", white: "#d0d0d0",
      brightBlack: "#5c6370", brightRed: "#ff7b86", brightGreen: "#b5e890", brightYellow: "#ffd68a", brightBlue: "#7cc3ff", brightMagenta: "#de94f0", brightCyan: "#6fd6e3", brightWhite: "#ffffff",
    },
    term: { cursor: "#e6e6e6", cursorAccent: "#16171b", selectionBackground: "#3d4a66" },
    minContrast: 1,
    over: {
      "bg-hover": "#26272e", "bg-active": "#2e3039", "bg-active-hover": "#383a45", "bg-input": "#121317", "bg-elev": "#202127", "bg-code": "#24262d",
      border: "#2a2b32", "border-strong": "#3b3d47", "fg-strong": "#ffffff", "accent-hover": "#e48a6c",
      "danger-text": "#ff9b9b", "danger-bg": "#3a2222", "danger-border": "#5a2c2c",
      "warning-bg": "#24211a", "warning-border": "#54451f", "info-bg": "#1f2633", "info-border": "#2f3a4f", "info-text": "#cfe0ff",
      "perm-bg": "#221d1a", "perm-card": "#2a221d", "perm-border": "#4a3329", "comment-bg": "#2c2a1e", "comment-border": "#4b4529",
      "tag-bg": "#2f3340", "tag-fg": "#9fb4d8", "tag-border": "#3a4152", "st-none": "#3a3c45",
      "syn-keyword": "#c792ea", "syn-string": "#c3e88d", "syn-number": "#f78c6c", "syn-comment": "#6a7080", "syn-title": "#82aaff", "syn-type": "#ffcb6b", "syn-attr": "#f07178", "syn-tag": "#89ddff", "syn-meta": "#a6accd",
    },
  },
  {
    id: "graphite",
    name: "Graphite",
    dark: true,
    note: "Neutral grey with a calm blue.",
    ui: { bg: "#18181b", sidebar: "#1f1f23", fg: "#e4e4e7", dim: "#b6b6be", faint: "#9d9da7", accent: "#6ea8fe", accentText: "#0b1526", success: "#5ccf86", warning: "#f0b44c", danger: "#f26d6d", info: "#7cb4f5" },
    ansi: {
      black: "#27272a", red: "#f07178", green: "#8fd18b", yellow: "#e7c672", blue: "#6ea8fe", magenta: "#c29df5", cyan: "#66cfd6", white: "#d4d4d8",
      brightBlack: "#71717a", brightRed: "#ff8e94", brightGreen: "#a9e3a4", brightYellow: "#f3d98e", brightBlue: "#92bdff", brightMagenta: "#d6b8ff", brightCyan: "#8fe0e6", brightWhite: "#fafafa",
    },
  },
  {
    id: "midnight",
    name: "Midnight",
    dark: true,
    note: "Deep navy with a teal accent.",
    ui: { bg: "#0f1420", sidebar: "#141a28", fg: "#d6deeb", dim: "#aab5c9", faint: "#8f9bb2", accent: "#4fd1c5", accentText: "#062622", success: "#6bd89a", warning: "#f2c46d", danger: "#f47a7a", info: "#82aaff" },
    ansi: {
      black: "#1b2233", red: "#ef6b73", green: "#7fd88f", yellow: "#f2c46d", blue: "#82aaff", magenta: "#c792ea", cyan: "#4fd1c5", white: "#c8d1e0",
      brightBlack: "#63708c", brightRed: "#ff8a92", brightGreen: "#a2e8ae", brightYellow: "#ffd88f", brightBlue: "#a6c3ff", brightMagenta: "#dbb2f5", brightCyan: "#7fe3d9", brightWhite: "#ffffff",
    },
  },
  {
    id: "arctic",
    name: "Arctic",
    dark: true,
    note: "Cool, soft polar blues.",
    ui: { bg: "#2e3440", sidebar: "#292e39", fg: "#e5e9f0", dim: "#c3cad8", faint: "#aab3c4", accent: "#88c0d0", accentText: "#1f2530", success: "#a3be8c", warning: "#ebcb8b", danger: "#e5838b", info: "#81a1c1" },
    ansi: {
      black: "#3b4252", red: "#e8868f", green: "#a3be8c", yellow: "#ebcb8b", blue: "#81a1c1", magenta: "#c09abb", cyan: "#88c0d0", white: "#e5e9f0",
      brightBlack: "#7d8aa3", brightRed: "#ec979e", brightGreen: "#b6d0a0", brightYellow: "#f0d8a8", brightBlue: "#9ab6d6", brightMagenta: "#c8a6c2", brightCyan: "#9fd4e0", brightWhite: "#eceff4",
    },
    minContrast: 3,
  },
  {
    id: "nocturne",
    name: "Nocturne",
    dark: true,
    note: "Vivid purple and pink on ink.",
    ui: { bg: "#22212c", sidebar: "#1c1b24", fg: "#f8f8f2", dim: "#c9c8da", faint: "#aaa9c2", accent: "#bd93f9", accentText: "#1a1326", success: "#6af28c", warning: "#ffb86c", danger: "#ff6e6e", info: "#8be9fd" },
    ansi: {
      black: "#2a2937", red: "#ff6e6e", green: "#50fa7b", yellow: "#f1fa8c", blue: "#94a9ff", magenta: "#ff79c6", cyan: "#8be9fd", white: "#f8f8f2",
      brightBlack: "#7c84b0", brightRed: "#ff9090", brightGreen: "#7dfc9c", brightYellow: "#f6fbaa", brightBlue: "#b3c3ff", brightMagenta: "#ff98d6", brightCyan: "#a8f0ff", brightWhite: "#ffffff",
    },
  },
  {
    id: "solar-dark",
    name: "Solar Dark",
    dark: true,
    note: "Classic teal-blue, easy on the eyes.",
    ui: { bg: "#002b36", sidebar: "#00242e", fg: "#c8d3d4", dim: "#a6b6b9", faint: "#8ea2a6", accent: "#3a9de0", accentText: "#001e26", success: "#9ab51b", warning: "#d1a21b", danger: "#ef6158", info: "#35b0a6" },
    ansi: {
      black: "#073642", red: "#f0645c", green: "#9ab51b", yellow: "#c99c12", blue: "#3a9de0", magenta: "#ea64a6", cyan: "#35b0a6", white: "#eee8d5",
      brightBlack: "#6f8b92", brightRed: "#f26a3d", brightGreen: "#adc43c", brightYellow: "#dbb03a", brightBlue: "#6cb4ea", brightMagenta: "#9a9be6", brightCyan: "#5cc9bf", brightWhite: "#fdf6e3",
    },
    minContrast: 3,
  },
  {
    id: "retro-dark",
    name: "Retro Dark",
    dark: true,
    note: "Warm, earthy and cozy.",
    ui: { bg: "#282828", sidebar: "#1f2021", fg: "#ebdbb2", dim: "#cbbb9c", faint: "#ab9c87", accent: "#fe8019", accentText: "#1d2021", success: "#b8bb26", warning: "#fabd2f", danger: "#fb5a46", info: "#83a598" },
    ansi: {
      black: "#32302f", red: "#fb5a46", green: "#b8bb26", yellow: "#fabd2f", blue: "#83a598", magenta: "#d3869b", cyan: "#8ec07c", white: "#d5c4a1",
      brightBlack: "#928374", brightRed: "#ff6b55", brightGreen: "#cbcd4a", brightYellow: "#ffd062", brightBlue: "#9dbfb2", brightMagenta: "#e3a0b2", brightCyan: "#a6d494", brightWhite: "#fbf1c7",
    },
  },
  {
    id: "night-city",
    name: "Night City",
    dark: true,
    note: "Neon blues and violets after dark.",
    ui: { bg: "#1a1b26", sidebar: "#16161e", fg: "#c8d0f0", dim: "#a9b1d6", faint: "#8d95bf", accent: "#7aa2f7", accentText: "#0f1426", success: "#9ece6a", warning: "#e0af68", danger: "#f7768e", info: "#7dcfff" },
    ansi: {
      black: "#232433", red: "#f7768e", green: "#9ece6a", yellow: "#e0af68", blue: "#7aa2f7", magenta: "#bb9af7", cyan: "#7dcfff", white: "#c0caf5",
      brightBlack: "#6b73a0", brightRed: "#ff92a6", brightGreen: "#b4e08a", brightYellow: "#eac48a", brightBlue: "#9ab8ff", brightMagenta: "#cdb3ff", brightCyan: "#a0dcff", brightWhite: "#e6ebff",
    },
  },
  {
    id: "mocha",
    name: "Mocha",
    dark: true,
    note: "Soft pastels on a dark roast.",
    ui: { bg: "#1e1e2e", sidebar: "#181825", fg: "#cdd6f4", dim: "#bac2de", faint: "#9a9fb8", accent: "#cba6f7", accentText: "#1e1e2e", success: "#a6e3a1", warning: "#f9e2af", danger: "#f38ba8", info: "#89b4fa" },
    ansi: {
      black: "#45475a", red: "#f38ba8", green: "#a6e3a1", yellow: "#f9e2af", blue: "#89b4fa", magenta: "#f5c2e7", cyan: "#94e2d5", white: "#bac2de",
      brightBlack: "#7f849c", brightRed: "#f5a0b8", brightGreen: "#bdebb8", brightYellow: "#fbe9c4", brightBlue: "#a3c4fb", brightMagenta: "#f8d3ee", brightCyan: "#aeeadf", brightWhite: "#e2e8fb",
    },
  },
  {
    id: "slate",
    name: "Slate",
    dark: true,
    note: "The popular editor look, balanced and familiar.",
    ui: { bg: "#282c34", sidebar: "#21252b", fg: "#d4d8df", dim: "#b0b6c2", faint: "#979eab", accent: "#61afef", accentText: "#0d1a26", success: "#98c379", warning: "#e5c07b", danger: "#e8737c", info: "#56b6c2" },
    ansi: {
      black: "#2c313a", red: "#e8737c", green: "#98c379", yellow: "#e5c07b", blue: "#61afef", magenta: "#c678dd", cyan: "#56b6c2", white: "#abb2bf",
      brightBlack: "#6e7689", brightRed: "#f08891", brightGreen: "#b0d995", brightYellow: "#f0d197", brightBlue: "#84c2f5", brightMagenta: "#d697ea", brightCyan: "#74c9d4", brightWhite: "#ffffff",
    },
  },
  {
    id: "code-dark",
    name: "Code Dark",
    dark: true,
    note: "Crisp, like a code-hosting site at night.",
    ui: { bg: "#0d1117", sidebar: "#151b23", fg: "#e6edf3", dim: "#b5bec8", faint: "#9198a1", accent: "#4493f8", accentText: "#05101f", success: "#3fb950", warning: "#d29922", danger: "#f85149", info: "#58a6ff" },
    ansi: {
      black: "#21262d", red: "#ff7b72", green: "#3fb950", yellow: "#d29922", blue: "#58a6ff", magenta: "#bc8cff", cyan: "#39c5cf", white: "#b1bac4",
      brightBlack: "#6e7681", brightRed: "#ffa198", brightGreen: "#56d364", brightYellow: "#e3b341", brightBlue: "#79c0ff", brightMagenta: "#d2a8ff", brightCyan: "#56d4dd", brightWhite: "#ffffff",
    },
  },
  {
    id: "dusk-rose",
    name: "Dusk Rose",
    dark: true,
    note: "Muted rose and gold, very gentle.",
    ui: { bg: "#191724", sidebar: "#1f1d2e", fg: "#e0def4", dim: "#c3bfdb", faint: "#a29ebf", accent: "#ebbcba", accentText: "#191724", success: "#95cfa5", warning: "#f6c177", danger: "#eb6f92", info: "#9ccfd8" },
    ansi: {
      black: "#26233a", red: "#eb6f92", green: "#95cfa5", yellow: "#f6c177", blue: "#7fb3c9", magenta: "#c4a7e7", cyan: "#9ccfd8", white: "#e0def4",
      brightBlack: "#6e6a86", brightRed: "#f08aa8", brightGreen: "#b0dcbd", brightYellow: "#f9d199", brightBlue: "#9cc6d8", brightMagenta: "#d4bfee", brightCyan: "#b8dde3", brightWhite: "#ffffff",
    },
  },
  {
    id: "forest",
    name: "Forest",
    dark: true,
    note: "Calm greens, like a walk in the woods.",
    ui: { bg: "#2d353b", sidebar: "#272e33", fg: "#d3c6aa", dim: "#c0b598", faint: "#a9a28c", accent: "#a7c080", accentText: "#1e2326", success: "#83c092", warning: "#dbbc7f", danger: "#ec8d8e", info: "#7fbbb3" },
    ansi: {
      black: "#374145", red: "#e67e80", green: "#a7c080", yellow: "#dbbc7f", blue: "#7fbbb3", magenta: "#d699b6", cyan: "#83c092", white: "#d3c6aa",
      brightBlack: "#859289", brightRed: "#f0979a", brightGreen: "#bdd29b", brightYellow: "#e6cd99", brightBlue: "#9acbc4", brightMagenta: "#e2b0c8", brightCyan: "#a0d2aa", brightWhite: "#fdf6e3",
    },
    minContrast: 3,
  },
  {
    id: "hc-dark",
    name: "High Contrast Dark",
    dark: true,
    note: "Maximum readability: white on black.",
    ui: { bg: "#000000", sidebar: "#0b0b0b", fg: "#ffffff", dim: "#e8e8e8", faint: "#cfcfcf", accent: "#ffa463", accentText: "#000000", success: "#5df58a", warning: "#ffd23f", danger: "#ff7070", info: "#6cc4ff" },
    ansi: {
      black: "#3a3a3a", red: "#ff6b6b", green: "#5df58a", yellow: "#ffd23f", blue: "#6cb6ff", magenta: "#ff8cf0", cyan: "#4ff0f0", white: "#f0f0f0",
      brightBlack: "#b0b0b0", brightRed: "#ff9a9a", brightGreen: "#90ffb0", brightYellow: "#ffe27a", brightBlue: "#9dceff", brightMagenta: "#ffb0f5", brightCyan: "#8ffafa", brightWhite: "#ffffff",
    },
    minContrast: 7,
    over: { border: "#5c5c5c", "border-strong": "#8a8a8a", "bg-hover": "#1e1e1e", "bg-active": "#2c2c2c", "bg-active-hover": "#383838" },
  },

  // ======================= light
  {
    id: "claude-light",
    name: "Claude Light",
    dark: false,
    note: "Warm ivory paper with Claude orange.",
    ui: { bg: "#faf9f5", sidebar: "#f1efe7", fg: "#1f1e1b", dim: "#4a4740", faint: "#635f56", accent: "#b9583a", accentText: "#ffffff", success: "#2a7d42", warning: "#8f5d00", danger: "#c0392b", info: "#2f66a8" },
    ansi: {
      black: "#1f1e1b", red: "#c0392b", green: "#2e7d3a", yellow: "#8a5b00", blue: "#2a62a8", magenta: "#9b3f9a", cyan: "#127a80", white: "#757065",
      brightBlack: "#635f56", brightRed: "#cc4a37", brightGreen: "#348c42", brightYellow: "#9a6a08", brightBlue: "#3a70b8", brightMagenta: "#a94ca8", brightCyan: "#18868c", brightWhite: "#8a857a",
    },
  },
  {
    id: "paper",
    name: "Paper",
    dark: false,
    note: "Clean white, like a fresh page.",
    ui: { bg: "#ffffff", sidebar: "#f5f5f7", fg: "#1d1d1f", dim: "#48484d", faint: "#636369", accent: "#0a64d0", accentText: "#ffffff", success: "#1b7f36", warning: "#8f5d00", danger: "#d0302a", info: "#3a62b5" },
    ansi: {
      black: "#1d1d1f", red: "#c4261d", green: "#23803a", yellow: "#8a5e00", blue: "#1c5fc9", magenta: "#9a3fb0", cyan: "#11798a", white: "#707078",
      brightBlack: "#5c5c63", brightRed: "#d23c32", brightGreen: "#2a8c44", brightYellow: "#966a00", brightBlue: "#2f6fd6", brightMagenta: "#a74dbd", brightCyan: "#168596", brightWhite: "#86868e",
    },
  },
  {
    id: "sepia",
    name: "Sepia",
    dark: false,
    note: "Old book pages. Soft on the eyes at night.",
    ui: { bg: "#f4ecd8", sidebar: "#ebe1c7", fg: "#3b2f22", dim: "#56473a", faint: "#695845", accent: "#9c4a1a", accentText: "#fff8ec", success: "#4a7426", warning: "#805600", danger: "#a8321e", info: "#3a6380" },
    ansi: {
      black: "#3b2f22", red: "#a8321e", green: "#4a7426", yellow: "#7d5806", blue: "#3a6380", magenta: "#8a3f6e", cyan: "#2a6e6a", white: "#76654f",
      brightBlack: "#695845", brightRed: "#b54128", brightGreen: "#537f2d", brightYellow: "#8a640c", brightBlue: "#456f8d", brightMagenta: "#984b7b", brightCyan: "#327a76", brightWhite: "#7f6e58",
    },
  },
  {
    id: "solar-light",
    name: "Solar Light",
    dark: false,
    note: "Classic cream with teal and blue.",
    ui: { bg: "#fdf6e3", sidebar: "#f2ebd6", fg: "#2f3e45", dim: "#4a5b62", faint: "#56676d", accent: "#1f6fae", accentText: "#ffffff", success: "#5a6e00", warning: "#856400", danger: "#c2302c", info: "#1b7a73" },
    ansi: {
      black: "#073642", red: "#c2302c", green: "#5a6e00", yellow: "#826300", blue: "#1f6fae", magenta: "#b02a6f", cyan: "#1b7a73", white: "#6c7b80",
      brightBlack: "#56676d", brightRed: "#b0431a", brightGreen: "#647a00", brightYellow: "#8f6d00", brightBlue: "#2f78b5", brightMagenta: "#5a5eb0", brightCyan: "#22857d", brightWhite: "#7a888c",
    },
  },
  {
    id: "retro-light",
    name: "Retro Light",
    dark: false,
    note: "Warm parchment and earthy colors.",
    ui: { bg: "#fbf1c7", sidebar: "#f2e5bc", fg: "#3c3836", dim: "#504945", faint: "#625850", accent: "#af3a03", accentText: "#fbf1c7", success: "#6b670a", warning: "#8a5a08", danger: "#9d0006", info: "#076678" },
    ansi: {
      black: "#3c3836", red: "#9d0006", green: "#6b670a", yellow: "#875a0c", blue: "#076678", magenta: "#8f3f71", cyan: "#3c7350", white: "#73685e",
      brightBlack: "#625850", brightRed: "#b51e17", brightGreen: "#767200", brightYellow: "#93630c", brightBlue: "#1a6f80", brightMagenta: "#9a4a7c", brightCyan: "#467d5a", brightWhite: "#7c7068",
    },
  },
  {
    id: "latte",
    name: "Latte",
    dark: false,
    note: "Gentle pastels with a lavender accent.",
    ui: { bg: "#eff1f5", sidebar: "#e6e9ef", fg: "#4c4f69", dim: "#545770", faint: "#5d6078", accent: "#7a2fe0", accentText: "#ffffff", success: "#2f7a1d", warning: "#965a06", danger: "#c80e36", info: "#1a5ad8" },
    ansi: {
      black: "#4c4f69", red: "#c80e36", green: "#2f7a1d", yellow: "#925806", blue: "#1a5ad8", magenta: "#a1309f", cyan: "#0f6f79", white: "#666980",
      brightBlack: "#5d6078", brightRed: "#d02a4b", brightGreen: "#388424", brightYellow: "#9c620a", brightBlue: "#2a66e0", brightMagenta: "#7a2fe0", brightCyan: "#147882", brightWhite: "#6f7288",
    },
  },
  {
    id: "cloud",
    name: "Cloud",
    dark: false,
    note: "The popular light editor look, airy and familiar.",
    ui: { bg: "#fafafa", sidebar: "#f0f0f1", fg: "#383a42", dim: "#4c4f5a", faint: "#5f626d", accent: "#3366d6", accentText: "#ffffff", success: "#357d37", warning: "#8a5f00", danger: "#c9342a", info: "#0d7189" },
    ansi: {
      black: "#383a42", red: "#c9342a", green: "#357d37", yellow: "#875e00", blue: "#3366d6", magenta: "#a626a4", cyan: "#0d7189", white: "#686b75",
      brightBlack: "#5f626d", brightRed: "#d4463b", brightGreen: "#3d8a40", brightYellow: "#946800", brightBlue: "#3f71dd", brightMagenta: "#b035ae", brightCyan: "#127d96", brightWhite: "#777a84",
    },
  },
  {
    id: "code-light",
    name: "Code Light",
    dark: false,
    note: "Crisp, like a code-hosting site by day.",
    ui: { bg: "#ffffff", sidebar: "#f6f8fa", fg: "#1f2328", dim: "#424a53", faint: "#59636e", accent: "#0969da", accentText: "#ffffff", success: "#1a7f37", warning: "#9a6700", danger: "#cf222e", info: "#0550ae" },
    ansi: {
      black: "#24292f", red: "#cf222e", green: "#116329", yellow: "#8a5c00", blue: "#0969da", magenta: "#8250df", cyan: "#1b7c83", white: "#6e7781",
      brightBlack: "#57606a", brightRed: "#a40e26", brightGreen: "#1a7f37", brightYellow: "#7d4e00", brightBlue: "#0550ae", brightMagenta: "#6639ba", brightCyan: "#136f7a", brightWhite: "#747c86",
    },
  },
  {
    id: "dawn-rose",
    name: "Dawn Rose",
    dark: false,
    note: "Muted rose and pine at sunrise.",
    ui: { bg: "#faf4ed", sidebar: "#f2e9e1", fg: "#4a4568", dim: "#575279", faint: "#625d82", accent: "#a6566d", accentText: "#ffffff", success: "#36704f", warning: "#90590a", danger: "#a83a52", info: "#245f77" },
    ansi: {
      black: "#4a4568", red: "#a83a52", green: "#36704f", yellow: "#8d5908", blue: "#245f77", magenta: "#7a4fa8", cyan: "#336b77", white: "#6d688c",
      brightBlack: "#625d82", brightRed: "#b4485f", brightGreen: "#3f7a59", brightYellow: "#99630e", brightBlue: "#2b6a84", brightMagenta: "#8559b4", brightCyan: "#3c7682", brightWhite: "#78739a",
    },
  },
  {
    id: "forest-light",
    name: "Forest Light",
    dark: false,
    note: "Sunlit greens on warm cream.",
    ui: { bg: "#fdf6e3", sidebar: "#f3eed8", fg: "#435056", dim: "#4f5c63", faint: "#5a676d", accent: "#5a7612", accentText: "#ffffff", success: "#2f7c52", warning: "#8a6000", danger: "#be3a34", info: "#2a729a" },
    ansi: {
      black: "#435056", red: "#be3a34", green: "#5a7612", yellow: "#8a6000", blue: "#2a729a", magenta: "#a64a72", cyan: "#2a7c60", white: "#6b7569",
      brightBlack: "#5a676d", brightRed: "#c84b44", brightGreen: "#64821a", brightYellow: "#966a06", brightBlue: "#327ea6", brightMagenta: "#b0547c", brightCyan: "#30876a", brightWhite: "#768073",
    },
  },
  {
    id: "snow",
    name: "Snow",
    dark: false,
    note: "Cool polar whites and quiet blues.",
    ui: { bg: "#eceff4", sidebar: "#e3e7ee", fg: "#2e3440", dim: "#3b4252", faint: "#4c566a", accent: "#4a6c98", accentText: "#ffffff", success: "#46713a", warning: "#875a00", danger: "#ab3842", info: "#36707f" },
    ansi: {
      black: "#2e3440", red: "#ab3842", green: "#46713a", yellow: "#855a00", blue: "#4a6c98", magenta: "#84547e", cyan: "#36707f", white: "#5f687a",
      brightBlack: "#4c566a", brightRed: "#b54550", brightGreen: "#4f7c42", brightYellow: "#8f6304", brightBlue: "#5476a2", brightMagenta: "#8f5f89", brightCyan: "#3e7a8a", brightWhite: "#687286",
    },
  },
  {
    id: "hc-light",
    name: "High Contrast Light",
    dark: false,
    note: "Maximum readability: black on white.",
    ui: { bg: "#ffffff", sidebar: "#f4f4f4", fg: "#000000", dim: "#1c1c1c", faint: "#383838", accent: "#a33a10", accentText: "#ffffff", success: "#006b22", warning: "#6e4600", danger: "#b00020", info: "#0040a0" },
    ansi: {
      black: "#000000", red: "#b00020", green: "#006b22", yellow: "#6e4600", blue: "#0040b0", magenta: "#8a1a8a", cyan: "#00606e", white: "#4a4a4a",
      brightBlack: "#383838", brightRed: "#c4002a", brightGreen: "#00752a", brightYellow: "#7a4e00", brightBlue: "#0049c4", brightMagenta: "#97249a", brightCyan: "#006a7a", brightWhite: "#555555",
    },
    minContrast: 7,
    over: { border: "#8a8a8a", "border-strong": "#5c5c5c", "bg-hover": "#e6e6e6", "bg-active": "#d6d6d6", "bg-active-hover": "#c8c8c8" },
  },
];

export const DEFAULT_DARK = "claude";
export const DEFAULT_LIGHT = "claude-light";

export function themeById(id: string | null | undefined): ThemeDef | undefined {
  return THEMES.find((t) => t.id === id);
}
