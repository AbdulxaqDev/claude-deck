// Proof check (did the tests really pass?) and collisions (two chats changing
// the same file). Verdicts come from Rust; this renders and explains them.

import { clickable, h, quoted } from "./dom";

export type Verdict = "idle" | "unchecked" | "failed" | "stale" | "unclear" | "noTests" | "passed";

export interface Check {
  kind: "test" | "build" | "types" | "lint";
  command: string;
  outcome: "passed" | "failed" | "unclear";
  passed: number | null;
  tsMs: number | null;
  stale: boolean;
}

export interface Proof {
  verdict: Verdict;
  checks: Check[];
  claimsPass: boolean;
}

type Tone = "good" | "warn" | "bad";

const KIND = { test: "Tests", build: "Build", types: "Types", lint: "Lint" } as const;

/** Short label for a verdict; null when there is nothing to prove. */
export function proofLabel(p: Proof): { text: string; tone: Tone } | null {
  const n = p.checks.find((c) => c.kind === "test")?.passed;
  const failed = p.checks.find((c) => c.outcome === "failed" && !c.stale);
  switch (p.verdict) {
    case "idle":
      return null;
    case "passed":
      return { text: n ? `${n} test${n === 1 ? "" : "s"} passed` : "Tests passed", tone: "good" };
    case "failed":
      return { text: `${KIND[failed?.kind ?? "test"]} failed`, tone: "bad" };
    case "stale":
      return { text: "Changed since last check", tone: "warn" };
    case "noTests":
      return { text: "No tests run", tone: "warn" };
    case "unclear":
      return { text: "Result unclear", tone: "warn" };
    case "unchecked":
      return { text: "Not tested", tone: "warn" };
  }
}

export const proofTone = (p: Proof): Tone | undefined => proofLabel(p)?.tone;

const EXPLAIN: Record<Verdict, string> = {
  idle: "",
  passed: "Tests passed after this chat's last code change.",
  failed: "The latest check failed.",
  stale: "The code changed after the last check, so that result no longer counts.",
  noTests: "Other checks passed, but no tests were run.",
  unclear: "A check ran, but the record doesn't show whether it passed.",
  unchecked: "This chat changed code without running any tests, build or lint.",
};

export const PROVE_REQUEST =
  "Please verify your work now: run the relevant tests (and the build or type check if there is one) " +
  "for everything you changed, as plain commands without piping the output. " +
  "Fix what fails, then report the exact commands and their results. If something can't be tested, say so.";

export function proofChip(p: Proof): HTMLElement | null {
  const l = proofLabel(p);
  if (!l) return null;
  const chip = h("span", `proof-chip ${l.tone}`, l.text);
  chip.title = EXPLAIN[p.verdict];
  return chip;
}

/** True when the reply says tests pass but the record doesn't back it up. */
export const unproven = (p: Proof) => p.claimsPass && p.verdict !== "passed" && p.verdict !== "idle";

/** `others`: chats that changed code in the project after these tests passed. */
export function proofCard(p: Proof, others: string[], prove: (() => void) | null): HTMLElement | null {
  const l = proofLabel(p);
  if (!l) return null;
  const card = h("div", `rv-card proof ${l.tone}`);
  const top = card.appendChild(h("div", "proof-top"));
  top.appendChild(h("span", "rv-label", "PROOF"));
  top.appendChild(proofChip(p)!);
  if (unproven(p)) card.appendChild(h("div", "proof-claim", "Claude says the tests pass, but the record doesn't prove it."));
  card.appendChild(h("div", "rv-text", EXPLAIN[p.verdict]));
  if (others.length) {
    card.appendChild(h("div", "proof-claim", `Since then, ${others.map((n) => `“${n}”`).join(" and ")} changed code in this project. Test again to be sure.`));
  }
  for (const c of p.checks) {
    const row = card.appendChild(h("div", `proof-row ${c.stale ? "stale" : c.outcome}`));
    row.appendChild(h("span", "mark", c.stale ? "↻" : { passed: "✓", failed: "✕", unclear: "?" }[c.outcome]));
    row.appendChild(h("span", "kind", KIND[c.kind]));
    const cmd = row.appendChild(h("code", undefined, c.command));
    cmd.title = c.command;
    row.appendChild(h("span", "what", c.stale ? "outdated" : c.outcome));
  }
  if (prove && (p.verdict !== "passed" || others.length)) {
    const b = card.appendChild(h("button", "btn", "Ask Claude to prove it"));
    b.title = PROVE_REQUEST;
    b.onclick = prove;
  }
  return card;
}

