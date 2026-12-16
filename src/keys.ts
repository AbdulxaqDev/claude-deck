// The Shortcuts page (⌘/), drawn from the single list in shortcuts.ts.
import { h } from "./dom";
import { SHORTCUT_GROUPS, type Shortcut } from "./shortcuts";

function keycaps(s: Shortcut): HTMLElement {
  const box = h("span", "keys");
  s.keys.forEach((combo, i) => {
    if (i) box.appendChild(h("span", "keys-or", s.sep ?? "or"));
    const g = box.appendChild(h("span", "combo"));
    for (const k of combo) g.appendChild(h("kbd", `key${k.length > 2 ? " wide" : ""}`, k));
  });
  return box;
}

export function shortcutsPage(openThemes: () => void): HTMLElement {
  const page = h("div", "desk keys-page");
  page.appendChild(h("h1", undefined, "Keyboard shortcuts"));
  const sub = page.appendChild(h("p", "desk-sub"));
  sub.append("You never need these: every action is also a click away. They just make you faster. ");
  sub.append("Most are also in the menu bar, so you can look them up there.");
  const grid = page.appendChild(h("div", "keys-grid"));
  for (const g of SHORTCUT_GROUPS) {
    const sec = grid.appendChild(h("section", "keys-group"));
    sec.appendChild(h("div", "desk-sec", g.title.toUpperCase()));
    if (g.note) sec.appendChild(h("p", "keys-note", g.note));
    const list = sec.appendChild(h("div", "keys-list"));
    for (const s of g.items) {
      const row = list.appendChild(h("div", "keys-row"));
      const text = row.appendChild(h("div", "keys-text"));
      text.appendChild(h("div", "keys-label", s.label));
      if (s.hint) text.appendChild(h("div", "keys-hint", s.hint));
      row.appendChild(keycaps(s));
    }
  }
  const foot = page.appendChild(h("p", "desk-sub keys-foot"));
  foot.append("⌘ is the Command key, ⇧ Shift, ⌥ Option, ⌃ Control. Looking for colors? ");
  const t = foot.appendChild(h("button", "link", "Open Themes"));
  t.type = "button";
  t.onclick = openThemes;
  return page;
}
