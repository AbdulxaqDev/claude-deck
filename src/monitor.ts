// System monitor: a small live strip in the sidebar and a full "System" page.
// Samples come from Rust (sysmon.rs) about once a second, and only while the
// strip or the page is on screen and the window is visible. All text from the
// system (process names) goes through textContent.

import "./monitor.css";
import { invoke } from "@tauri-apps/api/core";
import { clickable, h } from "./dom";

export interface Snapshot {
  chip: string;
  logicalCores: number;
  perfCores: number;
  effCores: number;
  gpuCores: number | null;
  cpu: { total: number; user: number; system: number; cores: number[] } | null;
  mem: {
    total: number;
    used: number;
    app: number;
    wired: number;
    compressed: number;
    cached: number;
    pressure: number | null;
    level: "normal" | "warn" | "critical";
  } | null;
  swap: { total: number; used: number } | null;
  gpu: { util: number; renderer: number | null; tiler: number | null; memUsed: number | null } | null;
  net: { down: number; up: number } | null;
  temps: { name: string; avg: number; max: number; sensors: number }[];
  procs: { byCpu: Proc[]; byMem: Proc[]; count: number } | null;
}

interface Proc {
  pid: number;
  name: string;
  cpu: number;
  mem: number;
}

export interface MonitorActions {
  /** The strip was clicked. */
  open(): void;
  notificationsOn(): boolean;
  setNotifications(on: boolean): void;
}

/** Samples kept for the charts (one a second). */
const N = 60;
/** After a pause this long the old history no longer connects to the new samples. */
const GAP_MS = 5000;

const GB = 1024 ** 3;
const MB = 1024 ** 2;

export function fmtBytes(n: number): string {
  if (n >= GB * 0.95) return `${(n / GB).toFixed(n >= 100 * GB ? 0 : 1)} GB`;
  if (n >= MB) return `${Math.round(n / MB)} MB`;
  return `${Math.max(0, Math.round(n / 1024))} KB`;
}

export function fmtRate(bps: number): string {
  if (bps < 1000) return `${Math.round(bps)} B/s`;
  if (bps < 1e6) return `${(bps / 1e3).toFixed(bps < 1e4 ? 1 : 0)} KB/s`;
  if (bps < 1e9) return `${(bps / 1e6).toFixed(bps < 1e7 ? 1 : 0)} MB/s`;
  return `${(bps / 1e9).toFixed(1)} GB/s`;
}

function shortRate(bps: number): string {
  if (bps < 1000) return `${Math.round(bps)}B`;
  if (bps < 1e6) return `${Math.round(bps / 1e3)}K`;
  if (bps < 1e9) return `${(bps / 1e6).toFixed(bps < 1e7 ? 1 : 0)}M`;
  return `${(bps / 1e9).toFixed(1)}G`;
}

const pct = (v: number) => `${Math.round(v)}%`;
const deg = (v: number) => `${Math.round(v)}°`;

const TEMP_NAMES: Record<string, string> = { CPU: "CPU", GPU: "GPU", SoC: "Chip", SSD: "SSD", Battery: "Battery" };
const LEVEL_NAMES = { normal: "Normal", warn: "High", critical: "Critical" } as const;

/** 0 (cool) … 1 (hot) for a temperature in °C. */
const heat = (t: number) => Math.min(1, Math.max(0, (t - 45) / 50));

/** Color a temperature from cool to hot. The class is the fallback where color-mix is missing. */
function paintTemp(el: HTMLElement, t: number) {
  const x = heat(t);
  el.classList.remove("cool", "warm", "hot");
  el.classList.add(x < 0.4 ? "cool" : x < 0.75 ? "warm" : "hot");
  el.style.color =
    x < 0.5
      ? `color-mix(in srgb, var(--temp-warm, #e8b04b) ${Math.round(x * 200)}%, var(--temp-cool, var(--green)))`
      : `color-mix(in srgb, var(--temp-hot, var(--red)) ${Math.round((x - 0.5) * 200)}%, var(--temp-warm, #e8b04b))`;
}

interface Line {
  data: number[];
  /** The element whose CSS `color` the line takes. */
  color: HTMLElement;
  fill?: boolean;
}

