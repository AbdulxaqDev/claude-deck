// Proof check (did the tests really pass?) and collisions (two chats changing
// the same file). Verdicts come from Rust; this renders and explains them.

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

function h<K extends keyof HTMLElementTagNameMap>(tag: K, cls?: string, text?: string): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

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

export function proofCard(p: Proof, prove: (() => void) | null): HTMLElement | null {
  const l = proofLabel(p);
  if (!l) return null;
  const card = h("div", `rv-card proof ${l.tone}`);
  const top = card.appendChild(h("div", "proof-top"));
  top.appendChild(h("span", "rv-label", "PROOF"));
  top.appendChild(proofChip(p)!);
  if (unproven(p)) card.appendChild(h("div", "proof-claim", "Claude says the tests pass, but the record doesn't prove it."));
  card.appendChild(h("div", "rv-text", EXPLAIN[p.verdict]));
  for (const c of p.checks) {
    const row = card.appendChild(h("div", `proof-row ${c.stale ? "stale" : c.outcome}`));
    row.appendChild(h("span", "mark", c.stale ? "↻" : { passed: "✓", failed: "✕", unclear: "?" }[c.outcome]));
    row.appendChild(h("span", "kind", KIND[c.kind]));
    const cmd = row.appendChild(h("code", undefined, c.command));
    cmd.title = c.command;
    row.appendChild(h("span", "what", c.stale ? "outdated" : c.outcome));
  }
  if (prove && p.verdict !== "passed") {
    const b = card.appendChild(h("button", "btn", "Ask Claude to prove it"));
    b.title = PROVE_REQUEST;
    b.onclick = prove;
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
  key: string;
  a: Toucher;
  b: Toucher;
  files: string[];
}

const RECENT = 60 * 60e3;

/** Pairs of open chats that both changed the same file within the last hour. */
export function findCollisions(chats: Toucher[], now = Date.now()): Collision[] {
  const recent = chats.map((c) => new Map(c.files.filter((f) => f.lastMs && now - f.lastMs < RECENT).map((f) => [f.path, f])));
  const out: Collision[] = [];
  for (let i = 0; i < chats.length; i++) {
    for (let j = i + 1; j < chats.length; j++) {
      const shared = [...recent[i].values()].filter((f) => recent[j].has(f.path)).map((f) => f.rel ?? f.path);
      if (shared.length) {
        shared.sort();
        out.push({ key: [chats[i].id, chats[j].id, ...shared].join("|"), a: chats[i], b: chats[j], files: shared });
      }
    }
  }
  return out;
}

export function collisionMessage(other: string, files: string[]): string {
  return (
    `Heads-up (via Claude Deck): the chat “${other}” is working in the same folder and also changed: ${files.slice(0, 20).join(", ")}. ` +
    "Re-read these files before you edit them again, keep its changes, and don't revert work you didn't do. " +
    "If your changes conflict with its changes, stop and tell me."
  );
}
