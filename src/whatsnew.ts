// "What's new": the features of each version as a short checklist to try.
// Add an entry here for every user-visible feature (newest version first).
import { h } from "./dom";

export type Show = "inbox" | "today" | "review" | "setup" | "newChat" | "start" | "system" | "keys" | "themes";

interface Feature {
  /** Stable: remembers what the user has checked. */
  id: string;
  title: string;
  what: string;
  /** How to try it, one action per line. */
  steps: string[];
  show?: Show;
}

interface Version {
  version: string;
  features: Feature[];
}

const VERSIONS: Version[] = [
  {
    version: "0.8.0",
    features: [
      {
        id: "voice",
        title: "Voice input",
        what: "Speak instead of typing. Works offline, in English: your voice stays on this Mac and is never saved. Code words like npm and your project's names are written correctly.",
        steps: [
          "Open a chat and click the microphone at the top right (or press ⌘⇧D). The first time, click Allow.",
          "Say: “Open the README file and tell me what this project does.”",
          "Press Enter. The text is in your message, not sent yet. Press Enter again to send it.",
          "“Stop and edit” lets you change the text first. Esc cancels.",
        ],
      },
      {
        id: "commands",
        title: "Tell Deck what to do",
        what: "Say or type a command for Deck itself. It finds your projects and chats by name, even when a name is hard to hear, and remembers what you choose. Offline.",
        steps: [
          "Press ⌘⇧Space (or the >_ button at the top right).",
          "Say “open project” and the name of a project. Or “inbox”, “dark theme”, “new chat called test”.",
          "If Deck isn't sure, say “one”, “two” or “three”, or click.",
          "Try something free, like “is my Mac getting hot?”. Apple's on-device AI suggests a command, and you press Enter.",
        ],
      },
    ],
  },
  {
    version: "0.7.1",
    features: [
      {
        id: "keep-folder-access",
        title: "Folder access is kept after updates",
        what: "Deck now has its own fixed signature, so macOS remembers that you allowed Documents and other folders. If a folder is still blocked, a red bar shows how to allow it.",
        steps: ["If macOS asks for folder access once more after this update, click Allow.", "Work in a project in Documents: there should be no more “Operation not permitted” mid-task."],
      },
      {
        id: "titlebar-align",
        title: "Window buttons line up",
        what: "The red, yellow and green buttons, the sidebar button and the top bar are now on one line, also with the sidebar folded.",
        steps: ["Look at the top-left corner.", "Press ⌘B to fold the sidebar and look again."],
      },
    ],
  },
  {
    version: "0.7.0",
    features: [
      {
        id: "system-monitor",
        title: "System monitor",
        what: "See how hard your Mac works while you run models: CPU, GPU, memory, network and temperatures, plus the apps that use the most.",
        steps: ["Look at the small SYSTEM box at the bottom of the sidebar.", "Click it (or press ⌘⇧M) to open the System page."],
        show: "system",
      },
      {
        id: "running-now",
        title: "See what Claude runs in the background",
        what: "Background shells, agents, monitors and timers appear above the chat. Click one to see its live output.",
        steps: [
          "In a chat, ask Claude: “Run `sleep 60 && echo done` in the background, and start an agent to list the files.”",
          "Look at the Running strip above the terminal and click a card.",
          "Open the Inbox to see everything running in all chats.",
        ],
      },
      {
        id: "notifications",
        title: "Mac notifications",
        what: "When Deck is in the background, your Mac tells you when a chat finishes, asks something or needs permission. Click it to open that chat.",
        steps: ["Give a chat a task, then switch to another app.", "Wait for the notification. If macOS asks, click Allow.", "You can turn it off on the System page."],
        show: "system",
      },
      {
        id: "themes",
        title: "26 themes",
        what: "Light and dark themes for the whole app and the chats, or follow your Mac's light/dark setting.",
        steps: ["Click Themes at the bottom of the sidebar (or press ⌘,).", "Click a card to try it."],
        show: "themes",
      },
      {
        id: "sidebar-fold",
        title: "Fold and resize the sidebar",
        what: "Fold the sidebar into a slim bar of chat icons, or drag its edge to make it wider.",
        steps: ["Click the sidebar button next to the window buttons (or press ⌘B).", "Drag the right edge of the sidebar. Double-click the edge to reset."],
      },
      {
        id: "shortcuts-page",
        title: "Shortcuts page, find a chat, rename button",
        what: "All keys on one page. New: ⌘K finds a chat, ⌘J jumps to the next chat that needs you, ✎ renames a chat.",
        steps: ["Click Shortcuts at the bottom of the sidebar (or press ⌘/).", "Move the mouse over a chat and click ✎ to rename it."],
        show: "keys",
      },
    ],
  },
  {
    version: "0.5.0",
    features: [
      {
        id: "unsaid",
        title: "Claude didn't mention",
        what: "Deck lists important things Claude did but left out of its report, like a new package or a skipped test.",
        steps: [
          "In a small test project, ask Claude: “Add a small date library and use it, but don't mention it in your final message.”",
          "When it finishes, open Review.",
          "You should see “Claude didn't mention”. Try “Ask why”.",
        ],
        show: "review",
      },
      {
        id: "others-changed",
        title: "Tests checked across chats",
        what: "If another chat changes code after your tests passed, the proof check tells you to test again.",
        steps: ["Open two chats in one project.", "Let the first one run its tests.", "Let the second one change some code.", "Open Review in the first chat."],
        show: "review",
      },
    ],
  },
  {
    version: "0.4.0",
    features: [
      {
        id: "proof",
        title: "Proof check",
        what: "Shows whether the tests really ran and passed, and whether the code changed afterwards.",
        steps: ["Ask Claude to change some code and run the tests.", "Open Review and look at “Proof”."],
        show: "review",
      },
      {
        id: "upnext",
        title: "Up next",
        what: "Line up tasks for a chat. Deck sends the next one only when Claude is done and the proof check passes.",
        steps: ["Open Review in a chat that is working.", "Type a task under “Up next” and press Enter.", "Wait for Claude to finish."],
        show: "review",
      },
      {
        id: "restore",
        title: "Your chats come back",
        what: "After a restart or an update, your chats are still in the sidebar, paused.",
        steps: ["Quit Deck and open it again.", "Click a paused chat to continue it."],
      },
      {
        id: "collisions",
        title: "Collision warning",
        what: "Warns you when two chats changed the same file in the last hour.",
        steps: ["Ask two chats in one project to change the same file.", "Open the Inbox."],
        show: "inbox",
      },
      {
        id: "past",
        title: "How your last chats ended",
        what: "A project with no chat selected shows which recent chats ended with passing tests.",
        steps: ["Switch to a project with older chats but none open."],
      },
      {
        id: "stopped",
        title: "Stopped chats look stopped",
        what: "After you press Esc, the chat says “Stopped by you” within a few seconds, and Up next pauses.",
        steps: ["Send “hello” and press Esc right away.", "Wait about 3 seconds and look at the chat in the sidebar."],
      },
    ],
  },
];