/** Draw history lines on a canvas, crisp on retina. Line colors come from CSS
 *  (`color` of an element), the grid from the canvas' `outline-color`. */
function drawChart(canvas: HTMLCanvasElement, lines: Line[], max: number, grid: boolean) {
  const w = canvas.clientWidth;
  const ht = canvas.clientHeight;
  if (!w || !ht) return;
  const dpr = window.devicePixelRatio || 1;
  const pw = Math.round(w * dpr);
  const ph = Math.round(ht * dpr);
  if (canvas.width !== pw || canvas.height !== ph) {
    canvas.width = pw;
    canvas.height = ph;
  }
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, ht);
  const style = getComputedStyle(canvas);
  if (grid) {
    ctx.strokeStyle = style.outlineColor;
    ctx.lineWidth = 1;
    ctx.setLineDash([2, 3]);
    for (const f of [0.25, 0.5, 0.75]) {
      const y = Math.round(ht * f) + 0.5;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
      ctx.stroke();
    }
    ctx.setLineDash([]);
  }
  const step = w / (N - 1);
  const top = 2;
  for (const line of lines) {
    const d = line.data;
    if (d.length < 2) continue;
    const color = getComputedStyle(line.color).color;
    const pts = d.map((v, i) => [w - (d.length - 1 - i) * step, ht - 1 - (Math.min(v, max) / max) * (ht - top - 1)] as const);
    const path = new Path2D();
    path.moveTo(pts[0][0], pts[0][1]);
    for (let i = 1; i < pts.length; i++) {
      const [px, py] = pts[i - 1];
      const [x, y] = pts[i];
      path.quadraticCurveTo(px, py, (px + x) / 2, (py + y) / 2);
    }
    path.lineTo(pts[pts.length - 1][0], pts[pts.length - 1][1]);
    if (line.fill) {
      const area = new Path2D(path);
      area.lineTo(pts[pts.length - 1][0], ht);
      area.lineTo(pts[0][0], ht);
      area.closePath();
      const g = ctx.createLinearGradient(0, 0, 0, ht);
      g.addColorStop(0, color);
      // Fade to the same color at alpha 0: "transparent" is black and greys the fill on light themes.
      g.addColorStop(1, color.replace(/^rgba?\(([^,]+),([^,]+),([^,)]+).*$/, "rgba($1,$2,$3,0)"));
      ctx.globalAlpha = 0.28;
      ctx.fillStyle = g;
      ctx.fill(area);
      ctx.globalAlpha = 1;
    }
    ctx.strokeStyle = color;
    ctx.lineWidth = grid ? 1.6 : 1.2;
    ctx.lineJoin = "round";
    ctx.lineCap = "round";
    ctx.stroke(path);
  }
}

const push = (a: number[], v: number) => {
  a.push(v);
  if (a.length > N) a.shift();
};

/** Scale for rate charts: a little above the peak, never tiny. */
const rateMax = (...series: number[][]) => Math.max(20_000, ...series.flat()) * 1.15;

interface Card {
  root: HTMLElement;
  value: HTMLElement;
  sub: HTMLElement;
  chart: HTMLCanvasElement;
}

export class SystemMonitor {
  readonly strip = h("div", "mon-strip");
  private page = h("div", "desk-scroll");
  private hist = { cpu: [] as number[], gpu: [] as number[], mem: [] as number[], down: [] as number[], up: [] as number[] };
  private last: Snapshot | null = null;
  private lastMs = 0;
  private busy = false;
  private timer = 0;
  private failed = false;

  // strip parts
  private sTemp = h("span", "mon-strip-temp");
  private sTiles: Record<"cpu" | "gpu" | "mem" | "net", { v: HTMLElement; c: HTMLCanvasElement }>;

  // page parts
  private chipLine = h("p", "desk-sub");
  private cpu: Card;
  private gpu: Card;
  private mem: Card;
  private net: Card;
  private cores = h("div", "sys-cores");
  private coresNote = h("div", "sys-note");
  private memBar = h("div", "sys-membar");
  private memLegend = h("div", "sys-legend");
  private swapLine = h("div", "sys-note");
  private netUp = h("span", "sys-up");
  private upColor = h("span", "sys-color-up");
  private temps = h("div", "sys-temps");
  private byCpu = h("div", "sys-procs");
  private byMem = h("div", "sys-procs");
  private procNote = h("p", "sys-note");
  private notifySwitch = h("button", "sys-switch");

