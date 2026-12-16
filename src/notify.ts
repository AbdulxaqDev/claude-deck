// macOS notifications while Claude Deck is in the background: a chat finished,
// asks something, wants permission, or stopped. One notification per chat and
// state change; changes that arrive together become one notification.

import { isPermissionGranted, onAction, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";
import { getCurrentWindow } from "@tauri-apps/api/window";

const KEY = "deck.notifications";
/** Changes that arrive within this time are sent together. */
const COLLECT_MS = 1500;

export type NoteKind = "done" | "question" | "permission" | "stopped";

interface Pending {
  title: string;
  body: () => string;
}

export class Notifier {
  /** What each chat was last notified about, so a state is told only once. */
  private told = new Map<string, NoteKind>();
  private pending = new Map<string, Pending>();
  private timer = 0;
  private allowed: Promise<boolean> | null = null;

  constructor(private open: (chatId: string) => void) {
    // A click on a notification: bring the window forward and show that chat.
    onAction((n) => {
      const id = n.notification?.extra?.chatId;
      const chatId = typeof id === "string" ? id : null;
      const w = getCurrentWindow();
      void w.unminimize().catch(() => {});
      void w.setFocus().catch(() => {});
      if (chatId) this.open(chatId);
    }).catch(() => {});
  }

  get enabled(): boolean {
    return localStorage.getItem(KEY) !== "off";
  }

  set enabled(on: boolean) {
    localStorage.setItem(KEY, on ? "on" : "off");
    if (!on) this.pending.clear();
  }

  /** The chat is working again (or gone): its next stop may notify again. */
  reset(chatId: string) {
    this.told.delete(chatId);
    this.pending.delete(chatId);
  }

  /** Tell the user about `chatId`, if the window is in the background. `body`
   *  is read when the notification is sent, so it can use fresher details. */
  note(chatId: string, kind: NoteKind, title: string, body: () => string) {
    if (!this.enabled || document.hasFocus()) return;
    if (this.told.get(chatId) === kind) return;
    this.told.set(chatId, kind);
    this.pending.set(chatId, { title, body });
    clearTimeout(this.timer);
    this.timer = window.setTimeout(() => void this.flush(), COLLECT_MS);
  }

  private permission(): Promise<boolean> {
    // Asked once, the first time a notification is needed.
    this.allowed ??= (async () => {
      if (await isPermissionGranted()) return true;
      return (await requestPermission()) === "granted";
    })().catch(() => false);
    return this.allowed;
  }

  private async flush() {
    const items = [...this.pending.entries()];
    this.pending.clear();
    if (!items.length || !this.enabled || document.hasFocus()) return;
    if (!(await this.permission())) {
      this.allowed = null; // the user may allow it later in System Settings
      return;
    }
    const clip = (s: string, n: number) => (s.length > n ? `${s.slice(0, n - 1)}…` : s);
    if (items.length === 1) {
      const [chatId, p] = items[0];
      sendNotification({ title: clip(p.title, 80), body: clip(p.body(), 160), extra: { chatId } });
      return;
    }
    sendNotification({
      title: `${items.length} chats changed`,
      body: clip(items.map(([, p]) => `${clip(p.title, 40)}: ${p.body()}`).join("\n"), 300),
      extra: { chatId: items[0][0] },
    });
  }
}
