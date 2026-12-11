//! Read-only live view of a Claude Code transcript (.jsonl): incremental
//! tailing and conversion of records into a small view model for the UI.

use serde::Serialize;
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Initial load reads at most the last 4 MiB of a transcript.
pub const INITIAL_WINDOW: u64 = 4 * 1024 * 1024;
/// At most this much is read per poll; if more was appended, older bytes are skipped.
pub const MAX_READ: u64 = 4 * 1024 * 1024;
/// A single line longer than this is dropped (bounded memory for the carry buffer).
pub const MAX_LINE: usize = 8 * 1024 * 1024;
const MAX_TEXT: usize = 100_000;
const MAX_RESULT: usize = 4_000;
const MAX_SUMMARY: usize = 140;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ViewItem {
    User {
        text: String,
    },
    Assistant {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        summary: String,
    },
    ToolResult {
        tool_use_id: String,
        text: String,
        is_error: bool,
    },
    Notice {
        text: String,
    },
}

/// Incremental line reader over a growing file. Splitting happens on b'\n'
/// only, which never occurs inside a multi-byte UTF-8 sequence, so a partial
/// trailing line (possibly ending mid-character) is simply carried over.
#[derive(Debug, Default)]
pub struct LineTail {
    pub offset: u64,
    carry: Vec<u8>,
    /// Discard bytes up to and including the next '\n' (we started mid-line
    /// or dropped an over-long line).
    skip_first: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct TailRead {
    pub lines: Vec<String>,
    /// The file shrank/was replaced: the consumer should clear its view.
    pub reset: bool,
    /// Some content was skipped (too much appended at once, or an over-long line).
    pub omitted: bool,
}

impl LineTail {
    /// Start near the end of a file (`window` bytes back). Returns the tailer
    /// and whether older content was skipped.
    pub fn starting_at_tail(size: u64, window: u64) -> (Self, bool) {
        if size > window {
            (
                LineTail {
                    offset: size - window,
                    carry: Vec::new(),
                    skip_first: true,
                },
                true,
            )
        } else {
            (LineTail::default(), false)
        }
    }

    /// Feed newly read bytes; returns complete lines.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.feed_counted(bytes).0
    }

    /// Like `feed`, also reporting whether an over-long line was dropped.
    pub fn feed_counted(&mut self, bytes: &[u8]) -> (Vec<String>, bool) {
        self.offset += bytes.len() as u64;
        self.carry.extend_from_slice(bytes);
        let Some(last_nl) = self.carry.iter().rposition(|b| *b == b'\n') else {
            if self.carry.len() > MAX_LINE {
                // No newline in sight: drop it and resync at the next line.
                self.carry = Vec::new();
                self.skip_first = true;
                return (Vec::new(), true);
            }
            return (Vec::new(), false);
        };
        let rest = self.carry.split_off(last_nl + 1);
        let complete = std::mem::replace(&mut self.carry, rest);
        let mut lines: Vec<String> = complete
            .split(|b| *b == b'\n')
            .map(|l| {
                String::from_utf8_lossy(l)
                    .trim_end_matches('\r')
                    .to_string()
            })
            .collect();
        lines.pop(); // empty piece after the final '\n'
        if self.skip_first && !lines.is_empty() {
            lines.remove(0); // started mid-line
            self.skip_first = false;
        }
        let mut dropped = lines.iter().any(|l| l.len() > MAX_LINE);
        lines.retain(|l| !l.trim().is_empty() && l.len() <= MAX_LINE);
        if self.carry.len() > MAX_LINE {
            self.carry = Vec::new();
            self.skip_first = true;
            dropped = true;
        }
        (lines, dropped)
    }