  constructor(private a: MonitorActions) {
    this.sTiles = this.buildStrip();
    this.cpu = this.card("CPU", "cpu");
    this.gpu = this.card("GPU", "gpu");
    this.mem = this.card("Memory", "mem");
    this.net = this.card("Network", "net-down");
    this.buildPage();
    new ResizeObserver(() => this.redraw()).observe(this.page);
    document.addEventListener("visibilitychange", () => this.schedule(0));
    window.addEventListener("focus", () => this.schedule(0));
    this.schedule(300);
  }

  /** The strip, marked active while the System page is shown. */
  stripFor(active: boolean): HTMLElement {
    this.strip.classList.toggle("active", active);
    return this.strip;
  }

  /** Show the System page in `root` (kept, not rebuilt, across renders). */
  mount(root: HTMLElement) {
    if (this.page.parentElement !== root) {
      root.replaceChildren(this.page);
      this.syncSwitch();
      requestAnimationFrame(() => {
        this.redraw();
        this.schedule(0);
      });
    }
  }

  // ------------------------------------------------------------ sampling

  private pageVisible = () => this.page.isConnected && this.page.offsetParent !== null;
  private stripVisible = () => this.strip.isConnected && this.strip.offsetParent !== null;

  private schedule(ms: number) {
    clearTimeout(this.timer);
    if (document.hidden) return; // resumes on visibilitychange
    this.timer = window.setTimeout(() => void this.tick(), ms);
  }

  private async tick() {
    const page = this.pageVisible();
    if (!document.hidden && (page || this.stripVisible()) && !this.busy) {
      this.busy = true;
      try {
        const s = await invoke<Snapshot>("sysmon_sample", { procs: page });
        this.failed = false;
        this.update(s);
      } catch {
        this.failed = true;
        this.sTemp.textContent = "";
      } finally {
        this.busy = false;
      }
    }
    // Every second; every two while another app is in front; slower if Rust failed.
    this.schedule(this.failed ? 10_000 : document.hasFocus() ? 1000 : 2000);
  }

  private update(s: Snapshot) {
    const now = Date.now();
    if (now - this.lastMs > GAP_MS) for (const a of Object.values(this.hist)) a.length = 0;
    this.lastMs = now;
    this.last = s;
    if (s.cpu) push(this.hist.cpu, s.cpu.total);
    if (s.gpu) push(this.hist.gpu, s.gpu.util);
    if (s.mem) push(this.hist.mem, (s.mem.used / s.mem.total) * 100);
    if (s.net) {
      push(this.hist.down, s.net.down);
      push(this.hist.up, s.net.up);
    }
    this.updateStrip(s);
    if (this.pageVisible()) this.updatePage(s);
  }

  private redraw() {
    if (this.last && this.pageVisible()) this.drawPageCharts();
  }

  // ------------------------------------------------------------ strip

  private buildStrip() {
    const s = this.strip;
    s.title = "System load — click for details (⌘⇧M)";
    clickable(s, "sysmon", () => this.a.open());
    const head = s.appendChild(h("div", "mon-strip-head"));
    head.appendChild(h("span", "grow", "SYSTEM"));
    head.appendChild(this.sTemp);
    const tiles = s.appendChild(h("div", "mon-tiles"));
    const tile = (label: string, cls: string) => {
      const t = tiles.appendChild(h("div", "mon-tile"));
      const top = t.appendChild(h("div", "mon-tile-top"));
      top.appendChild(h("span", "k", label));
      const v = top.appendChild(h("span", "v", "–"));
      const c = t.appendChild(h("canvas", `mon-spark mc-${cls}`));
      return { v, c };
    };
    return { cpu: tile("CPU", "cpu"), gpu: tile("GPU", "gpu"), mem: tile("RAM", "mem"), net: tile("NET", "net-down") };
  }

