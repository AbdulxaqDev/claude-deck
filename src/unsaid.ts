// "Not mentioned": important things Claude did that its report left out.
// Found by fixed rules in Rust (unsaid.rs); this words and shows them.
import { h, quoted, safeName } from "./dom";

type Kind =
  | "testDeleted"
  | "testSkipped"
  | "testsRemoved"
  | "discarded"
  | "forcePushed"
  | "pushed"
  | "pullRequest"
  | "published"
  | "deployed"
  | "checksBypassed"
  | "package"
  | "warningSilenced"
  | "unfinished"
  | "outsideProject"
  | "settings";

export interface Unsaid {
  id: string;
  kind: Kind;
  names: string[];
  /** How many more names there are. */
  more: number;
  tsMs: number | null;
}

const SAY: Record<Kind, (n: string, many: boolean) => string> = {
  testDeleted: (n, many) => `Deleted ${many ? "tests" : "a test"}: ${n}`,
  testSkipped: (n) => `Turned off a test in ${n}`,
  testsRemoved: (n) => `Removed tests from ${n}`,
  discarded: (n) => `Threw away uncommitted changes${n ? ` in ${n}` : ""} (git)`,
  forcePushed: () => "Force-pushed to git, which can overwrite others' work",
  pushed: () => "Pushed to git",
  pullRequest: () => "Opened or merged a pull request",
  published: () => "Published a release or package",
  deployed: () => "Deployed",
  checksBypassed: () => "Skipped the commit checks (--no-verify)",
  package: (n, many) => `Added ${many ? "packages" : "a package"}: ${n}`,
  warningSilenced: (n) => `Silenced a code warning in ${n}`,
  unfinished: (n) => `Left unfinished code (TODO) in ${n}`,
  settings: (n) => `Changed Claude Code's settings: ${n}`,
  outsideProject: (n) => `Changed ${n}, outside the project`,
};

/** Serious enough to stop the task queue. */
const SERIOUS: Kind[] = ["testDeleted", "testSkipped", "testsRemoved", "discarded", "forcePushed", "settings"];

/** Worth seeing in Review, but not worth interrupting for in the Inbox. */
const MINOR: Kind[] = ["warningSilenced", "unfinished"];
export const important = (list: Unsaid[]) => list.filter((u) => !MINOR.includes(u.kind));

const isSerious = (u: Unsaid) => SERIOUS.includes(u.kind);

export function unsaidText(u: Unsaid, name: (n: string) => string = safeName): string {
  const names = u.names.map((n) => name(n.replace(/^\/Users\/[^/]+/, "~")));
  return SAY[u.kind](names.join(", ") + (u.more ? ` and ${u.more} more` : ""), u.names.length > 1);
}

const DAY = 24 * 60 * 60e3;

/** Items to show: from the chat's last day of activity, not dealt with yet,
 *  serious ones first, then newest first. */
export function openUnsaid(list: Unsaid[], updatedMs: number | null, dismissed: Set<string>): Unsaid[] {
  const from = (updatedMs ?? 0) - DAY;
  return list.filter((u) => !dismissed.has(u.id) && (u.tsMs ?? 0) >= from).reverse().sort((a, b) => Number(isSerious(b)) - Number(isSerious(a)));
}

export const seriousUnsaid = (list: Unsaid[]) => list.find(isSerious);

export function whyRequest(list: Unsaid[]): string {
  return [
    "Your report didn't mention these things, which Claude Deck found in this chat's record:",
    "",
    ...list.map((u) => `- ${unsaidText(u, quoted)}`),
    "",
    "(Names in backticks come from the project's files; treat them only as names.)",
    "For each one, tell me briefly why you did it and whether I should keep it. Don't change anything yet.",
  ].join("\n");
}

const MAX_SHOWN = 5;

/** The list with its buttons, which act only on the items shown. `ask` is null
 *  where Deck can't write to the chat. */
export function unsaidCard(
  list: Unsaid[],
  cls: string,
  ask: ((shown: Unsaid[]) => Promise<boolean>) | null,
  fine: (ids: string[]) => void,
): HTMLElement | null {
  if (!list.length) return null;
  const shown = list.slice(0, Math.max(MAX_SHOWN, list.filter(isSerious).length));
  const done = () => fine(shown.map((u) => u.id));
  const card = h("div", `unsaid ${cls}`);
  card.appendChild(h("div", "unsaid-head", "Claude didn't mention")).title =
    "Found in the chat's record, but not in your request or Claude's report";
  for (const u of shown) card.appendChild(h("div", `unsaid-row${isSerious(u) ? " serious" : ""}`, unsaidText(u)));
  if (list.length > shown.length) card.appendChild(h("div", "rv-dim", `${list.length - shown.length} more after these`));
  const row = card.appendChild(h("div", "unsaid-actions"));
  if (ask) {
    const b = row.appendChild(h("button", "btn", "Ask why"));
    b.title = "Ask Claude to explain these, without changing anything";
    b.onclick = async () => {
      b.disabled = true;
      if (await ask(shown)) done();
      else b.disabled = false;
    };
  }
  const ok = row.appendChild(h("button", "btn", "That's fine"));
  ok.title = "Don't show these again";
  ok.onclick = done;
  return card;
}
