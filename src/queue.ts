// "Up next": tasks lined up for a chat. The next one is sent only when Claude
// finishes, hasn't asked something, and (optionally) the proof check passes.
import { h } from "./dom";
import type { ChatSummary } from "./review";
import { proofLabel } from "./trust";
import { openUnsaid, seriousUnsaid, unsaidText } from "./unsaid";

export const MAX_QUEUE = 20;

export interface QueueView {
  items: string[];
  gate: boolean;
  /** Why the queue stopped, if it did. */
  blocked: string | null;
  /** Claude is finished or idle, so the next task can be sent by hand. */
  ready: boolean;
  /** Live status is on; without it Deck can't tell when Claude finishes. */
  live: boolean;
}

export interface QueueActions {
  add(text: string): void;
  remove(i: number, text: string): void;
  setGate(on: boolean): void;
  sendNext(): void;
}

/** Why the next task must not be sent automatically; null if it may be. */
export function holdReason(s: ChatSummary, gate: boolean, dismissed: Set<string>): string | null {
  const reply = s.lastAssistant ?? "";
  if (/^API Error|\bhit your .*limit/i.test(reply)) return "Claude stopped with an error or a usage limit";
  if (s.asksQuestion || /\bplease confirm\b|\bwaiting for (your|you)\b/i.test(reply)) return "Claude asked you a question";
  const bad = gate && seriousUnsaid(openUnsaid(s.unsaid, s.updatedMs, dismissed));
  if (bad) return `Claude didn't mention: ${unsaidText(bad)}`;
  if (gate && s.proof.verdict !== "passed" && s.proof.verdict !== "idle") {
    return `Proof check: ${proofLabel(s.proof)?.text.toLowerCase() ?? "not passed"}`;
  }
  return null;
}

export function queueCard(q: QueueView, draft: { text: string }, a: QueueActions): HTMLElement {
  const card = h("div", "rv-card queue");
  card.appendChild(h("div", "rv-label", q.items.length ? `UP NEXT · ${q.items.length}` : "UP NEXT"));
  if (q.blocked && q.items.length) card.appendChild(h("div", "proof-claim", `Paused. ${q.blocked}.`));
  q.items.forEach((text, i) => {
    const row = card.appendChild(h("div", "queue-row"));
    row.appendChild(h("span", "num", String(i + 1)));
    row.appendChild(h("span", "grow", text)).title = text;
    const x = row.appendChild(h("button", "icon", "×"));
    x.title = "Remove from the queue";
    x.onclick = () => a.remove(i, text);
  });
  const ta = card.appendChild(h("textarea", "desk-reply"));
  ta.rows = 1;
  ta.maxLength = 4000;
  ta.dataset.queue = "1";
  ta.placeholder = q.items.length ? "Add another task…  (Enter to add)" : "Next task for this chat…  (Enter to add)";
  ta.value = draft.text;
  ta.disabled = q.items.length >= MAX_QUEUE;
  ta.oninput = () => (draft.text = ta.value);
  ta.onkeydown = (e) => {
    e.stopPropagation();
    if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
    e.preventDefault();
    const text = ta.value.trim();
    if (!text) return;
    draft.text = ta.value = "";
    a.add(text);
  };
  const gate = card.appendChild(h("label", "queue-gate"));
  const box = gate.appendChild(h("input"));
  box.type = "checkbox";
  box.checked = q.gate;
  box.onchange = () => a.setGate(box.checked);
  gate.append("Continue only if the proof check passes");
  if (!q.live) card.appendChild(h("div", "rv-dim", "Turn on live status (Setup, bottom left) so Deck knows when Claude is done."));
  if (q.items.length && q.ready) {
    const b = card.appendChild(h("button", "btn", q.blocked ? "Send next anyway" : "Send next now"));
    b.onclick = () => a.sendNext();
  }
  return card;
}