  private updateStrip(s: Snapshot) {
    const t = this.sTiles;
    t.cpu.v.textContent = s.cpu ? pct(s.cpu.total) : "–";
    t.gpu.v.textContent = s.gpu ? pct(s.gpu.util) : "–";
    t.mem.v.textContent = s.mem ? pct((s.mem.used / s.mem.total) * 100) : "–";
    t.net.v.textContent = s.net ? `↓${shortRate(s.net.down)}` : "–";
    t.net.v.parentElement!.parentElement!.title = s.net ? `Down ${fmtRate(s.net.down)} · Up ${fmtRate(s.net.up)}` : "";
    t.mem.v.parentElement!.parentElement!.title = s.mem ? `${fmtBytes(s.mem.used)} of ${fmtBytes(s.mem.total)} used` : "";
    if (!this.stripVisible()) return;
    drawChart(t.cpu.c, [{ data: this.hist.cpu, color: t.cpu.c, fill: true }], 100, false);
    drawChart(t.gpu.c, [{ data: this.hist.gpu, color: t.gpu.c, fill: true }], 100, false);
    drawChart(t.mem.c, [{ data: this.hist.mem, color: t.mem.c, fill: true }], 100, false);
    drawChart(t.net.c, [{ data: this.hist.down, color: t.net.c, fill: true }], rateMax(this.hist.down), false);
    // The warmest of the chip's parts (average of its sensors).
    const hot = s.temps.filter((g) => g.name === "CPU" || g.name === "GPU" || g.name === "SoC").sort((a, b) => b.avg - a.avg)[0];
    if (hot) {
      this.sTemp.textContent = `${TEMP_NAMES[hot.name] ?? hot.name} ${deg(hot.avg)}`;
      paintTemp(this.sTemp, hot.avg);
      this.sTemp.title = `${TEMP_NAMES[hot.name] ?? hot.name}: ${deg(hot.avg)} average, ${deg(hot.max)} hottest sensor`;
    } else this.sTemp.textContent = "";
  }

  // ------------------------------------------------------------ page

  private card(label: string, cls: string): Card {
    const root = h("section", `sys-card sys-${cls}`);
    const head = root.appendChild(h("div", "sys-card-head"));
    head.appendChild(h("span", "sys-label", label));
    const value = head.appendChild(h("span", "sys-value", "–"));
    const sub = root.appendChild(h("div", "sys-sub"));
    const chart = root.appendChild(h("canvas", `sys-chart mc-${cls}`));
    return { root, value, sub, chart };
  }

  private buildPage() {
    const d = this.page.appendChild(h("div", "desk sys"));
    d.appendChild(h("h1", undefined, "System"));
    d.appendChild(this.chipLine);

    const grid = d.appendChild(h("div", "sys-grid"));
    grid.append(this.cpu.root, this.gpu.root, this.mem.root, this.net.root);
    this.cpu.root.append(this.cores, this.coresNote);
    this.mem.root.insertBefore(this.memBar, this.mem.chart);
    this.mem.root.insertBefore(this.memLegend, this.mem.chart);
    this.mem.root.append(this.swapLine);
    // Network: down is the main value; up next to it, in its own color.
    this.net.value.after(this.netUp);
    this.upColor.hidden = true;
    this.net.root.appendChild(this.upColor);

    const temps = d.appendChild(h("section", "sys-card sys-wide"));
    temps.appendChild(h("div", "sys-card-head")).appendChild(h("span", "sys-label", "Temperatures"));
    temps.appendChild(this.temps);
    temps.appendChild(h("p", "sys-note", "Memory is part of the chip on Apple silicon, so it has no temperature of its own."));

    const procs = d.appendChild(h("section", "sys-card sys-wide"));
    procs.appendChild(h("div", "sys-card-head")).appendChild(h("span", "sys-label", "Busiest processes"));
    const cols = procs.appendChild(h("div", "sys-proc-cols"));
    const col = (title: string, list: HTMLElement) => {
      const c = cols.appendChild(h("div"));
      c.appendChild(h("div", "sys-col-title", title));
      c.appendChild(list);
    };
    col("By CPU", this.byCpu);
    col("By memory", this.byMem);
    procs.appendChild(this.procNote);

    const set = d.appendChild(h("section", "sys-card sys-wide"));
    set.appendChild(h("div", "sys-card-head")).appendChild(h("span", "sys-label", "Notifications"));
    const row = set.appendChild(h("div", "sys-setting"));
    const text = row.appendChild(h("div", "grow"));
    text.appendChild(h("div", undefined, "Notify me about chats"));
    text.appendChild(
      h("div", "sys-note", "When Claude Deck is in the background: a chat finished, asks you something, wants permission, or stopped."),
    );
    row.appendChild(this.notifySwitch);
    this.notifySwitch.setAttribute("role", "switch");
    this.notifySwitch.setAttribute("aria-label", "Notifications");
    this.notifySwitch.appendChild(h("span", "knob"));
    this.notifySwitch.onclick = () => {
      this.a.setNotifications(!this.a.notificationsOn());
      this.syncSwitch();
    };
  }

