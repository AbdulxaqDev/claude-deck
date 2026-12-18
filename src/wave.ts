// The moving wave of the voice panel: soft ribbons in the theme's colors that
// follow the loudness of the voice. Draws only while the panel is open.

type Mode = "live" | "busy" | "rest";

/** color variable, waves across, speed, height, offset */
const RIBBONS: [string, number, number, number, number][] = [
  ["--chart-gpu", 1.3, 1.1, 0.75, 0],
  ["--chart-net", 1.7, -1.5, 0.6, 2.1],
  ["--chart-cpu", 2.2, 1.9, 0.5, 4.2],
  ["--vo", 1.5, 2.4, 1, 1.2],
];

export class Wave {
  private raf = 0;
  private target = 0;
  private now = 0;
  private m: Mode = "busy";
  private t = 0;
  private last = 0;
  private colors: string[] = [];
  private still = matchMedia("(prefers-reduced-motion: reduce)").matches;

  constructor(private c: HTMLCanvasElement) {
    this.recolor();
    this.frame = this.frame.bind(this);
    this.raf = requestAnimationFrame(this.frame);
  }

  /** The panel changed its color. */
  recolor() {
    const css = getComputedStyle(this.c);
    this.colors = RIBBONS.map(([v]) => css.getPropertyValue(v).trim() || css.color);
  }

  level(v: number) {
    this.target = v;
  }

  mode(m: Mode) {
    this.m = m;
    if (m !== "live") this.target = 0;
    if (!this.raf) this.raf = requestAnimationFrame(this.frame);
  }

  stop() {
    cancelAnimationFrame(this.raf);
    this.raf = 0;
  }

  private frame(ms: number) {
    const dt = Math.min((ms - (this.last || ms)) / 1000, 0.05);
    this.last = ms;
    // Quick to rise, slow to fall: follows syllables without flicker.
    const k = this.target > this.now ? 14 : 5;
    this.now += (this.target - this.now) * Math.min(1, dt * k);
    const idle = this.m === "busy" ? 0.16 + 0.07 * Math.sin(ms / 260) : this.m === "live" ? 0.07 : 0.02;
    const amp = Math.max(idle, this.now);
    this.t += this.still ? 0 : dt * (this.m === "rest" ? 0.25 : 0.8 + amp * 1.6);
    this.draw(amp);
    // Nothing moves once the text is ready: stop using the battery.
    const asleep = this.m === "rest" && this.now < 0.01;
    this.raf = asleep ? 0 : requestAnimationFrame(this.frame);
    if (asleep) this.last = 0;
  }

  private draw(amp: number) {
    const dpr = devicePixelRatio || 1;
    const w = this.c.clientWidth;
    const hgt = this.c.clientHeight;
    if (!w || !hgt) return;
    const W = Math.round(w * dpr);
    const H = Math.round(hgt * dpr);
    if (this.c.width !== W || this.c.height !== H) {
      this.c.width = W;
      this.c.height = H;
    }
    const g = this.c.getContext("2d")!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, w, hgt);
    const mid = hgt / 2;
    RIBBONS.forEach(([, waves, speed, height, off], i) => {
      const a = Math.min(amp * 1.35, 1) * (mid - 3) * height;
      const y = (x: number, side: number) => {
        const u = x / w;
        // Zero at both ends, full in the middle.
        const env = Math.sin(Math.PI * u) ** 2;
        const s = Math.sin(u * Math.PI * 2 * waves + this.t * speed * 2 + off);
        const s2 = Math.sin(u * Math.PI * 2 * waves * 1.9 - this.t * speed + off * 2);
        return mid + side * env * a * (0.55 + 0.45 * s2) * (side > 0 ? s : s * 0.35);
      };
      const path = (side: number, back: boolean) => {
        for (let n = 0; n <= 48; n++) {
          const x = ((back ? 48 - n : n) / 48) * w;
          g.lineTo(x, y(x, side));
        }
      };
      g.fillStyle = g.strokeStyle = this.colors[i];
      g.beginPath();
      path(1, false);
      path(-1, true);
      g.closePath();
      g.globalAlpha = 0.2;
      g.fill();
      g.beginPath();
      path(1, false);
      g.globalAlpha = i === RIBBONS.length - 1 ? 0.95 : 0.5;
      g.lineWidth = i === RIBBONS.length - 1 ? 1.8 : 1.1;
      g.stroke();
    });
    g.globalAlpha = 1;
  }
}
