// Which group a chat belongs to, and the one order used everywhere: the sidebar,
// ⌘1–9, next/previous chat, the Inbox and search. Pure: no DOM, so it can be tested.

export type Group = "needs" | "working" | "ready" | "ended";

export const GROUPS: Group[] = ["needs", "working", "ready", "ended"];

export const GROUP_LABEL: Record<Group, string> = {
  needs: "NEEDS YOU",
  working: "WORKING",
  ready: "READY",
  ended: "ENDED",
};

export interface Groupable {
  status: "running" | "waiting" | "done" | "idle" | null;
  exited: boolean;
  /** Restored after a restart and not started yet ("Paused"). */
  asleep?: boolean;
  unread: boolean;
  perm?: boolean;
  blocked?: string | null;
}

export function chatGroup(c: Groupable): Group {
  if (c.perm || (!c.exited && c.status === "waiting") || (c.unread && c.status === "done") || c.blocked) return "needs";
  if (c.asleep) return "ready";
  if (c.exited) return "ended";
  if (c.status === "running") return "working";
  return "ready";
}

/** Stable sort by group; inside a group the original (creation) order stays,
 *  so rows only move when their state really changes. */
export function byGroup<T>(items: T[], group: (t: T) => Group): T[] {
  const rank = (t: T) => GROUPS.indexOf(group(t));
  return items
    .map((t, i) => ({ t, i, r: rank(t) }))
    .sort((a, b) => a.r - b.r || a.i - b.i)
    .map((x) => x.t);
}

// ---------------------------------------------------------------- search

/** Lowercase, without accents, so "café" matches "cafe". */
export function fold(s: string): string {
  return s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase();
}

export interface Searchable {
  name: string;
  projectName: string;
  /** Step, summary or last words: matched, ranked lower than the name. */
  text?: string | null;
  /** Lower first: open chats before saved ones. */
  rank: number;
  mtimeMs: number;
}

/** Every word must appear somewhere; better matches first. Literal matching
 *  only (no regular expressions from the user). */
export function search<T extends Searchable>(items: T[], query: string, limit = 50): T[] {
  const words = fold(query).split(/\s+/).filter(Boolean).slice(0, 8);
  if (!words.length) return [];
  const scored: { t: T; s: number }[] = [];
  for (const t of items) {
    const name = fold(t.name);
    const proj = fold(t.projectName);
    const text = fold(t.text ?? "");
    let s = 0;
    let ok = true;
    for (const w of words) {
      if (name.startsWith(w) || name.includes(` ${w}`)) s += 0;
      else if (name.includes(w)) s += 1;
      else if (proj.includes(w)) s += 2;
      else if (text.includes(w)) s += 3;
      else {
        ok = false;
        break;
      }
    }
    if (ok) scored.push({ t, s });
  }
  scored.sort((a, b) => a.s - b.s || a.t.rank - b.t.rank || b.t.mtimeMs - a.t.mtimeMs);
  return scored.slice(0, limit).map((x) => x.t);
}

// ---------------------------------------------------------------- folds

const FOLD_KEY = "deck.fold.v1";

/** Folded sections, remembered between launches. Ended chats and history start folded. */
export function folded(key: string): boolean {
  try {
    const v = (JSON.parse(localStorage.getItem(FOLD_KEY) ?? "{}") as Record<string, unknown>)[key];
    return typeof v === "boolean" ? v : key === "ended" || key === "history" || key.startsWith("inbox-ended:");
  } catch {
    return true;
  }
}

export function setFolded(key: string, v: boolean) {
  try {
    const all = JSON.parse(localStorage.getItem(FOLD_KEY) ?? "{}") as Record<string, boolean>;
    all[key] = v;
    // Keep it small: forget the oldest keys.
    const keys = Object.keys(all);
    for (const k of keys.slice(0, Math.max(0, keys.length - 200))) delete all[k];
    localStorage.setItem(FOLD_KEY, JSON.stringify(all));
  } catch {
    // Storage full or blocked: folding still works for this run.
  }
}

/** Markdown as one plain line for a row: no code fences, backticks, stars,
 *  headings, quotes, list markers or link targets. Words with - or _ stay intact. */
export function plainLine(s: string): string {
  return s
    .replace(/```[a-zA-Z0-9_+-]*\n?/g, " ")
    .replace(/`([^`\n]*)`/g, "$1")
    .replace(/!?\[([^\]\n]*)\]\([^)\n]*\)/g, "$1")
    .replace(/(\*\*|__)(?=\S)([\s\S]*?\S)\1/g, "$2")
    .replace(/(^|[\s(])[*_](?=\S)([^*_\n]*?\S)[*_](?=[\s).,:;!?]|$)/g, "$1$2")
    .replace(/^\s{0,3}(#{1,6}\s+|>\s?|[-*+]\s+|\d+[.)]\s+)/gm, "")
    .replace(/`/g, "")
    .replace(/\s+/g, " ")
    .trim();
}