  private syncSwitch() {
    const on = this.a.notificationsOn();
    this.notifySwitch.setAttribute("aria-checked", String(on));
    this.notifySwitch.classList.toggle("on", on);
  }

  private updatePage(s: Snapshot) {
    const parts = [s.chip || "This Mac"];
    if (s.logicalCores) {
      const kinds = s.perfCores && s.effCores ? ` (${s.perfCores} performance, ${s.effCores} efficiency)` : "";
      parts.push(`${s.logicalCores} CPU cores${kinds}`);
    }
    if (s.gpuCores) parts.push(`${s.gpuCores}-core GPU`);
    if (s.mem) parts.push(`${fmtBytes(s.mem.total)} memory`);
    this.chipLine.textContent = parts.join(" · ");

    // CPU
    if (s.cpu) {
      this.cpu.value.textContent = pct(s.cpu.total);
      this.cpu.sub.textContent = `User ${pct(s.cpu.user)} · System ${pct(s.cpu.system)} · Idle ${pct(100 - s.cpu.total)}`;
      if (this.cores.childElementCount !== s.cpu.cores.length) {
        this.cores.replaceChildren(
          ...s.cpu.cores.map(() => {
            const bar = h("div", "sys-core");
            bar.appendChild(h("div", "fill"));
            return bar;
          }),
        );
      }
      s.cpu.cores.forEach((v, i) => {
        const bar = this.cores.children[i] as HTMLElement;
        (bar.firstElementChild as HTMLElement).style.height = `${Math.max(2, v)}%`;
        bar.title = `Core ${i + 1}: ${pct(v)}`;
      });
      this.coresNote.textContent = "Each bar is one core";
    } else this.cpu.value.textContent = "–";

    // GPU
    if (s.gpu) {
      this.gpu.value.textContent = pct(s.gpu.util);
      const bits = [];
      if (s.gpu.memUsed != null) bits.push(`${fmtBytes(s.gpu.memUsed)} memory in use`);
      if (s.gpu.renderer != null) bits.push(`Render ${pct(s.gpu.renderer)}`);
      this.gpu.sub.textContent = bits.join(" · ") || " ";
    } else {
      this.gpu.value.textContent = "–";
      this.gpu.sub.textContent = "GPU load is not available on this Mac";
    }

    // Memory
    if (s.mem) {
      const m = s.mem;
      this.mem.value.textContent = fmtBytes(m.used);
      this.mem.sub.replaceChildren();
      this.mem.sub.append(`of ${fmtBytes(m.total)} · Pressure `);
      const lvl = this.mem.sub.appendChild(h("span", `sys-level ${m.level}`, m.pressure != null ? `${pct(m.pressure)} ${LEVEL_NAMES[m.level]}` : LEVEL_NAMES[m.level]));
      lvl.title = "Memory pressure, as in Activity Monitor: green is fine, yellow means macOS is compressing and swapping memory, red means it is running out.";
      const segs: [string, string, number][] = [
        ["app", "App", m.app],
        ["wired", "Wired", m.wired],
        ["compressed", "Compressed", m.compressed],
        ["cached", "Cached files", m.cached],
      ];
      this.memBar.replaceChildren();
      this.memLegend.replaceChildren();
      for (const [cls, name, v] of segs) {
        const seg = this.memBar.appendChild(h("div", `seg mm-${cls}`));
        seg.style.width = `${Math.min(100, (v / m.total) * 100)}%`;
        seg.title = `${name}: ${fmtBytes(v)}`;
        const item = this.memLegend.appendChild(h("span", "item"));
        item.appendChild(h("span", `dot mm-${cls}`));
        item.append(`${name} ${fmtBytes(v)}`);
      }
    }
    this.swapLine.textContent = s.swap && s.swap.total ? `Swap: ${fmtBytes(s.swap.used)} of ${fmtBytes(s.swap.total)} used` : "Swap: not in use";

    // Network
    if (s.net) {
      this.net.value.textContent = `↓ ${fmtRate(s.net.down)}`;
      this.netUp.textContent = `↑ ${fmtRate(s.net.up)}`;
      const peak = Math.max(0, ...this.hist.down, ...this.hist.up);
      this.net.sub.textContent = `Download and upload · peak ${fmtRate(peak)} in the last minute`;
    } else {
      this.net.value.textContent = "–";
      this.netUp.textContent = "";
    }

    this.updateTemps(s);
    this.updateProcs(s);
    this.drawPageCharts();
  }

