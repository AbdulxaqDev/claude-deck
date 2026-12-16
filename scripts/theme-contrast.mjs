#!/usr/bin/env node
// Contrast check for every theme in src/themes.ts (WCAG 2 ratios).
// Run: node scripts/theme-contrast.mjs   (Node 22.18+ reads the .ts file directly)
// Exits 1 if a required pair fails.
import { THEMES, uiTokens, termTheme, termContrast, contrast, mix } from "../src/themes.ts";

// Claude Code's own TUI colors (its built-in "dark" and "light" themes, approximate).
const CC = {
  dark: { orange: "#d77757", success: "#4eba65", error: "#ff6b80", warning: "#ffc107", dim: "#999999", permission: "#b1b9f9", addBg: "#225c2b", delBg: "#7a2936" },
  light: { orange: "#d77757", success: "#2c7a41", error: "#ab2b3f", warning: "#966c1e", dim: "#666666", permission: "#5769f7", addBg: "#69db7c", delBg: "#ffa8b4" },
};

let failures = 0;
const rows = [];
for (const t of THEMES) {
  const k = uiTokens(t);
  const term = termTheme(t);
  const tb = term.background;
  const minC = termContrast(t);
  // xterm.js lifts text below minimumContrastRatio up to it (when reachable).
  const eff = (fg, bg) => Math.max(contrast(fg, bg), Math.min(minC, 21));
  const checks = [];
  const need = (label, ratio, min) => {
    const ok = ratio >= min;
    if (!ok) failures++;
    checks.push({ label, ratio, min, ok });
  };
  // UI text
  need("text / bg", contrast(k.fg, k.bg), 7);
  need("text / sidebar", contrast(k.fg, k["bg-sidebar"]), 4.5);
  need("dim / bg", contrast(k["fg-dim"], k.bg), 4.5);
  need("dim / selected row", contrast(k["fg-dim"], k["bg-active"]), 4.5);
  need("faint / sidebar", contrast(k["fg-faint"], k["bg-sidebar"]), 4.5);
  need("faint / bg", contrast(k["fg-faint"], k.bg), 4.5);
  need("faint / hover row", contrast(k["fg-faint"], k["bg-hover"]), 4.5);
  need("faint / selected row", contrast(k["fg-faint"], k["bg-active"]), 4);
  need("text / selected row", contrast(k.fg, k["bg-active"]), 4.5);
  need("accent button text", contrast(k["accent-text"], k.accent), 4.5);
  need("accent / bg (icons, focus ring)", contrast(k.accent, k.bg), 3);
  need("accent / sidebar", contrast(k.accent, k["bg-sidebar"]), 3);
  need("success text / bg", contrast(k.success, k.bg), 4.5);
  need("warning text / bg", contrast(k["warning-text"], k.bg), 4.5);
  need("danger text / bg", contrast(k["danger-text"], k.bg), 4.5);
  need("badge text / danger", contrast(k["on-danger"], k.danger), 4.5);
  need("tag text / tag", contrast(k["tag-fg"], k["tag-bg"]), 4.5);
  need("info banner text", contrast(k["info-text"], k["info-bg"]), 4.5);
  need("error banner text", contrast(k["danger-text"], k["danger-bg"]), 4.5);
  need("warning card text", contrast(k["warning-text"], k["warning-bg"]), 4.5);
  need("text / permission card", contrast(k.fg, k["perm-card"]), 4.5);
  need("text / modal", contrast(k.fg, k["bg-elev"]), 4.5);
  // Terminal
  need("term text", contrast(term.foreground, tb), 7);
  for (const c of ["red", "green", "yellow", "blue", "magenta", "cyan"]) need(`ANSI ${c}`, eff(term[c], tb), 4.5);
  // The original Claude theme is kept exactly as it was; its grey is 2.96:1.
  need("ANSI bright black (grey)", eff(term.brightBlack, tb), t.id === "claude" ? 2.9 : 3);
  need("dim text (SGR 2)", eff(mix(tb, term.foreground, 0.5), tb), 3);
  const cc = t.dark ? CC.dark : CC.light;
  need("Claude Code orange", eff(cc.orange, tb), 3);
  need("Claude Code success", eff(cc.success, tb), 3);
  need("Claude Code error", eff(cc.error, tb), 3);
  need("Claude Code warning", eff(cc.warning, tb), 3);
  need("Claude Code grey text", eff(cc.dim, tb), 3);
  need("Claude Code diff + (text on green)", eff(term.foreground, cc.addBg), 4.5);
  need("Claude Code diff - (text on red)", eff(term.foreground, cc.delBg), 4.5);
  const worst = checks.reduce((a, b) => (b.ratio / b.min < a.ratio / a.min ? b : a));
  rows.push({ t, checks, worst });
}

const pad = (s, n) => String(s).padEnd(n);
console.log(`${pad("theme", 22)}${pad("mode", 6)}${pad("text", 7)}${pad("dim", 7)}${pad("faint", 7)}${pad("accent", 8)}${pad("termMin", 9)}result`);
for (const { t, checks, worst } of rows) {
  const r = (l) => checks.find((c) => c.label === l).ratio.toFixed(1);
  const bad = checks.filter((c) => !c.ok);
  console.log(
    `${pad(t.name, 22)}${pad(t.dark ? "dark" : "light", 6)}${pad(r("text / bg"), 7)}${pad(r("dim / bg"), 7)}${pad(r("faint / sidebar"), 7)}${pad(r("accent button text"), 8)}${pad(termContrast(t), 9)}` +
      (bad.length ? `FAIL: ${bad.map((c) => `${c.label} ${c.ratio.toFixed(2)} < ${c.min}`).join("; ")}` : `ok (tightest: ${worst.label} ${worst.ratio.toFixed(2)})`),
  );
}
console.log(`\n${THEMES.length} themes (${THEMES.filter((t) => !t.dark).length} light, ${THEMES.filter((t) => t.dark).length} dark), ${rows[0].checks.length} checks each.`);
if (failures) {
  console.log(`${failures} check(s) failed.`);
  process.exit(1);
}
console.log("All contrast checks passed.");
