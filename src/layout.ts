// Sidebar layout: collapsed to a slim rail or expanded, and its width (drag the
// right edge). Both are remembered. The terminal refits through main.ts's
// ResizeObserver once the width animation ends.

const KEY_COLLAPSED = "deck.sidebar.collapsed";
const KEY_WIDTH = "deck.sidebar.width";
export const MIN_W = 200;
export const MAX_W = 440;
export const DEFAULT_W = 260;

const read = (k: string) => {
  try {
    return localStorage.getItem(k);
  } catch {
    return null;
  }
};
const write = (k: string, v: string) => {
  try {
    localStorage.setItem(k, v);
  } catch {
    /* not saved */
  }
};

let collapsed = read(KEY_COLLAPSED) === "1";
let width = clamp(Number(read(KEY_WIDTH)) || DEFAULT_W);
let onChange: () => void = () => {};
let shownRail: boolean | null = null;

function clamp(w: number) {
  return Math.round(Math.min(MAX_W, Math.max(MIN_W, w)));
}

function setWidthVar() {
  document.documentElement.style.setProperty("--sidebar-w", `${width}px`);
}
setWidthVar();

/** `render` redraws the sidebar after a change. */
export function initLayout(render: () => void) {
  onChange = render;
}

export const isCollapsed = () => collapsed;

export function setCollapsed(v: boolean) {
  if (v === collapsed) return;
  collapsed = v;
  write(KEY_COLLAPSED, v ? "1" : "0");
  onChange();
}

export const toggleSidebar = () => setCollapsed(!collapsed);

/** Called by the sidebar on every draw with what it shows: animates real changes. */
export function showRail(rail: boolean) {
  const app = document.getElementById("app");
  const side = document.getElementById("sidebar");
  if (!app || !side || shownRail === rail) return;
  const first = shownRail === null;
  shownRail = rail;
  if (!first) {
    // Clip the content while the width moves; done when the transition ends.
    side.classList.add("sb-anim");
    const end = () => {
      side.classList.remove("sb-anim");
      side.removeEventListener("transitionend", onEnd);
      clearTimeout(timer);
    };
    const onEnd = (e: TransitionEvent) => {
      if (e.target === side && e.propertyName === "width") end();
    };
    side.addEventListener("transitionend", onEnd);
    const timer = window.setTimeout(end, 400);
  }
  app.classList.toggle("sb-rail", rail);
}

/** Drag the sidebar's right edge to resize; double-click resets it. */
export function resizeHandle(): HTMLElement {
  const el = document.createElement("div");
  el.className = "sb-resize";
  el.title = "Drag to resize. Double-click to reset.";
  el.setAttribute("aria-hidden", "true");
  el.onmousedown = (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const app = document.getElementById("app")!;
    const startX = e.clientX;
    const startW = width;
    app.classList.add("sb-resizing");
    const move = (ev: MouseEvent) => {
      width = clamp(startW + ev.clientX - startX);
      setWidthVar();
    };
    const up = () => {
      app.classList.remove("sb-resizing");
      document.removeEventListener("mousemove", move);
      document.removeEventListener("mouseup", up);
      write(KEY_WIDTH, String(width));
    };
    document.addEventListener("mousemove", move);
    document.addEventListener("mouseup", up);
  };
  el.ondblclick = () => {
    width = DEFAULT_W;
    setWidthVar();
    write(KEY_WIDTH, String(width));
  };
  return el;
}