  private updateTemps(s: Snapshot) {
    if (!s.temps.length) {
      this.temps.replaceChildren(h("p", "sys-note", "Temperatures are not available on this Mac."));
      return;
    }
    this.temps.replaceChildren(
      ...s.temps.map((g) => {
        const name = TEMP_NAMES[g.name] ?? g.name;
        const t = h("div", "sys-temp");
        t.title = `${name}: average of ${g.sensors} sensor${g.sensors === 1 ? "" : "s"}`;
        t.appendChild(h("div", "sys-temp-name", name));
        const v = t.appendChild(h("div", "sys-temp-value", deg(g.avg)));
        paintTemp(v, g.avg);
        t.appendChild(h("div", "sys-note", g.sensors > 1 ? `hottest ${deg(g.max)}` : " "));
        const gauge = t.appendChild(h("div", "sys-gauge"));
        const fill = gauge.appendChild(h("div", "fill"));
        fill.style.width = `${Math.round(Math.min(1, Math.max(0.04, (g.avg - 20) / 85)) * 100)}%`;
        fill.style.background = v.style.color || "";
        return t;
      }),
    );
  }

  private updateProcs(s: Snapshot) {
    const p = s.procs;
    if (!p) return;
    const list = (el: HTMLElement, rows: Proc[], value: (r: Proc) => number, label: (r: Proc) => string) => {
      const max = Math.max(1, ...rows.map(value));
      el.replaceChildren(
        ...rows.map((r) => {
          const row = h("div", "sys-proc");
          const bar = row.appendChild(h("div", "bar"));
          bar.style.width = `${(value(r) / max) * 100}%`;
          row.appendChild(h("span", "name", r.name));
          row.appendChild(h("span", "pid", String(r.pid)));
          row.appendChild(h("span", "val", label(r)));
          row.title = `${r.name} — pid ${r.pid} · CPU ${r.cpu.toFixed(1)}% · Memory ${fmtBytes(r.mem)}`;
          return row;
        }),
      );
    };
    list(this.byCpu, p.byCpu, (r) => r.cpu, (r) => `${r.cpu < 10 ? r.cpu.toFixed(1) : Math.round(r.cpu)}%`);
    list(this.byMem, p.byMem, (r) => r.mem, (r) => fmtBytes(r.mem));
    this.procNote.textContent = `${p.count} processes of yours. CPU over 100% means more than one core. System processes of other users are not listed.`;
  }

  private drawPageCharts() {
    const H = this.hist;
    drawChart(this.cpu.chart, [{ data: H.cpu, color: this.cpu.chart, fill: true }], 100, true);
    drawChart(this.gpu.chart, [{ data: H.gpu, color: this.gpu.chart, fill: true }], 100, true);
    drawChart(this.mem.chart, [{ data: H.mem, color: this.mem.chart, fill: true }], 100, true);
    drawChart(
      this.net.chart,
      [
        { data: H.down, color: this.net.chart, fill: true },
        { data: H.up, color: this.upColor },
      ],
      rateMax(H.down, H.up),
      true,
    );
  }
}
