// Unified-diff parsing and per-line syntax highlighting for the review panel.
// highlight.js output is escaped HTML; everything else goes through textContent.
import hljs from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import c from "highlight.js/lib/languages/c";
import cpp from "highlight.js/lib/languages/cpp";
import csharp from "highlight.js/lib/languages/csharp";
import css from "highlight.js/lib/languages/css";
import dart from "highlight.js/lib/languages/dart";
import go from "highlight.js/lib/languages/go";
import ini from "highlight.js/lib/languages/ini";
import java from "highlight.js/lib/languages/java";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import kotlin from "highlight.js/lib/languages/kotlin";
import markdown from "highlight.js/lib/languages/markdown";
import php from "highlight.js/lib/languages/php";
import python from "highlight.js/lib/languages/python";
import ruby from "highlight.js/lib/languages/ruby";
import rust from "highlight.js/lib/languages/rust";
import scss from "highlight.js/lib/languages/scss";
import sql from "highlight.js/lib/languages/sql";
import swift from "highlight.js/lib/languages/swift";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";

const LANGS = { bash, c, cpp, csharp, css, dart, go, ini, java, javascript, json, kotlin, markdown, php, python, ruby, rust, scss, sql, swift, typescript, xml, yaml };
for (const [name, def] of Object.entries(LANGS)) hljs.registerLanguage(name, def);

const EXT: Record<string, string> = {
  sh: "bash", bash: "bash", zsh: "bash",
  c: "c", h: "c", cc: "cpp", cpp: "cpp", hpp: "cpp", mm: "cpp",
  cs: "csharp", css: "css", scss: "scss", sass: "scss", less: "scss",
  dart: "dart", go: "go", java: "java", kt: "kotlin", kts: "kotlin",
  js: "javascript", jsx: "javascript", mjs: "javascript", cjs: "javascript",
  ts: "typescript", tsx: "typescript", mts: "typescript",
  json: "json", jsonl: "json", md: "markdown", mdx: "markdown",
  php: "php", py: "python", rb: "ruby", rs: "rust", sql: "sql", swift: "swift",
  html: "xml", htm: "xml", xml: "xml", svg: "xml", vue: "xml", plist: "xml",
  yml: "yaml", yaml: "yaml", toml: "ini", ini: "ini", cfg: "ini", env: "ini",
};

export function langFor(path: string): string | null {
  const base = path.split("/").pop() ?? "";
  if (base === "Dockerfile" || base === "Makefile") return "bash";
  const ext = base.includes(".") ? base.split(".").pop()!.toLowerCase() : "";
  return EXT[ext] ?? null;
}

export interface DiffLine {
  kind: "add" | "del" | "ctx" | "hunk" | "meta";
  text: string;
  /** Line number in the new file (add/ctx), when the hunk header has one. */
  newNo?: number;
  oldNo?: number;
}

export function parseDiff(diff: string): DiffLine[] {
  const out: DiffLine[] = [];
  let oldNo: number | undefined;
  let newNo: number | undefined;
  let inHunk = false;
  for (const line of diff.split("\n")) {
    if (line.startsWith("@@")) {
      const m = line.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
      oldNo = m ? Number(m[1]) : undefined;
      newNo = m ? Number(m[2]) : undefined;
      inHunk = true;
      out.push({ kind: "hunk", text: line });
    } else if (!inHunk) {
      if (line && !/^(diff |index |--- |\+\+\+ |new file|deleted file|similarity|rename |old mode|new mode)/.test(line)) {
        out.push({ kind: "meta", text: line });
      }
    } else if (line.startsWith("+")) {
      out.push({ kind: "add", text: line.slice(1), newNo });
      if (newNo !== undefined) newNo++;
    } else if (line.startsWith("-")) {
      out.push({ kind: "del", text: line.slice(1), oldNo });
      if (oldNo !== undefined) oldNo++;
    } else if (line.startsWith(" ")) {
      out.push({ kind: "ctx", text: line.slice(1), newNo, oldNo });
      if (newNo !== undefined) newNo++;
      if (oldNo !== undefined) oldNo++;
    } else if (line.startsWith("\\")) {
      out.push({ kind: "meta", text: line });
    } else if (line.startsWith("diff ")) {
      inHunk = false;
    } else if (line) {
      out.push({ kind: "meta", text: line });
    }
  }
  return out;
}

/** Highlighted HTML for one line of code (escaped by highlight.js). */
export function highlightLine(text: string, lang: string | null): string | null {
  if (!lang || text.length > 2000) return null;
  try {
    return hljs.highlight(text, { language: lang, ignoreIllegals: true }).value;
  } catch {
    return null;
  }
}
