// Tiny DOM helpers shared by the views.

export function h<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

/** Make a non-button element work with mouse, keyboard and VoiceOver. `key`
 *  identifies it across rebuilds, so focus can be restored. */
export function clickable(el: HTMLElement, key: string, fn: (e: Event) => void) {
  el.setAttribute("role", "button");
  el.tabIndex = 0;
  el.dataset.key = key;
  el.onclick = fn;
  el.onkeydown = (e) => {
    if (e.target !== el || (e.key !== "Enter" && e.key !== " ")) return;
    e.preventDefault();
    fn(e);
  };
}

/** Rebuild part of the page without losing keyboard focus on a `clickable`. */
export function keepFocus(root: HTMLElement, rebuild: () => void) {
  const a = document.activeElement as HTMLElement | null;
  const key = a && root.contains(a) ? a.dataset.key : undefined;
  rebuild();
  if (key) root.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`)?.focus();
}

/** A collapsible whose open state survives rebuilds. */
export function remembered(det: HTMLDetailsElement, open: Set<string>, key: string) {
  det.open = open.has(key);
  det.ontoggle = () => {
    if (!det.isConnected) return;
    if (det.open) open.add(key);
    else open.delete(key);
  };
}

/** A file or package name from a project, safe to show and to quote in a message
 *  to Claude: one line, no invisible or text-reordering characters, not too long. */
export function safeName(name: string): string {
  // "@/path" in a message could attach that file.
  const s = name.replace(/(^|\s)@(?=[/~.])/g, "$1").replace(/[\p{C}\p{Zl}\p{Zp}`\u2800\u034f]+/gu, " ").replace(/\s+/g, " ").trim();
  return s.length > 80 ? `${s.slice(0, 40)}…${s.slice(-38)}` : s;
}

/** `name` quoted as data inside a message to Claude. */
export const quoted = (name: string) => `\`${safeName(name)}\``;