/** How a project's recent chats really ended, for the start page. */
export function pastCard(items: { key: string; title: string; proof: Proof }[], open: (key: string) => void): HTMLElement | null {
  const worked = items.filter((i) => i.proof.verdict !== "idle");
  if (!worked.length) return null;
  const doubtful = worked.filter((i) => unproven(i.proof)).length;
  const good = worked.filter((i) => i.proof.verdict === "passed").length;
  const card = h("div", "past");
  card.appendChild(
    h(
      "div",
      "past-head",
      doubtful
        ? `In ${doubtful} of your last ${worked.length} coding chats, Claude said tests pass but the record doesn't prove it.`
        : `${good} of your last ${worked.length} coding chats ended with passing tests.`,
    ),
  );
  for (const i of worked) {
    const row = card.appendChild(h("div", "past-row"));
    row.appendChild(h("span", "label", i.title));
    row.appendChild(proofChip(i.proof)!);
    row.title = EXPLAIN[i.proof.verdict];
    clickable(row, i.key, () => open(i.key));
  }
  return card;
}

// ---------------------------------------------------------------- collisions
export interface Toucher {
  id: string;
  name: string;
  projectName: string;
  canSend: boolean;
  files: { path: string; rel: string | null; lastMs?: number | null }[];
}

export interface Collision {
  keys: string[];
  /** Two or more chats; each shares at least one of `files` with another. */
  chats: Toucher[];
  files: string[];
}

const RECENT = 60 * 60e3;

const doneKey = (a: Toucher, b: Toucher, path: string) => [...[a.id, b.id].sort(), path].join("|");

/** Groups of open chats that changed the same files within the last hour,
 *  without the files already dealt with (see `settle`). Chats linked by shared
 *  files form one group, so 5 chats on one file give one warning, not 10. */
export function findCollisions(chats: Toucher[], done: Set<string>, now = Date.now()): Collision[] {
  const recent = chats.map((c) => new Map(c.files.filter((f) => f.lastMs && now - f.lastMs < RECENT).map((f) => [f.path, f])));
  const parent = chats.map((_, i) => i);
  const root = (i: number): number => (parent[i] === i ? i : (parent[i] = root(parent[i])));
  const keys = new Map<number, string[]>();
  const files = new Map<number, Set<string>>();
  const pairs: [number, number, string[], string[]][] = [];
  for (let i = 0; i < chats.length; i++) {
    for (let j = i + 1; j < chats.length; j++) {
      const shared = [...recent[i].values()].filter((f) => recent[j].has(f.path) && !done.has(doneKey(chats[i], chats[j], f.path)));
      if (!shared.length) continue;
      pairs.push([i, j, shared.map((f) => doneKey(chats[i], chats[j], f.path)), shared.map((f) => f.rel ?? f.path)]);
      parent[root(j)] = root(i);
    }
  }
  for (const [i, , k, f] of pairs) {
    const r = root(i);
    keys.set(r, [...(keys.get(r) ?? []), ...k]);
    files.set(r, new Set([...(files.get(r) ?? []), ...f]));
  }
  return [...keys.keys()].map((r) => ({
    keys: keys.get(r)!,
    chats: chats.filter((_, i) => root(i) === r && pairs.some(([a, b]) => a === i || b === i)),
    files: [...files.get(r)!].sort(),
  }));
}

/** Don't warn about these files for these chats again. */
export function settle(c: Collision, done: Set<string>) {
  for (const k of c.keys) done.add(k);
}

export function collisionMessage(others: string[], files: string[]): string {
  const who = others.length === 1 ? `the chat ${quoted(others[0])} is` : `the chats ${others.map(quoted).join(", ")} are`;
  return (
    `Heads-up (via Claude Deck): ${who} working in the same folder and also changed: ${files.slice(0, 20).map(quoted).join(", ")}. ` +
    "Re-read these files before you edit them again, keep their changes, and don't revert work you didn't do. " +
    "If your changes conflict with theirs, stop and tell me."
  );
}
