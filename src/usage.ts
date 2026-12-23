// Usage limits (weekly and 5-hour) as two thin lines across the top of the app,
// and the model + effort of the chat in view. The numbers come from Claude Code's
// status line in Deck's chats (see claude-deck-hook.sh), or at start from Claude
// Code's own cache. Nothing is estimated: unknown stays hidden.

export interface Limit {
  used: number;
  /** Unix seconds; 0 when unknown. */
  resetsAt: number;
}

export interface Usage {
  fiveHour: Limit | null;
  sevenDay: Limit | null;
  effort: string | null;
  model: string | null;
}

const perChat = new Map<string, { model: string | null; effort: string | null }>();
let limits: { fiveHour: Limit | null; sevenDay: Limit | null; atMs: number } | null = null;

/** A chat's status line reported. */
export function noteUsage(chatId: string, u: Usage) {
  const prev = perChat.get(chatId);
  perChat.set(chatId, { model: u.model ?? prev?.model ?? null, effort: u.effort ?? prev?.effort ?? null });
  // Limits are for the whole account: the newest report wins.
  if (u.fiveHour || u.sevenDay) limits = { fiveHour: u.fiveHour, sevenDay: u.sevenDay, atMs: Date.now() };
}

/** Claude Code's cached numbers, until a chat reports. */
export function noteCached(u: Usage) {
  if (!limits && (u.fiveHour || u.sevenDay)) limits = { fiveHour: u.fiveHour, sevenDay: u.sevenDay, atMs: 0 };
}

export function chatModel(chatId: string) {
  return perChat.get(chatId) ?? null;
}

/** "claude-opus-5-5" → "Opus 5.5", "claude-sonnet-4-5-20250929" → "Sonnet 4.5". */
export function modelName(id: string): string {
  const m = /^claude-([a-z]+)-(\d{1,2})(?:-(\d{1,2}))?(?:-\d{6,8})?(\[1m\])?$/.exec(id);
  if (!m) return id;
  return `${m[1][0].toUpperCase()}${m[1].slice(1)} ${m[2]}${m[3] ? `.${m[3]}` : ""}${m[4] ? " 1M" : ""}`;
}

function until(sec: number): string {
  const ms = sec * 1000 - Date.now();
  if (ms <= 0) return "now";
  const m = Math.round(ms / 60000);
  if (m < 60) return `in ${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `in ${h}h ${m % 60}m`;
  return new Date(sec * 1000).toLocaleString(undefined, { weekday: "short", hour: "numeric", minute: "2-digit" });
}

const level = (p: number) => (p >= 90 ? "bad" : p >= 70 ? "warn" : "good");

/** Paint the two lines (weekly on top, 5-hour below). Hidden while unknown. */
export function renderLimits(root: HTMLElement) {
  const rows: [string, string, Limit | null][] = [
    ["w", "Weekly", limits?.sevenDay ?? null],
    ["f", "5-hour", limits?.fiveHour ?? null],
  ];
  root.hidden = !rows.some(([, , l]) => l);
  if (root.hidden) return;
  const now = Date.now() / 1000;
  const tips: string[] = [];
  for (const [cls, label, l] of rows) {
    const line = root.querySelector<HTMLElement>(`.lim-${cls}`)!;
    line.hidden = !l;
    if (!l) continue;
    // After the reset time the window starts again from zero.
    const used = l.resetsAt && l.resetsAt < now ? 0 : Math.max(0, Math.min(100, l.used));
    const fill = line.firstElementChild as HTMLElement;
    fill.style.transform = `scaleX(${used / 100})`;
    line.dataset.level = level(used);
    tips.push(`${label} limit: ${Math.round(used)}% used${l.resetsAt ? `, resets ${until(l.resetsAt)}` : ""}`);
  }
  const age = limits?.atMs ? Math.round((Date.now() - limits.atMs) / 60000) : null;
  tips.push(age === null ? "From Claude Code's last check" : age < 1 ? "Updated just now" : `Updated ${age}m ago`);
  root.title = tips.join("\n");
  root.setAttribute("aria-label", tips.join(". "));
}

/** "Opus 5.5 · high" for the chat in view; hidden when unknown. */
export function renderModel(el: HTMLElement, chatId: string | null) {
  const info = chatId ? perChat.get(chatId) : null;
  el.hidden = !info?.model;
  if (!info?.model) return;
  el.textContent = [modelName(info.model), info.effort].filter(Boolean).join(" · ");
  el.title = `Model: ${info.model}${info.effort ? `\nEffort: ${info.effort}` : ""}\nChange with /model and /effort in the chat`;
}
