// Small line icons (24×24, stroke = currentColor), built with DOM calls.
const NS = "http://www.w3.org/2000/svg";

type Part = ["path", string, boolean?] | ["circle", number, number, number, boolean?] | ["rect", number, number, number, number, number];

const ICONS: Record<string, Part[]> = {
  sidebar: [["rect", 3.5, 4.5, 17, 15, 3], ["path", "M9.5 4.5v15"]],
  search: [["circle", 11, 11, 6], ["path", "M15.5 15.5 20 20"]],
  pencil: [["path", "M4.5 19.5h4l10-10-4-4-10 10z"], ["path", "M13 7l4 4"]],
  close: [["path", "M7 7l10 10M17 7 7 17"]],
  plus: [["path", "M12 5.5v13M5.5 12h13"]],
  contrast: [["circle", 12, 12, 8], ["path", "M12 4a8 8 0 0 1 0 16z", true]],
  keyboard: [["rect", 3, 6.5, 18, 11, 2.5], ["path", "M7 10h.01M10 10h.01M13 10h.01M16 10h.01M8 14h8"]],
  inbox: [["path", "M4.5 13.5 7 6.5h10l2.5 7v4a1 1 0 0 1-1 1h-13a1 1 0 0 1-1-1z"], ["path", "M4.5 13.5H9l1 2h4l1-2h4.5"]],
  clock: [["circle", 12, 12, 8], ["path", "M12 8v4.5l3 2"]],
  sparkle: [["path", "M12 4l1.7 4.8 4.8 1.7-4.8 1.7L12 17l-1.7-4.8-4.8-1.7 4.8-1.7z"]],
  check: [["path", "M5.5 12.5l4 4 9-9"]],
  command: [["path", "M5 7.5 9.5 12 5 16.5M12 17h7"]],
  folder: [["path", "M3.5 7.5a2 2 0 0 1 2-2h3.6l2 2.2h7.4a2 2 0 0 1 2 2v7.3a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z"]],
  chat: [["path", "M5.5 5h13a2 2 0 0 1 2 2v7.5a2 2 0 0 1-2 2H11l-4.5 3.4v-3.4h-1a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z"]],
  mic: [["rect", 9, 3.5, 6, 11, 3], ["path", "M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v2.5"]],
  monitor: [["rect", 3.5, 5, 17, 11.5, 2], ["path", "M9 19.5h6M12 16.5v3"]],
};

export function icon(name: keyof typeof ICONS | string, size = 16): SVGSVGElement {
  const svg = document.createElementNS(NS, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.7");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  svg.classList.add("ico");
  for (const p of ICONS[name] ?? []) {
    if (p[0] === "path") {
      const e = svg.appendChild(document.createElementNS(NS, "path"));
      e.setAttribute("d", p[1]);
      if (p[2]) e.setAttribute("fill", "currentColor");
    } else if (p[0] === "circle") {
      const e = svg.appendChild(document.createElementNS(NS, "circle"));
      e.setAttribute("cx", String(p[1]));
      e.setAttribute("cy", String(p[2]));
      e.setAttribute("r", String(p[3]));
    } else {
      const e = svg.appendChild(document.createElementNS(NS, "rect"));
      e.setAttribute("x", String(p[1]));
      e.setAttribute("y", String(p[2]));
      e.setAttribute("width", String(p[3]));
      e.setAttribute("height", String(p[4]));
      e.setAttribute("rx", String(p[5]));
    }
  }
  return svg;
}
