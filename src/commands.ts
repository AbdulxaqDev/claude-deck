// Commands for Deck itself ("open project …", "inbox"), spoken or typed. The rules live in
// Rust (commands.rs); this file knows the lists, what each command looks like, and what the
// user taught. Nothing here can delete, close, allow or send anything.
import { invoke } from "@tauri-apps/api/core";

export interface Action {
  kind: "project" | "chat" | "newChat" | "page";
  id: string;
  name: string;
}

export type Outcome =
  | { kind: "do"; action: Action }
  | { kind: "choose"; heard: string; actions: Action[] }
  | { kind: "refused"; word: string }
  | { kind: "unknown"; heard: string };

export interface Named {
  id: string;
  name: string;
  /** Shown next to the name, e.g. the project of a chat. */
  sub?: string;
}

export interface Lists {
  projects: Named[];
  /** The likeliest first: the speech engine and the model only see the first 40. */
  chats: Named[];
}

const PAGES: Record<string, [icon: string, title: string]> = {
  inbox: ["inbox", "Inbox"],
  today: ["clock", "Today"],
  review: ["check", "Review changes"],
  system: ["monitor", "System monitor"],
  keys: ["keyboard", "Shortcuts"],
  themes: ["contrast", "Themes"],
  news: ["sparkle", "What's new"],
  dark: ["contrast", "Dark theme"],
  light: ["contrast", "Light theme"],
  next: ["chat", "Next chat"],
  previous: ["chat", "Previous chat"],
  attention: ["inbox", "Next chat that needs you"],
  sidebar: ["sidebar", "Show or hide the sidebar"],
};

export function describe(a: Action, lists: Lists): { icon: string; title: string; sub: string } {
  switch (a.kind) {
    case "project":
      return { icon: "folder", title: a.name, sub: "Open project" };
    case "chat": {
      const sub = lists.chats.find((c) => c.id === a.id)?.sub;
      return { icon: "chat", title: a.name, sub: sub ? `Open chat · ${sub}` : "Open chat" };
    }
    case "newChat":
      return { icon: "plus", title: a.name || "New chat", sub: a.name ? "Start a new chat" : "" };
    case "page": {
      const p = PAGES[a.id] ?? ["command", a.name];
      return { icon: p[0], title: p[1], sub: "" };
    }
  }
}

// ---------------------------------------------------------------- learned names
// "doll tag" → the project the user then picked. Stays on this Mac.
const KEY = "deck.commands.learned";
const MAX_LEARNED = 200;
type Learned = [heard: string, id: string][];

function learned(): Learned {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(v) ? v.filter((x): x is [string, string] => Array.isArray(x) && x.length === 2 && x.every((y) => typeof y === "string")) : [];
  } catch {
    return [];
  }
}

export function learn(heard: string, a: Action) {
  const said = heard.trim().toLowerCase();
  if ((a.kind !== "project" && a.kind !== "chat") || said.length < 3 || said.length > 80) return;
  const list = learned().filter(([h]) => h !== said);
  list.push([said, a.id]);
  try {
    localStorage.setItem(KEY, JSON.stringify(list.slice(-MAX_LEARNED)));
  } catch {
    /* full or blocked: it just isn't remembered */
  }
}

export function match(texts: string[], lists: Lists): Promise<Outcome> {
  const known = learned();
  const add = (l: Named[]) => l.map(({ id, name }) => ({ id, name, aliases: known.filter(([, i]) => i === id).map(([h]) => h) }));
  return invoke<Outcome>("command_match", { input: { texts, projects: add(lists.projects), chats: add(lists.chats) } });
}

/** The model's answer → commands. It answers with a name, which several chats may share. */
export function fromModel(action: string, value: string, lists: Lists): Action[] {
  const same = (s: string) => s.replace(/[_\s]+/g, " ").trim().toLowerCase();
  const pick = (kind: "project" | "chat", l: Named[]) =>
    l.filter((n) => same(n.name).slice(0, 60).trim() === same(value)).slice(0, 3).map((n): Action => ({ kind, id: n.id, name: n.name }));
  switch (action) {
    case "openProject":
      return pick("project", lists.projects);
    case "openChat":
      return pick("chat", lists.chats);
    case "newChat": {
      const name = value.trim().slice(0, 80);
      return name ? [{ kind: "newChat", id: "", name: name[0].toUpperCase() + name.slice(1) }] : [];
    }
    case "showPage":
    case "setTheme":
      return Object.prototype.hasOwnProperty.call(PAGES, value) ? [{ kind: "page", id: value, name: value }] : [];
    default:
      return [];
  }
}

/** "two", "the second one" → 1. Null = something else was said. */
export function ordinal(texts: string[]): number | "cancel" | null {
  const N: Record<string, number> = { "1": 0, yes: 0, yeah: 0, yep: 0, one: 0, won: 0, first: 0, "1st": 0, "2": 1, two: 1, to: 1, too: 1, second: 1, "2nd": 1, "3": 2, three: 2, tree: 2, third: 2, "3rd": 2 };
  for (const t of texts) {
    const w = t.toLowerCase().replace(/[^a-z0-9 ]/g, "").split(" ").filter((x) => x && !["the", "number", "option", "one"].includes(x));
    if (!w.length && /\bone\b/i.test(t)) return 0;
    if (w.length !== 1) continue;
    if (["cancel", "no", "none", "nothing", "stop", "close"].includes(w[0])) return "cancel";
    if (w[0] in N) return N[w[0]];
  }
  return null;
}