    /// Read whatever was appended since the last call.
    pub fn read_new(&mut self, path: &Path) -> std::io::Result<TailRead> {
        let mut f = File::open(path)?;
        let size = f.metadata()?.len();
        let mut reset = false;
        let mut omitted = false;
        if size < self.offset {
            // Replaced/truncated: start over, but only from the tail window.
            let (t, skipped) = LineTail::starting_at_tail(size, INITIAL_WINDOW);
            *self = t;
            reset = true;
            omitted = skipped;
        }
        if size - self.offset > MAX_READ {
            // Too much appended at once: skip ahead, resync at the next line.
            self.offset = size - MAX_READ;
            self.carry.clear();
            self.skip_first = true;
            omitted = true;
        }
        if size == self.offset {
            return Ok(TailRead {
                lines: Vec::new(),
                reset,
                omitted,
            });
        }
        f.seek(SeekFrom::Start(self.offset))?;
        let mut buf = Vec::with_capacity((size - self.offset) as usize);
        f.take(size - self.offset).read_to_end(&mut buf)?;
        let (lines, dropped) = self.feed_counted(&buf);
        Ok(TailRead {
            lines,
            reset,
            omitted: omitted || dropped,
        })
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

fn one_line(s: &str, max: usize) -> String {
    truncate(&s.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

/// Short human summary of a tool call's input.
pub fn tool_summary(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str);
    let pick = match name {
        "Bash" => s("command"),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => {
            s("file_path").or(s("notebook_path"))
        }
        "Grep" | "Glob" => s("pattern"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "Task" | "Agent" => s("description"),
        "TodoWrite" => Some("update todos"),
        _ => None,
    }
    .or_else(|| {
        [
            "command",
            "file_path",
            "path",
            "pattern",
            "url",
            "query",
            "description",
            "prompt",
        ]
        .iter()
        .find_map(|k| s(k))
    });
    match pick {
        Some(p) => one_line(p, MAX_SUMMARY),
        None => one_line(&input.to_string(), MAX_SUMMARY),
    }
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p.get("type").and_then(Value::as_str) {
                Some("text") => p.get("text").and_then(Value::as_str).map(str::to_string),
                Some("image") => Some("[image]".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn user_text_item(text: &str) -> Option<ViewItem> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(start) = t.find("<command-name>") {
        let rest = &t[start + "<command-name>".len()..];
        let cmd = rest.split("</command-name>").next().unwrap_or("").trim();
        let args = t
            .split("<command-args>")
            .nth(1)
            .and_then(|r| r.split("</command-args>").next())
            .unwrap_or("")
            .trim();
        let full = if args.is_empty() {
            cmd.to_string()
        } else {
            format!("{cmd} {args}")
        };
        return (!full.is_empty()).then(|| ViewItem::Notice {
            text: one_line(&full, 200),
        });
    }
    if t.starts_with("[Request interrupted") {
        return Some(ViewItem::Notice {
            text: "Interrupted by user".into(),
        });
    }
    if t.starts_with('<') || t.starts_with("Caveat:") {
        return None;
    }
    Some(ViewItem::User {
        text: truncate(t, MAX_TEXT),
    })
}

/// Convert one transcript record into view items (thinking is dropped).
pub fn record_items(v: &Value) -> Vec<ViewItem> {
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return vec![];
    }
    let content = v.get("message").and_then(|m| m.get("content"));
    let mut out = Vec::new();
    match ty {
        "user" => {
            if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                return out;
            }
            if v.get("isCompactSummary").and_then(Value::as_bool) == Some(true) {
                out.push(ViewItem::Notice {
                    text: "Conversation compacted".into(),
                });
                return out;
            }
            match content {
                Some(Value::String(s)) => out.extend(user_text_item(s)),
                Some(Value::Array(blocks)) => {
                    for b in blocks {
                        match b.get("type").and_then(Value::as_str) {
                            Some("text") => out.extend(
                                b.get("text")
                                    .and_then(Value::as_str)
                                    .and_then(user_text_item),
                            ),
                            Some("image") => out.push(ViewItem::User {
                                text: "[image]".into(),
                            }),
                            Some("tool_result") => out.push(ViewItem::ToolResult {
                                tool_use_id: b
                                    .get("tool_use_id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .into(),
                                text: truncate(
                                    &result_text(b.get("content").unwrap_or(&Value::Null)),
                                    MAX_RESULT,
                                ),
                                is_error: b
                                    .get("is_error")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                            }),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        "assistant" => {
            if let Some(Value::Array(blocks)) = content {
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                            if !t.is_empty() {
                                out.push(ViewItem::Assistant {
                                    text: truncate(t, MAX_TEXT),
                                });
                            }
                        }
                        Some("tool_use") => {
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("tool");
                            out.push(ViewItem::ToolUse {
                                id: b.get("id").and_then(Value::as_str).unwrap_or("").into(),
                                name: name.into(),
                                summary: tool_summary(name, b.get("input").unwrap_or(&Value::Null)),
                            });
                        }
                        _ => {} // thinking, redacted_thinking, …
                    }
                }
            } else if let Some(Value::String(s)) = content {
                if !s.trim().is_empty() {
                    out.push(ViewItem::Assistant {
                        text: truncate(s.trim(), MAX_TEXT),
                    });
                }
            }
        }
        "system" => {
            if v.get("subtype").and_then(Value::as_str) == Some("compact_boundary") {
                out.push(ViewItem::Notice {
                    text: "Conversation compacted".into(),
                });
            }
        }
        _ => {}
    }
    out
}

pub fn lines_to_items(lines: &[String]) -> Vec<ViewItem> {
    lines
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .flat_map(|v| record_items(&v))
        .collect()
}

/// "running" if the transcript was written very recently or the last
/// conversational record leaves Claude with work to do; otherwise "idle".
pub fn derive_status(tail_lines: &[String], secs_since_write: u64) -> &'static str {
    if secs_since_write < crate::external::RUNNING_SECS {
        return "running";
    }
    for l in tail_lines.iter().rev() {
        let Ok(v) = serde_json::from_str::<Value>(l) else {
            continue;
        };
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        match v.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                let pending_tool = v
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .is_some_and(|bs| {
                        bs.iter()
                            .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                    });
                return if pending_tool { "running" } else { "idle" };
            }
            Some("user") => {
                if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let items = record_items(&v);
                let interrupted = items.iter().any(
                    |i| matches!(i, ViewItem::Notice { text } if text.starts_with("Interrupted")),
                );
                if items.is_empty() {
                    continue;
                }
                return if interrupted || items.iter().all(|i| matches!(i, ViewItem::Notice { .. }))
                {
                    "idle"
                } else {
                    "running"
                };
            }
            _ => continue,
        }
    }
    "idle"
}

/// Last ~64 KiB of a transcript as complete lines (for status derivation).
pub fn tail_lines(path: &Path, max: u64) -> Vec<String> {
    let Ok(mut f) = File::open(path) else {
        return vec![];
    };
    let Ok(size) = f.metadata().map(|m| m.len()) else {
        return vec![];
    };
    let (mut t, _) = LineTail::starting_at_tail(size, max);
    if f.seek(SeekFrom::Start(t.offset)).is_err() {
        return vec![];
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return vec![];
    }
    let mut lines = t.feed(&buf);
    // A final line without '\n' is still complete JSON in practice.
    let rest = String::from_utf8_lossy(&t.carry).trim().to_string();
    if !rest.is_empty() {
        lines.push(rest);
    }
    lines
}

/// One open live view: a tailer bound to a transcript path.
pub struct LiveTail {
    pub path: PathBuf,
    pub tail: LineTail,
    pub sink: Box<dyn Fn(LiveUpdate) + Send>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveUpdate {
    pub reset: bool,
    pub omitted: bool,
    pub items: Vec<ViewItem>,
}

impl LiveTail {
    /// Open a transcript: send the initial window, then tail from there.
    pub fn open(path: PathBuf, sink: Box<dyn Fn(LiveUpdate) + Send>) -> std::io::Result<Self> {
        let size = std::fs::metadata(&path)?.len();
        let (tail, omitted) = LineTail::starting_at_tail(size, INITIAL_WINDOW);
        let mut lt = LiveTail { path, tail, sink };
        let r = lt.tail.read_new(&lt.path)?;
        (lt.sink)(LiveUpdate {
            reset: true,
            omitted: omitted || r.omitted,
            items: lines_to_items(&r.lines),
        });
        Ok(lt)
    }

    /// Called on filesystem events for the file.
    pub fn poll(&mut self) {
        let Ok(r) = self.tail.read_new(&self.path) else {
            return;
        };
        if r.reset || r.omitted || !r.lines.is_empty() {
            (self.sink)(LiveUpdate {
                reset: r.reset,
                omitted: r.omitted,
                items: lines_to_items(&r.lines),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[test]
    fn tail_handles_partial_lines_and_split_multibyte() {
        let mut t = LineTail::default();
        let line = "{\"t\":\"héllo 🦀\"}\n".as_bytes();
        // Split inside the crab emoji.
        let cut = line.len() - 4;
        assert!(t.feed(&line[..cut]).is_empty());
        assert_eq!(t.feed(&line[cut..]), vec!["{\"t\":\"héllo 🦀\"}"]);
        assert_eq!(t.feed(b"a\nb\n\nc"), vec!["a", "b"]);
        assert_eq!(t.feed(b"\r\n"), vec!["c"]);
        assert_eq!(t.offset, (line.len() + 6 + 2) as u64);
    }

    #[test]
    fn tail_reads_appends_skips_partial_head_and_detects_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        std::fs::write(&p, b"first-line-is-long\nsecond\n").unwrap();
        let size = std::fs::metadata(&p).unwrap().len();
        let (mut t, omitted) = LineTail::starting_at_tail(size, 10);
        assert!(omitted);
        assert_eq!(t.read_new(&p).unwrap().lines, vec!["second"]);
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"thi").unwrap();
        assert!(t.read_new(&p).unwrap().lines.is_empty());
        f.write_all(b"rd\n").unwrap();
        assert_eq!(t.read_new(&p).unwrap().lines, vec!["third"]);
        std::fs::write(&p, b"new\n").unwrap();
        let r = t.read_new(&p).unwrap();
        assert!(r.reset);
        assert_eq!(r.lines, vec!["new"]);
    }

    #[test]
    fn over_long_lines_are_dropped_and_resynced() {
        let mut t = LineTail::default();
        let big = vec![b'x'; MAX_LINE + 10];
        let (l, dropped) = t.feed_counted(&big);
        assert!(l.is_empty() && dropped);
        assert!(t.carry.is_empty(), "carry is bounded");
        let (l, dropped) = t.feed_counted(b"tail-of-long\nok\n");
        assert_eq!(l, vec!["ok"]);
        assert!(!dropped);
        let mut huge_line = vec![b'y'; MAX_LINE + 1];
        huge_line.extend_from_slice(b"\nnext\n");
        let (l, dropped) = LineTail::default().feed_counted(&huge_line);
        assert_eq!(l, vec!["next"]);
        assert!(dropped);
    }

    #[test]
    fn big_appends_and_truncation_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        std::fs::write(&p, b"a\n").unwrap();
        let mut t = LineTail::default();
        assert_eq!(t.read_new(&p).unwrap().lines, vec!["a"]);
        // Append more than MAX_READ at once.
        let line = format!("{}\n", "z".repeat(1023));
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        for _ in 0..(MAX_READ / 1024 + 64) {
            f.write_all(line.as_bytes()).unwrap();
        }
        f.write_all(b"last\n").unwrap();
        let r = t.read_new(&p).unwrap();
        assert!(r.omitted && !r.reset);
        assert_eq!(r.lines.last().map(String::as_str), Some("last"));
        assert!(r.lines.len() as u64 <= MAX_READ / 1024 + 1);
        // Replace with a big file: reset restarts at the tail window, not at 0.
        let big: String =
            std::iter::repeat_n(line.as_str(), (INITIAL_WINDOW / 1024 + 64) as usize).collect();
        std::fs::write(&p, format!("{big}end\n")).unwrap();
        // Make it shorter than the current offset so it's detected as a reset.
        let len = std::fs::metadata(&p).unwrap().len();
        assert!(len < t.offset);
        let r = t.read_new(&p).unwrap();
        assert!(r.reset && r.omitted);
        assert_eq!(r.lines.last().map(String::as_str), Some("end"));
        assert!(r.lines.len() as u64 <= INITIAL_WINDOW / 1024 + 1);
    }

    #[test]
    fn converts_records_to_view_items() {
        let recs = [
            json!({"type":"user","message":{"content":"Fix the **bug**"}}),
            json!({"type":"user","isMeta":true,"message":{"content":"meta"}}),
            json!({"type":"user","message":{"content":"<command-name>/model</command-name><command-args>opus</command-args>"}}),
            json!({"type":"user","message":{"content":"<local-command-stdout>x</local-command-stdout>"}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"thinking","thinking":"secret"},
                {"type":"text","text":"On it."},
                {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"npm   test\n --silent"}}
            ]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":[{"type":"text","text":"boom"}]}]}}),
            json!({"type":"user","isSidechain":true,"message":{"content":"sub"}}),
            json!({"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}),
            json!({"type":"system","subtype":"compact_boundary"}),
            json!({"type":"summary","summary":"x"}),
        ];
        let lines: Vec<String> = recs
            .iter()
            .map(|r| r.to_string())
            .chain(["not json".to_string()])
            .collect();
        let items = lines_to_items(&lines);
        assert_eq!(
            items,
            vec![
                ViewItem::User {
                    text: "Fix the **bug**".into()
                },
                ViewItem::Notice {
                    text: "/model opus".into()
                },
                ViewItem::Assistant {
                    text: "On it.".into()
                },
                ViewItem::ToolUse {
                    id: "t1".into(),
                    name: "Bash".into(),
                    summary: "npm test --silent".into()
                },
                ViewItem::ToolResult {
                    tool_use_id: "t1".into(),
                    text: "boom".into(),
                    is_error: true
                },
                ViewItem::Notice {
                    text: "Interrupted by user".into()
                },
                ViewItem::Notice {
                    text: "Conversation compacted".into()
                },
            ]
        );
        let js = serde_json::to_value(&items[4]).unwrap();
        assert_eq!(
            js,
            json!({"kind":"toolResult","toolUseId":"t1","text":"boom","isError":true})
        );
    }

    #[test]
    fn tool_summaries() {
        assert_eq!(
            tool_summary("Read", &json!({"file_path":"/a/b.rs"})),
            "/a/b.rs"
        );
        assert_eq!(
            tool_summary("Grep", &json!({"pattern":"foo","path":"."})),
            "foo"
        );
        assert_eq!(tool_summary("mcp__x__y", &json!({"query":"q"})), "q");
        assert_eq!(tool_summary("Weird", &json!({"n":1})), "{\"n\":1}");
        assert!(
            tool_summary("Bash", &json!({"command":"x".repeat(500)}))
                .chars()
                .count()
                <= MAX_SUMMARY + 1
        );
    }

    #[test]
    fn status_derivation() {
        let tool = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Bash","input":{}}]}}).to_string();
        let text =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"done"}]}})
                .to_string();
        let prompt = json!({"type":"user","message":{"content":"go"}}).to_string();
        let intr = json!({"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}).to_string();
        assert_eq!(derive_status(std::slice::from_ref(&text), 2), "running");
        assert_eq!(
            derive_status(&[prompt.clone(), tool.clone()], 60),
            "running"
        );
        assert_eq!(derive_status(&[tool.clone(), text.clone()], 60), "idle");
        assert_eq!(derive_status(&[text, prompt], 60), "running");
        assert_eq!(derive_status(&[tool, intr], 60), "idle");
        assert_eq!(derive_status(&[], 60), "idle");
    }

    #[test]
    fn live_tail_sends_initial_and_appended_items() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        std::fs::write(
            &p,
            format!("{}\n", json!({"type":"user","message":{"content":"hi"}})),
        )
        .unwrap();
        let got: Arc<Mutex<Vec<LiveUpdate>>> = Arc::default();
        let g = got.clone();
        let mut lt =
            LiveTail::open(p.clone(), Box::new(move |u| g.lock().unwrap().push(u))).unwrap();
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        let rec =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"hello"}]}})
                .to_string();
        let (a, b) = rec.as_bytes().split_at(10);
        f.write_all(a).unwrap();
        lt.poll();
        f.write_all(b).unwrap();
        f.write_all(b"\n").unwrap();
        lt.poll();
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 2);
        assert!(got[0].reset && !got[0].omitted);
        assert_eq!(got[0].items, vec![ViewItem::User { text: "hi".into() }]);
        assert_eq!(
            got[1].items,
            vec![ViewItem::Assistant {
                text: "hello".into()
            }]
        );
    }
}