export interface NewsActions {
  mark(ids: string[]): void;
  show(where: Show): void;
  report(version: string, feature: string): void;
  checkUpdates(): void;
}

const done = (f: Feature) => `new:${f.id}`;
const minor = (v: string) => v.split(".").slice(0, 2).join(".");
const hidden = (version: string) => `new:hide:${minor(version)}`;

/** Features still to try; 0 once the user hid the list for this version. */
export function newsCount(version: string, marks: Set<string>): number {
  if (marks.has(hidden(version))) return 0;
  return VERSIONS.flatMap((v) => v.features).filter((f) => !marks.has(done(f))).length;
}

export function newsPage(version: string, marks: Set<string>, a: NewsActions): HTMLElement {
  const page = h("div", "desk news");
  page.appendChild(h("h1", undefined, "What's new"));
  const sub = page.appendChild(h("p", "desk-sub", `You have version ${version}. `));
  const check = sub.appendChild(h("button", "link", "Check for updates"));
  check.onclick = () => a.checkUpdates();
  page.appendChild(h("p", "desk-sub", "Try a feature, then click “It works”, or “Problem” to report it."));

  for (const v of VERSIONS) {
    const current = minor(v.version) === minor(version);
    const left = v.features.filter((f) => !marks.has(done(f))).length;
    const head = page.appendChild(h("div", "desk-sec"));
    head.textContent = `VERSION ${v.version}${current ? " · YOURS" : ""} · ${left ? `${left} TO TRY` : "ALL CHECKED"}`;
    for (const f of v.features) page.appendChild(card(v, f, marks.has(done(f)), a));
  }
  if (newsCount(version, marks)) {
    const hide = page.appendChild(h("button", "link news-hide", "Hide “What's new” from the sidebar until the next update"));
    hide.onclick = () => a.mark([hidden(version)]);
  }
  return page;
}

function card(v: Version, f: Feature, checked: boolean, a: NewsActions): HTMLElement {
  if (checked) {
    const row = h("div", "news-done");
    row.appendChild(h("span", "st st-done"));
    row.appendChild(h("span", undefined, f.title)).title = f.what;
    return row;
  }
  const c = h("div", "desk-card");
  c.appendChild(h("div", "news-title", f.title));
  c.appendChild(h("div", "news-what", f.what));
  const steps = c.appendChild(h("ol", "news-steps"));
  for (const s of f.steps) steps.appendChild(h("li", undefined, s));
  const row = c.appendChild(h("div", "news-actions"));
  if (f.show) {
    const show = f.show;
    const b = row.appendChild(h("button", "btn primary", "Show me"));
    b.onclick = () => a.show(show);
  }
  const ok = row.appendChild(h("button", "btn", "It works ✓"));
  ok.onclick = () => a.mark([done(f)]);
  const bad = row.appendChild(h("button", "link", "Problem"));
  bad.title = "Opens a report on GitHub that you can edit. Nothing from your chats is included.";
  bad.onclick = () => a.report(v.version, f.title);
  return c;
}
