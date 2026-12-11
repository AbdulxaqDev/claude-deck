// Auto-update from GitHub Releases (tauri-plugin-updater; signed artifacts).
import { check, type Update } from "@tauri-apps/plugin-updater";

export type UpdateState =
  | { kind: "none" }
  | { kind: "available"; version: string }
  | { kind: "downloading"; version: string; percent: number | null }
  | { kind: "installed"; version: string } // waiting for a restart
  | { kind: "error"; version: string; message: string };

const FIRST_CHECK_MS = 5_000;
const CHECK_EVERY_MS = 6 * 60 * 60 * 1000;

export class Updater {
  state: UpdateState = { kind: "none" };
  private update: Update | null = null;
  private dismissed: string | null = null;
  private busy = false;

  constructor(private onChange: () => void) {}

  start() {
    window.setTimeout(() => void this.check(false), FIRST_CHECK_MS);
    window.setInterval(() => void this.check(false), CHECK_EVERY_MS);
  }

  private set(s: UpdateState) {
    this.state = s;
    this.onChange();
  }

  /** Returns the available version, or null when up to date. Throws only if `manual`. */
  async check(manual: boolean): Promise<string | null> {
    if (this.busy || this.state.kind === "downloading" || this.state.kind === "installed") {
      return this.state.kind === "none" ? null : (this.state as { version: string }).version;
    }
    this.busy = true;
    try {
      const u = await check();
      if (!u) {
        this.update = null;
        if (this.state.kind !== "none") this.set({ kind: "none" });
        return null;
      }
      this.update = u;
      if (manual) this.dismissed = null;
      if (this.dismissed !== u.version) this.set({ kind: "available", version: u.version });
      return u.version;
    } catch (e) {
      if (manual) throw e;
      return null; // automatic checks fail silently (offline, rate limits, …)
    } finally {
      this.busy = false;
    }
  }

  dismiss() {
    if (this.state.kind === "available" || this.state.kind === "error") {
      this.dismissed = this.state.version;
      this.set({ kind: "none" });
    }
  }

  /** Download + install. Resolves true when the new version is installed. */
  async downloadAndInstall(): Promise<boolean> {
    const u = this.update;
    if (!u) return false;
    let total = 0;
    let got = 0;
    this.set({ kind: "downloading", version: u.version, percent: null });
    try {
      await u.downloadAndInstall((ev) => {
        if (ev.event === "Started") total = ev.data.contentLength ?? 0;
        else if (ev.event === "Progress") {
          got += ev.data.chunkLength;
          const percent = total ? Math.min(100, Math.round((got / total) * 100)) : null;
          if (this.state.kind === "downloading" && this.state.percent !== percent) {
            this.set({ kind: "downloading", version: u.version, percent });
          }
        }
      });
      this.set({ kind: "installed", version: u.version });
      return true;
    } catch (e) {
      this.set({ kind: "error", version: u.version, message: String(e) });
      return false;
    }
  }
}
