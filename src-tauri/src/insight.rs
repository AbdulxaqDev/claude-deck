//! Chat insight: what a session set out to do, which files it touched, the
//! resulting diffs (from git, or reconstructed from the transcript) and a
//! per-project recap of recent sessions.

use crate::history::project_sessions_dir;
use crate::proof::{Proof, Prover};
use crate::transcript::{record_items, tool_summary, ViewItem};
use crate::unsaid::{in_command, in_edit, in_failed_command, Finding, Reporter, Unsaid};
use serde::Serialize;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Transcript lines longer than this are skipped.
const MAX_LINE: usize = 4 * 1024 * 1024;
/// Stop reading a transcript after this many bytes.
const MAX_SCAN: u64 = 256 * 1024 * 1024;
const MAX_PROMPT: usize = 300;
const MAX_STEP: usize = 200;
const MAX_ASSISTANT: usize = 6000;
const MAX_RECAP_ASSISTANT: usize = 600;
const MAX_DIFF: usize = 300 * 1024;
/// Committed files larger than this are not compared through git.
const MAX_BLOB: usize = 8 * 1024 * 1024;
const MAX_FILES: usize = 200;
const MAX_SUBAGENTS: usize = 300;
const MAX_RECAP_SESSIONS: usize = 50;
/// Newest transcripts inspected per project for a recap.
const MAX_RECAP_SCAN: usize = 200;
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const TRUNCATED: &str = "… diff truncated\n";
/// `FileOp::name` of changes made by shell commands.
const SHELL: &str = "Shell";
const FILE_TOOLS: [&str; 4] = ["Edit", "MultiEdit", "Write", "NotebookEdit"];

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ChatSummary {
    pub goal: Option<String>,
    pub last_prompt: Option<String>,
    pub current_step: Option<String>,
    pub last_assistant: Option<String>,
    /// The last reply ends by asking the user something.
    pub asks_question: bool,
    /// The last turn was cut short: "interrupted" by the user, or an "error".
    pub stopped: Option<&'static str>,
    pub prompts: u32,
    pub tool_calls: u32,
    pub files: Vec<FileTouch>,
    pub proof: Proof,
    /// Important actions the reports left out.
    pub unsaid: Vec<Unsaid>,
    pub started_ms: Option<u64>,
    pub updated_ms: Option<u64>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FileTouch {
    pub path: String,
    pub rel: Option<String>,
    pub edits: u32,
    pub created: bool,
    /// When this chat last changed the file.
    pub last_ms: Option<u64>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    pub git: bool,
    pub files: Vec<FileDiff>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub rel: String,
    pub status: String,
    pub diff: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub source: String,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RecapProject {
    pub path: String,
    pub name: String,
    pub sessions: Vec<RecapSession>,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RecapSession {
    pub session_id: String,
    pub title: String,
    pub prompts: u32,
    pub files: Vec<String>,
    pub last_assistant: Option<String>,
    pub updated_ms: u64,
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

fn one_line(s: &str, max: usize) -> String {
    clip(&s.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

/// RFC 3339 timestamp ("2026-01-02T03:04:05.678Z", or with a ±hh:mm offset)
/// to Unix milliseconds.
pub(crate) fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let d = b.get(from..from + len)?;
        d.iter().all(u8::is_ascii_digit).then_some(())?;
        std::str::from_utf8(d).ok()?.parse().ok()
    };
    let sep = |i: usize, c: &[u8]| b.get(i).is_some_and(|x| c.contains(x));
    if !(sep(4, b"-") && sep(7, b"-") && sep(10, b"Tt ") && sep(13, b":") && sep(16, b":")) {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (h, mi, sec) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut i = 19;
    let mut ms = 0i64;
    if sep(i, b".") {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            if i - start < 3 {
                ms = ms * 10 + i64::from(b[i] - b'0');
            }
            i += 1;
        }
        if i == start {
            return None;
        }
        for _ in (i - start)..3 {
            ms *= 10;
        }
    }
    let offset = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        c @ (b'+' | b'-') if sep(i + 3, b":") && i + 6 == b.len() => {
            let (oh, om) = (num(i + 1, 2)?, num(i + 4, 2)?);
            let o = oh * 3600 + om * 60;
            if *c == b'-' {
                -o
            } else {
                o
            }
        }
        _ => return None,
    };
    // Days from civil (Howard Hinnant).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + sec - offset;
    u64::try_from(secs * 1000 + ms).ok()
}

/// Calls `f` for each line of `path`, skipping lines over `MAX_LINE` and
/// stopping after `MAX_SCAN` bytes.
fn for_each_line(path: &Path, mut f: impl FnMut(&[u8])) -> std::io::Result<()> {
    let mut r = BufReader::with_capacity(64 * 1024, crate::fsutil::open_file(path)?);
    let mut line = Vec::new();
    let mut overlong = false;
    let mut total = 0u64;
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let (n, nl) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i, true),
            None => (buf.len(), false),
        };
        if !overlong {
            if line.len() + n > MAX_LINE {
                overlong = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(&buf[..n]);
            }
        }
        let used = n + usize::from(nl);
        r.consume(used);
        total += used as u64;
        if nl {
            if !overlong {
                f(&line);
            }
            line.clear();
            overlong = false;
        }
        if total >= MAX_SCAN {
            return Ok(());
        }
    }
    if !overlong && !line.is_empty() {
        f(&line);
    }
    Ok(())
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn is_sidechain(v: &Value) -> bool {
    v.get("isSidechain").and_then(Value::as_bool) == Some(true)
}

fn content_blocks(v: &Value) -> &[Value] {
    v.pointer("/message/content")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// Lexical normalization: drops "." and resolves ".." without touching the disk.
pub fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The project root as given (normalized) and canonicalized.
fn project_roots(project: &Path) -> Vec<PathBuf> {
    let mut roots = vec![lexical(project)];
    if let Ok(c) = project.canonicalize() {
        if c != roots[0] {
            roots.push(c);
        }
    }
    roots
}

fn rel_to(roots: &[PathBuf], path: &str) -> Option<String> {
    let p = Path::new(path);
    if !p.is_absolute() {
        return None;
    }
    let n = lexical(p);
    roots.iter().find_map(|r| {
        let rel = n.strip_prefix(r).ok()?;
        (!rel.as_os_str().is_empty()).then(|| rel.to_string_lossy().into_owned())
    })
}

/// A file-modifying tool call that did not fail.
#[derive(Clone)]
struct FileOp {
    id: String,
    name: String,
    path: String,
    input: Value,
    in_window: bool,
    created: bool,
    ts: Option<u64>,
}

struct Pending {
    id: String,
    name: String,
    path: String,
    input: Value,
    in_window: bool,
    ts: Option<u64>,
}

/// Transcripts of the chat's subagents: `<session>/subagents/**/*.jsonl`.
pub fn subagent_transcripts(transcript: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![(transcript.with_extension("").join("subagents"), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() && depth < 3 => dirs.push((path, depth + 1)),
                Ok(t) if t.is_file() && path.extension().is_some_and(|x| x == "jsonl") => {
                    out.push(path);
                }
                _ => {}
            }
            if out.len() >= MAX_SUBAGENTS {
                return out;
            }
        }
    }
    out.sort();
    out
}

/// What a subagent did: successful file changes and notable commands.
#[derive(Clone, Default)]
struct SubagentWork {
    ops: Vec<FileOp>,
    commands: Vec<Finding>,
}

fn subagent_work(path: &Path) -> SubagentWork {
    type Cached = (u64, std::time::SystemTime, SubagentWork);
    // Subagent files stop changing once the subagent is done.
    static CACHE: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);
    let Ok(md) = std::fs::metadata(path) else {
        return SubagentWork::default();
    };
    let (len, at) = (md.len(), md.modified().unwrap_or(UNIX_EPOCH));
    if let Some((l, t, work)) = CACHE.lock().unwrap().get_or_insert_default().get(path) {
        if (*l, *t) == (len, at) {
            return work.clone();
        }
    }
    let mut work = SubagentWork::default();
    let mut commands = Commands::default();
    let _ = walk_chain(
        path,
        None,
        true,
        |v, ts, _| work.commands.extend(commands.feed(v, ts)),
        |op| work.ops.push(op),
    );
    let mut cache = CACHE.lock().unwrap();
    let map = cache.get_or_insert_default();
    if map.len() > 500 {
        map.clear();
    }
    map.insert(path.to_path_buf(), (len, at, work.clone()));
    work
}

/// Pairs shell commands with their results.
#[derive(Default)]
struct Commands(HashMap<String, String>);

impl Commands {
    /// Findings in commands whose successful result is in this record.
    fn feed(&mut self, v: &Value, ts: Option<u64>) -> Vec<Finding> {
        let mut out = Vec::new();
        for b in content_blocks(v) {
            match str_of(b, "type") {
                Some("tool_use") if str_of(b, "name") == Some("Bash") => {
                    if let (Some(id), Some(c)) = (
                        str_of(b, "id"),
                        b.pointer("/input/command").and_then(Value::as_str),
                    ) {
                        self.0.insert(id.into(), c.into());
                    }
                }
                Some("tool_result") => {
                    let Some(id) = str_of(b, "tool_use_id") else {
                        continue;
                    };
                    let Some(c) = self.0.remove(id) else { continue };
                    let shown = b.get("content").map(Value::to_string).unwrap_or_default();
                    if b.get("is_error").and_then(Value::as_bool) == Some(true) {
                        if shown.contains("Exit code ") {
                            out.extend(in_failed_command(id, &c, &shown, ts));
                        }
                    } else {
                        // `git push | tail` succeeds even when the push failed.
                        let failed = [
                            "npm error",
                            "npm ERR!",
                            "ERR_PNPM",
                            "[rejected]",
                            "failed to push",
                            "fatal:",
                            "ERROR: Could not",
                        ]
                        .iter()
                        .any(|e| shown.contains(e));
                        out.extend(
                            in_command(id, &c, ts)
                                .into_iter()
                                .filter(|f| !failed || !f.needs_success()),
                        );
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// Findings in one file change.
fn edit_findings(op: &FileOp, roots: &[PathBuf]) -> Vec<Finding> {
    let inside = rel_to(roots, &op.path).is_some();
    let find = |old: &str, new: &str| in_edit(&op.id, &op.path, old, new, inside, op.ts);
    let s = |v: &Value, k: &str| str_of(v, k).unwrap_or("").to_string();
    match op.name.as_str() {
        "Edit" => find(&s(&op.input, "old_string"), &s(&op.input, "new_string")),
        "MultiEdit" => {
            let edits = op.input.get("edits").and_then(Value::as_array);
            edits
                .into_iter()
                .flatten()
                .flat_map(|e| find(&s(e, "old_string"), &s(e, "new_string")))
                .collect()
        }
        // What an overwritten file contained isn't known.
        "Write" if op.created || !inside => find("", &s(&op.input, "content")),
        "Write" if op.input.get("original").is_some_and(Value::is_string) => {
            find(&s(&op.input, "original"), &s(&op.input, "content"))
        }
        SHELL if inside => {
            let hunks = op.input.get("hunks").and_then(Value::as_array);
            let lines: Vec<&str> = hunks
                .into_iter()
                .flatten()
                .filter_map(|h| h.get("lines").and_then(Value::as_array))
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let side = |c: char| {
                let l: Vec<&str> = lines.iter().filter_map(|l| l.strip_prefix(c)).collect();
                l.join("\n")
            };
            find(&side('-'), &side('+'))
        }
        _ => vec![],
    }
}

/// Files a shell command changed, as recorded with its result.
fn shell_ops(v: &Value, ts: Option<u64>, in_window: bool) -> Vec<FileOp> {
    let Some(d) = v.pointer("/toolUseResult/bashEditDiff") else {
        return vec![];
    };
    let id = content_blocks(v)
        .iter()
        .find_map(|b| str_of(b, "tool_use_id"))
        .unwrap_or("");
    let list = |k: &str| {
        d.get(k)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    list("changedFiles")
        .iter()
        .filter_map(Value::as_str)
        .take(MAX_FILES)
        .map(|path| FileOp {
            id: id.into(),
            name: SHELL.into(),
            path: path.into(),
            input: list("files")
                .iter()
                .find(|f| str_of(f, "filePath") == Some(path))
                .cloned()
                .unwrap_or(Value::Null),
            in_window,
            created: false,
            ts,
        })
        .collect()
}

/// Walks a transcript's main-chain user/assistant records, calling
/// `on_record(record, in_window)` for each and `on_op` for each file tool call
/// once its result shows it succeeded (or at the end if it never got one).
/// A record is in the window if `since` is None or its timestamp is >= since.
fn walk(
    transcript: &Path,
    since: Option<u64>,
    on_record: impl FnMut(&Value, Option<u64>, bool),
    on_op: impl FnMut(FileOp),
) -> std::io::Result<()> {
    walk_chain(transcript, since, false, on_record, on_op)
}

/// `walk`, optionally including subagent (sidechain) records.
fn walk_chain(
    transcript: &Path,
    since: Option<u64>,
    sidechain: bool,
    mut on_record: impl FnMut(&Value, Option<u64>, bool),
    mut on_op: impl FnMut(FileOp),
) -> std::io::Result<()> {
    let mut pending: Vec<Pending> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut resolve = |p: Pending, update: bool, on_op: &mut dyn FnMut(FileOp)| {
        let first = seen_paths.insert(lexical(Path::new(&p.path)));
        on_op(FileOp {
            id: p.id,
            created: p.name == "Write" && first && !update,
            name: p.name,
            path: p.path,
            input: p.input,
            in_window: p.in_window,
            ts: p.ts,
        });
    };
    for_each_line(transcript, |line| {
        if !contains(line, b"\"type\":\"user\"")
            && !contains(line, b"\"type\":\"assistant\"")
            && !contains(line, b"\"type\":\"queued_command\"")
        {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        if !v.is_object() || (is_sidechain(&v) && !sidechain) {
            return;
        }
        let ts = str_of(&v, "timestamp").and_then(parse_rfc3339_ms);
        let in_window = since.is_none_or(|s| ts.is_some_and(|t| t >= s));
        on_record(&v, ts, in_window);
        match str_of(&v, "type") {
            Some("assistant") => {
                for b in content_blocks(&v) {
                    if str_of(b, "type") != Some("tool_use") {
                        continue;
                    }
                    let (Some(id), Some(name)) = (str_of(b, "id"), str_of(b, "name")) else {
                        continue;
                    };
                    if !FILE_TOOLS.contains(&name) || !seen_ids.insert(id.to_string()) {
                        continue;
                    }
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    let Some(path) = str_of(&input, "file_path")
                        .or_else(|| str_of(&input, "notebook_path"))
                        .map(str::to_string)
                    else {
                        continue;
                    };
                    pending.push(Pending {
                        id: id.to_string(),
                        name: name.to_string(),
                        path,
                        input,
                        in_window,
                        ts,
                    });
                }
            }
            Some("user") => {
                shell_ops(&v, ts, in_window)
                    .into_iter()
                    .for_each(&mut on_op);
                let update =
                    v.pointer("/toolUseResult/type").and_then(Value::as_str) == Some("update");
                for b in content_blocks(&v) {
                    if str_of(b, "type") != Some("tool_result") {
                        continue;
                    }
                    let Some(id) = str_of(b, "tool_use_id") else {
                        continue;
                    };
                    let Some(i) = pending.iter().position(|p| p.id == id) else {
                        continue;
                    };
                    let mut p = pending.remove(i);
                    // What an overwritten file contained.
                    if let (Some(o), Some(m)) = (
                        v.pointer("/toolUseResult/originalFile")
                            .filter(|_| p.name == "Write"),
                        p.input.as_object_mut(),
                    ) {
                        m.insert("original".into(), o.clone());
                    }
                    if b.get("is_error").and_then(Value::as_bool) != Some(true) {
                        resolve(p, update, &mut on_op);
                    }
                }
            }
            _ => {}
        }
    })?;
    for p in pending {
        resolve(p, false, &mut on_op);
    }
    Ok(())
}

/// A message the user sent while Claude was working.
fn queued_message(v: &Value) -> Option<String> {
    let a = v.get("attachment")?;
    let human = match a.pointer("/origin/kind").and_then(Value::as_str) {
        Some(kind) => kind == "human",
        None => true,
    };
    let p = str_of(a, "prompt")?;
    (str_of(a, "type") == Some("queued_command")
        && str_of(a, "commandMode") == Some("prompt")
        && human
        && !p.trim_start().starts_with('<'))
    .then(|| p.to_string())
}

/// Text of a genuine user prompt in this record, if any.
fn prompt_text(v: &Value) -> Option<String> {
    if str_of(v, "type") != Some("user") {
        return None;
    }
    let texts: Vec<String> = record_items(v)
        .into_iter()
        .filter_map(|i| match i {
            ViewItem::User { text } => Some(text),
            _ => None,
        })
        .collect();
    (!texts.is_empty()).then(|| texts.join(" "))
}

/// Records Claude Code writes when a turn ends without finishing (no Stop hook runs).
fn stopped_early(v: &Value) -> Option<&'static str> {
    if v.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) {
        return Some("error");
    }
    let content = v.pointer("/message/content")?;
    let text = content
        .as_str()
        .or_else(|| content.as_array()?.iter().find_map(|b| str_of(b, "text")))?;
    (str_of(v, "type") == Some("user") && text.starts_with("[Request interrupted"))
        .then_some("interrupted")
}

/// Whether a reply ends by asking something: its last paragraph, or the one
/// before a closing list or "let me know".
fn asks_question(text: &str) -> bool {
    let is_question = |p: &str| {
        let c: Vec<char> = p.chars().collect();
        c.iter().enumerate().any(|(i, ch)| {
            matches!(ch, '？' | '؟')
                || *ch == '?'
                    && c.get(i + 1).is_none_or(|n| {
                        n.is_whitespace()
                            || matches!(n, '"' | '\'' | '”' | '’' | ')' | '*' | '_' | '`')
                    })
        })
    };
    let text = text.replace("\r\n", "\n");
    for p in text.rsplit("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
        if is_question(p) {
            return true;
        }
        let list = p.lines().all(|l| {
            l.trim_start()
                .starts_with(|c: char| c.is_ascii_digit() || "-*•".contains(c))
        });
        if !list && !p.to_lowercase().contains("let me know") {
            return false;
        }
    }
    false
}

/// Count one file change towards the chat's files.
fn touch(
    roots: &[PathBuf],
    files: &mut Vec<FileTouch>,
    index: &mut HashMap<PathBuf, usize>,
    op: &FileOp,
) {
    let rel = rel_to(roots, &op.path);
    // Scratch files written by shell commands elsewhere aren't the chat's work.
    if !op.in_window || (op.name == SHELL && rel.is_none()) {
        return;
    }
    let i = *index
        .entry(lexical(Path::new(&op.path)))
        .or_insert_with(|| {
            files.push(FileTouch {
                rel,
                path: op.path.clone(),
                edits: 0,
                created: false,
                last_ms: None,
            });
            files.len() - 1
        });
    files[i].edits += 1;
    files[i].created |= op.created;
    files[i].last_ms = files[i].last_ms.max(op.ts);
}

pub fn summarize(transcript: &Path, project: &Path) -> std::io::Result<ChatSummary> {
    summarize_with(transcript, project, None)
}

/// Like `summarize`, but prompts, tool calls and files only count records
/// timestamped at or after `since_ms` (goal, last prompt/step/reply and the
/// time range always cover the whole chat).
pub fn summarize_with(
    transcript: &Path,
    project: &Path,
    since_ms: Option<u64>,
) -> std::io::Result<ChatSummary> {
    let roots = project_roots(project);
    let mut s = ChatSummary {
        goal: None,
        last_prompt: None,
        current_step: None,
        last_assistant: None,
        asks_question: false,
        stopped: None,
        prompts: 0,
        tool_calls: 0,
        files: Vec::new(),
        proof: Proof::default(),
        unsaid: Vec::new(),
        started_ms: None,
        updated_ms: None,
    };
    let mut prover = Prover::default();
    let reporter = RefCell::new(Reporter::default());
    let mut commands = Commands::default();
    let mut tool_ids: HashSet<String> = HashSet::new();
    let mut index: HashMap<PathBuf, usize> = HashMap::new();
    let mut files: Vec<FileTouch> = Vec::new();
    walk(
        transcript,
        since_ms,
        |v, ts, in_window| {
            if let Some(t) = ts {
                s.started_ms = Some(s.started_ms.map_or(t, |m| m.min(t)));
                s.updated_ms = Some(s.updated_ms.map_or(t, |m| m.max(t)));
            }
            if let Some(p) = queued_message(v) {
                reporter.borrow_mut().asked_meanwhile(&p, ts);
                s.last_prompt = Some(one_line(&p, MAX_PROMPT));
            }
            if !matches!(str_of(v, "type"), Some("user" | "assistant")) {
                return;
            }
            s.stopped = stopped_early(v);
            reporter.borrow_mut().found(commands.feed(v, ts));
            if str_of(v, "type") == Some("user") && prompt_text(v).is_none() {
                let raw = v
                    .pointer("/message/content")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if raw.starts_with('<') {
                    reporter.borrow_mut().resumed(ts);
                    if raw.contains("<command-name>") {
                        reporter.borrow_mut().agreed(raw);
                    }
                }
                if let Some(a) = v.pointer("/toolUseResult/answers") {
                    reporter.borrow_mut().agreed(&a.to_string());
                }
                if let Some(a) = v.pointer("/toolUseResult/plan").and_then(Value::as_str) {
                    reporter.borrow_mut().agreed(a);
                }
            }
            prover.feed(v, ts, |p| rel_to(&roots, p).is_some());
            if let Some(p) = prompt_text(v) {
                reporter.borrow_mut().prompt(&p, ts);
                let line = one_line(&p, MAX_PROMPT);
                s.goal.get_or_insert_with(|| line.clone());
                s.last_prompt = Some(line);
                if in_window {
                    s.prompts += 1;
                }
                return;
            }
            if str_of(v, "type") != Some("assistant") {
                return;
            }
            if let Some(text) = v.pointer("/message/content").and_then(Value::as_str) {
                if !text.trim().is_empty() {
                    s.current_step = Some(one_line(text, MAX_STEP));
                    s.last_assistant = Some(clip(text.trim(), MAX_ASSISTANT));
                    s.asks_question = asks_question(text);
                    reporter.borrow_mut().reply(text, ts);
                }
            }
            for b in content_blocks(v) {
                match str_of(b, "type") {
                    Some("text") => {
                        let text = str_of(b, "text").unwrap_or("").trim();
                        if !text.is_empty() {
                            s.current_step = Some(one_line(text, MAX_STEP));
                            s.last_assistant = Some(clip(text, MAX_ASSISTANT));
                            s.asks_question = asks_question(text);
                            if s.stopped != Some("error") {
                                reporter.borrow_mut().reply(text, ts);
                            }
                        }
                    }
                    Some("tool_use") => {
                        let name = str_of(b, "name").unwrap_or("tool");
                        if !matches!(name, "TodoWrite" | "TaskCreate" | "TaskUpdate") {
                            reporter.borrow_mut().working();
                        }
                        let input = b.get("input").unwrap_or(&Value::Null);
                        let rel = FILE_TOOLS
                            .contains(&name)
                            .then(|| {
                                str_of(input, "file_path")
                                    .or_else(|| str_of(input, "notebook_path"))
                                    .and_then(|p| rel_to(&roots, p))
                            })
                            .flatten();
                        let what = rel.unwrap_or_else(|| tool_summary(name, input));
                        s.current_step = Some(one_line(&format!("{name} {what}"), MAX_STEP));
                        let id = str_of(b, "id").unwrap_or("");
                        if in_window && (id.is_empty() || tool_ids.insert(id.to_string())) {
                            s.tool_calls += 1;
                        }
                    }
                    _ => {}
                }
            }
        },
        |op| {
            reporter.borrow_mut().found(edit_findings(&op, &roots));
            touch(&roots, &mut files, &mut index, &op);
        },
    )?;
    let mut reporter = reporter.into_inner();
    let mut sub_edits = Vec::new();
    for t in subagent_transcripts(transcript) {
        let work = subagent_work(&t);
        reporter.found_elsewhere(work.commands);
        for mut op in work.ops {
            reporter.found_elsewhere(edit_findings(&op, &roots));
            op.in_window = since_ms.is_none_or(|s| op.ts.is_some_and(|t| t >= s));
            if rel_to(&roots, &op.path).is_some() {
                sub_edits.push((op.path.clone(), op.ts));
            }
            touch(&roots, &mut files, &mut index, &op);
        }
    }
    prover.subagent_edits(&sub_edits);
    s.files = files;
    s.unsaid = reporter.finish();
    s.proof = prover.finish(s.last_assistant.as_deref());
    Ok(s)
}

struct GitOut {
    code: Option<i32>,
    out: Vec<u8>,
    truncated: bool,
}

/// Runs git in `dir` with helpers disabled, no network or lazy fetching, a
/// closed stdin, output capped at `max` bytes and a `GIT_TIMEOUT` deadline.
/// None if it could not run or timed out.
///
/// A repository's own config can define commands (filters, hooks, …), so inside
/// a project this is only used to look objects up; files are compared outside it.
fn run_git(dir: &Path, args: &[&OsStr], max: usize) -> Option<GitOut> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "diff.external=",
            "-c",
            "core.pager=cat",
            "-c",
            "safe.bareRepository=explicit",
            "--no-pager",
            "--literal-pathspecs",
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ALLOW_PROTOCOL", "none")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_EXTERNAL_DIFF",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        cmd.env_remove(var);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = (&mut stdout).take(max as u64 + 1).read_to_end(&mut buf);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        let _ = tx.send(r.map(|_| buf));
    });
    let deadline = Instant::now() + GIT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let mut out = rx.recv_timeout(Duration::from_secs(1)).ok()?.ok()?;
    let truncated = out.len() > max;
    if truncated {
        out.truncate(max);
        let keep = out.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        out.truncate(keep);
    }
    Some(GitOut {
        code: status.code(),
        out,
        truncated,
    })
}

/// (additions, deletions, binary) from unified diff text, ignoring headers.
fn diff_stats(diff: &str) -> (u32, u32, bool) {
    let (mut add, mut del, mut binary, mut in_hunk) = (0, 0, false, false);
    for l in diff.lines() {
        if l.starts_with("diff ") {
            in_hunk = false;
        } else if l.starts_with("@@") {
            in_hunk = true;
        } else if l.starts_with("Binary files ") || l == "GIT binary patch" {
            binary = true;
        } else if in_hunk {
            if l.starts_with('+') {
                add += 1;
            } else if l.starts_with('-') {
                del += 1;
            }
        }
    }
    (add, del, binary)
}

fn file_diff(rel: &str, status: &str, diff: String, source: &str) -> FileDiff {
    let (additions, deletions, binary) = diff_stats(&diff);
    FileDiff {
        rel: rel.to_string(),
        status: status.to_string(),
        diff,
        additions,
        deletions,
        binary,
        source: source.to_string(),
    }
}

/// Relative path made only of normal components (no "..", root or ".").
fn safe_rel(rel: &str) -> bool {
    !rel.is_empty()
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// A private temporary folder, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Option<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "claude-deck-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(name);
        let mut b = std::fs::DirBuilder::new();
        b.mode(0o700).create(&dir).ok()?; // fails if it already exists
        Some(TempDir(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Compares the committed version of a file with the one on disk. Only the old
/// contents are read through the repository; the comparison runs in an empty
/// folder elsewhere, where no repository config or attributes apply.
fn git_file_diff(project: &Path, rel: &str, has_head: bool) -> Option<FileDiff> {
    let a = OsStr::new;
    let path = project.join(rel);
    let kind = path.symlink_metadata().ok().map(|m| m.file_type());
    if kind.is_some_and(|k| !k.is_file() && !k.is_symlink()) {
        return Some(file_diff(rel, "modified", String::new(), "git")); // e.g. a submodule
    }
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.len() > MAX_BLOB as u64)
    {
        let note = "@@ file is too large to compare @@\n".to_string();
        return Some(file_diff(rel, "modified", note, "git"));
    }
    let object = format!("HEAD:./{rel}");
    let old = if has_head {
        let o = run_git(project, &[a("cat-file"), a("blob"), a(&object)], MAX_BLOB)?;
        (o.code == Some(0)).then_some(o)
    } else {
        None
    };
    let status = match (&old, kind) {
        (Some(_), Some(_)) => "modified",
        (Some(_), None) => "deleted",
        (None, None) => return Some(file_diff(rel, "deleted", String::new(), "git")),
        (None, Some(_)) if !has_head => "added",
        (None, Some(_)) => {
            let ls = [a("ls-files"), a("--error-unmatch"), a("--"), a(rel)];
            if run_git(project, &ls, MAX_DIFF)?.code == Some(0) {
                "added"
            } else {
                "untracked"
            }
        }
    };
    let tmp = TempDir::new()?;
    let null = Path::new("/dev/null");
    let before = match &old {
        Some(o) if o.truncated => return None,
        Some(o) => {
            let f = tmp.0.join("before");
            std::fs::write(&f, &o.out).ok()?;
            f
        }
        None => null.to_path_buf(),
    };
    let after = if kind.is_some() { &path } else { null };
    let o = run_git(
        &tmp.0,
        &[
            a("diff"),
            a("--no-index"),
            a("--no-color"),
            a("--no-ext-diff"),
            a("--no-textconv"),
            a("--ignore-cr-at-eol"),
            a("--"),
            before.as_os_str(),
            after.as_os_str(),
        ],
        MAX_DIFF,
    )?;
    if !matches!(o.code, Some(0 | 1)) {
        return None;
    }
    let text = String::from_utf8_lossy(&o.out);
    // The headers name temporary files; write our own.
    let shown: String = rel
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect();
    let mut diff = match text.find("\n@@ ") {
        Some(i) => {
            let from = if old.is_some() {
                format!("a/{shown}")
            } else {
                "/dev/null".into()
            };
            let to = if kind.is_some() {
                format!("b/{shown}")
            } else {
                "/dev/null".into()
            };
            format!("--- {from}\n+++ {to}{}", &text[i..])
        }
        None if text.contains("\nBinary files ") => "Binary files differ\n".into(),
        None => String::new(),
    };
    if o.truncated {
        diff.push_str(TRUNCATED);
    }
    let status = if status == "modified" && diff.is_empty() {
        "unchanged"
    } else {
        status
    };
    Some(file_diff(rel, status, diff, "git"))
}

/// Hunks reconstructed from one file's tool calls in the transcript.
#[derive(Default)]
struct Recon {
    body: String,
    hunks: u32,
    created: bool,
    truncated: bool,
}

impl Recon {
    fn push(&mut self, s: &str) {
        if self.truncated {
            return;
        }
        if self.body.len() + s.len() > MAX_DIFF {
            self.truncated = true;
        } else {
            self.body.push_str(s);
        }
    }

    fn lines(&mut self, prefix: char, text: &str) {
        for l in text.split_terminator('\n') {
            self.push(&format!("{prefix}{l}\n"));
        }
    }

    fn hunk(&mut self, label: &str, old: &str, new: &str) {
        self.hunks += 1;
        self.push(&format!("@@ {label} {} @@\n", self.hunks));
        self.lines('-', old);
        self.lines('+', new);
    }

    fn add(&mut self, op: &FileOp) {
        let s = |v: &Value, k: &str| str_of(v, k).unwrap_or("").to_string();
        match op.name.as_str() {
            "Edit" => self.hunk(
                "edit",
                &s(&op.input, "old_string"),
                &s(&op.input, "new_string"),
            ),
            "MultiEdit" => {
                let edits = op.input.get("edits").and_then(Value::as_array);
                for e in edits.map_or(&[][..], Vec::as_slice) {
                    self.hunk("edit", &s(e, "old_string"), &s(e, "new_string"));
                }
            }
            "Write" => {
                self.created |= op.created && self.hunks == 0;
                self.hunk("write", "", &s(&op.input, "content"));
            }
            SHELL => {
                let hunks = op.input.get("hunks").and_then(Value::as_array);
                for h in hunks.map_or(&[][..], Vec::as_slice) {
                    let n = |k: &str| h.get(k).and_then(Value::as_u64).unwrap_or(0);
                    self.hunks += 1;
                    self.push(&format!(
                        "@@ -{},{} +{},{} @@\n",
                        n("oldStart"),
                        n("oldLines"),
                        n("newStart"),
                        n("newLines")
                    ));
                    let lines = h.get("lines").and_then(Value::as_array);
                    for l in lines.into_iter().flatten().filter_map(Value::as_str) {
                        self.push(&format!("{l}\n"));
                    }
                }
            }
            _ => self.hunk("notebook edit", "", &s(&op.input, "new_source")),
        }
    }

    fn render(self, project: &Path, rel: &str) -> FileDiff {
        if self.hunks == 0 {
            return file_diff(rel, "unchanged", String::new(), "transcript");
        }
        let from = if self.created {
            "/dev/null".to_string()
        } else {
            format!("a/{rel}")
        };
        let mut diff = format!("--- {from}\n+++ b/{rel}\n{}", self.body);
        if self.truncated {
            diff.push_str(TRUNCATED);
        }
        let status = if self.created {
            "added"
        } else if project.join(rel).symlink_metadata().is_err() {
            "deleted"
        } else {
            "modified"
        };
        file_diff(rel, status, diff, "transcript")
    }
}

/// Reconstructed diffs for `wanted` (normalized absolute paths) from the transcript.
fn transcript_recon(transcript: &Path, wanted: &HashSet<PathBuf>) -> HashMap<PathBuf, Recon> {
    let mut ops: Vec<FileOp> = Vec::new();
    let mut keep = |op: FileOp| {
        if wanted.contains(&lexical(Path::new(&op.path))) {
            ops.push(op);
        }
    };
    let _ = walk(transcript, None, |_, _, _| {}, &mut keep);
    let subs = subagent_transcripts(transcript);
    subs.iter()
        .flat_map(|t| subagent_work(t).ops)
        .for_each(keep);
    if !subs.is_empty() {
        ops.sort_by_key(|op| op.ts);
    }
    let mut out: HashMap<PathBuf, Recon> = HashMap::new();
    for op in ops {
        out.entry(lexical(Path::new(&op.path)))
            .or_default()
            .add(&op);
    }
    out
}

/// Diffs for the files a chat touched: from git when `project` is a work tree,
/// otherwise reconstructed from the transcript's Edit/Write calls.
pub fn changes(project: &Path, files: &[FileTouch], transcript: &Path) -> Changes {
    let rev_parse = |args: &[&str]| {
        let args: Vec<&OsStr> = [&["rev-parse"], args]
            .concat()
            .into_iter()
            .map(OsStr::new)
            .collect();
        run_git(project, &args, MAX_DIFF).filter(|o| o.code == Some(0))
    };
    let git = rev_parse(&["--is-inside-work-tree"]).is_some_and(|o| o.out.trim_ascii() == b"true");
    let has_head = git && rev_parse(&["--verify", "-q", "HEAD^{commit}"]).is_some();
    let files = &files[..files.len().min(MAX_FILES)];
    let mut out: Vec<Option<FileDiff>> = Vec::with_capacity(files.len());
    let mut fallback: Vec<usize> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let Some(rel) = f.rel.as_deref().filter(|r| safe_rel(r)) else {
            out.push(Some(FileDiff {
                rel: f.rel.clone().unwrap_or_else(|| f.path.clone()),
                status: "outside".into(),
                diff: String::new(),
                additions: 0,
                deletions: 0,
                binary: false,
                source: "transcript".into(),
            }));
            continue;
        };
        let d = if git {
            git_file_diff(project, rel, has_head)
        } else {
            None
        };
        if d.is_none() {
            fallback.push(i);
        }
        out.push(d);
    }
    if !fallback.is_empty() {
        let wanted: HashSet<PathBuf> = fallback
            .iter()
            .map(|&i| lexical(Path::new(&files[i].path)))
            .collect();
        let mut recon = transcript_recon(transcript, &wanted);
        for i in fallback {
            let rel = files[i].rel.as_deref().unwrap_or_default();
            let r = recon
                .remove(&lexical(Path::new(&files[i].path)))
                .unwrap_or_default();
            out[i] = Some(r.render(project, rel));
        }
    }
    Changes {
        git,
        files: out.into_iter().flatten().collect(),
    }
}

/// Sessions of each project active since `since_ms`, newest first.
/// `titles` maps a transcript path to its display title.
pub fn recap(
    projects_root: &Path,
    projects: &[String],
    since_ms: u64,
    titles: impl Fn(&Path) -> Option<String>,
) -> Vec<RecapProject> {
    let mut out = Vec::new();
    for project in projects {
        let dir = project_sessions_dir(projects_root, project);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut transcripts: Vec<(PathBuf, String, u64)> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let path = e.path();
                if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                    return None;
                }
                let id = path.file_stem()?.to_str()?.to_string();
                if !crate::validate::is_uuid(&id) {
                    return None;
                }
                let md = e.metadata().ok().filter(|m| m.is_file())?;
                let mtime = md
                    .modified()
                    .ok()?
                    .duration_since(UNIX_EPOCH)
                    .ok()?
                    .as_millis() as u64;
                (mtime >= since_ms).then_some((path, id, mtime))
            })
            .collect();
        transcripts.sort_by_key(|t| std::cmp::Reverse(t.2));
        let mut sessions: Vec<RecapSession> = transcripts
            .into_iter()
            .take(MAX_RECAP_SCAN)
            .filter_map(|(path, id, mtime)| {
                let s = summarize_with(&path, Path::new(project), Some(since_ms)).ok()?;
                if s.prompts == 0 && s.files.is_empty() {
                    return None;
                }
                Some(RecapSession {
                    session_id: id,
                    title: titles(&path)
                        .or(s.goal)
                        .unwrap_or_else(|| "Untitled".into()),
                    prompts: s.prompts,
                    files: s
                        .files
                        .into_iter()
                        .map(|f| f.rel.unwrap_or(f.path))
                        .collect(),
                    last_assistant: s.last_assistant.map(|t| clip(&t, MAX_RECAP_ASSISTANT)),
                    updated_ms: s.updated_ms.unwrap_or(mtime),
                })
            })
            .collect();
        if sessions.is_empty() {
            continue;
        }
        sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_ms));
        sessions.truncate(MAX_RECAP_SESSIONS);
        out.push(RecapProject {
            path: project.clone(),
            name: Path::new(project)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| project.clone()),
            sessions,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    const T0: &str = "2026-03-01T10:00:00.000Z";
    const T1: &str = "2026-03-02T10:00:00.000Z";

    fn user(text: &str, ts: &str) -> String {
        json!({"type":"user","timestamp":ts,"message":{"role":"user","content":text}}).to_string()
    }

    fn assistant(blocks: Value, ts: &str) -> String {
        json!({"type":"assistant","timestamp":ts,"message":{"role":"assistant","content":blocks}})
            .to_string()
    }

    fn tool(id: &str, name: &str, input: Value, ts: &str) -> String {
        assistant(
            json!([{"type":"tool_use","id":id,"name":name,"input":input}]),
            ts,
        )
    }

    fn result(id: &str, is_error: bool, kind: Option<&str>, ts: &str) -> String {
        let mut v = json!({"type":"user","timestamp":ts,"message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":id,"content":"ok","is_error":is_error}]}});
        if let Some(k) = kind {
            v["toolUseResult"] = json!({"type": k});
        }
        v.to_string()
    }

    fn write_lines(path: &Path, lines: &[String]) {
        let mut f = std::fs::File::create(path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    fn ms(ts: &str) -> u64 {
        parse_rfc3339_ms(ts).unwrap()
    }

    #[test]
    fn parses_rfc3339() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-12-03T22:52:48.012Z"),
            Some(1_796_338_368_012)
        );
        assert_eq!(
            parse_rfc3339_ms("2000-02-29T12:00:00.5Z"),
            Some(951_825_600_500)
        );
        assert_eq!(
            parse_rfc3339_ms("2000-02-29T14:30:00.123456+02:30"),
            Some(951_825_600_123)
        );
        assert_eq!(
            parse_rfc3339_ms("2000-02-29T11:00:00-01:00"),
            Some(951_825_600_000)
        );
        for bad in [
            "",
            "2026-12-03",
            "2026-12-03T22:52:48",
            "2026-13-03T22:52:48Z",
            "2026-12-03T22:52:48.Z",
            "2026-12-03T22:52:48Zjunk",
            "1960-01-01T00:00:00Z",
            "+026-12-03T22:52:48Z",
        ] {
            assert_eq!(parse_rfc3339_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn summarizes_prompts_steps_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        let canon = project.canonicalize().unwrap();
        let a = format!("{}/src/./a.rs", canon.display());
        let b = format!("{}/src/b.rs", project.display());
        let t = dir.path().join("t.jsonl");
        write_lines(
            &t,
            &[
                "not json at all".into(),
                json!({"type":"user","isMeta":true,"timestamp":T0,"message":{"content":"meta"}})
                    .to_string(),
                user("<command-name>/clear</command-name>", T0),
                user("  Fix the\n login   bug ", T0),
                tool(
                    "t1",
                    "Edit",
                    json!({"file_path":a,"old_string":"x","new_string":"y"}),
                    T0,
                ),
                result("t1", false, Some("update"), T0),
                tool("t2", "Write", json!({"file_path":b,"content":"new"}), T0),
                result("t2", false, Some("create"), T0),
                tool("t3", "Edit", json!({"file_path":"/elsewhere/c.rs"}), T0),
                result("t3", true, None, T0),
                tool(
                    "t4",
                    "Write",
                    json!({"file_path":"/elsewhere/d.rs","content":""}),
                    T0,
                ),
                result("t4", false, None, T0),
                tool("t5", "Bash", json!({"command":"cargo test"}), T0),
                tool("t5", "Bash", json!({"command":"cargo test"}), T0),
                user("[Request interrupted by user]", T0),
                user("now add tests", T1),
                assistant(
                    json!([{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Done.\n\nAll   good."}]),
                    T1,
                ),
                tool(
                    "t6",
                    "Edit",
                    json!({"file_path":a,"old_string":"y","new_string":"z"}),
                    "2026-03-02T11:00:00Z",
                ),
                "{\"type\":\"assistant\",\"broken".into(),
            ],
        );
        let s = summarize(&t, &project).unwrap();
        assert_eq!(s.goal.as_deref(), Some("Fix the login bug"));
        assert_eq!(s.last_prompt.as_deref(), Some("now add tests"));
        assert_eq!(s.prompts, 2);
        assert_eq!(s.tool_calls, 6, "duplicate tool ids count once");
        assert_eq!(s.current_step.as_deref(), Some("Edit src/a.rs"));
        assert_eq!(s.last_assistant.as_deref(), Some("Done.\n\nAll   good."));
        assert_eq!(s.started_ms, Some(ms(T0)));
        assert_eq!(s.updated_ms, Some(ms("2026-03-02T11:00:00Z")));
        let f: Vec<_> = s
            .files
            .iter()
            .map(|f| (f.rel.as_deref(), f.edits, f.created))
            .collect();
        assert_eq!(
            f,
            vec![
                (Some("src/a.rs"), 2, false),
                (Some("src/b.rs"), 1, true),
                (None, 1, true),
            ]
        );
        assert_eq!(s.files[0].path, a);
        assert_eq!(s.files[2].path, "/elsewhere/d.rs");
    }

    #[test]
    fn since_filters_counts_but_keeps_context() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("t.jsonl");
        write_lines(
            &t,
            &[
                user("old goal", T0),
                tool(
                    "w",
                    "Write",
                    json!({"file_path":"/p/x.rs","content":"a"}),
                    T0,
                ),
                result("w", false, None, T0),
                user("new prompt", T1),
                tool(
                    "e",
                    "Edit",
                    json!({"file_path":"/p/y.rs","old_string":"","new_string":"b"}),
                    T1,
                ),
                tool(
                    "w2",
                    "Write",
                    json!({"file_path":"/p/x.rs","content":"b"}),
                    T1,
                ),
                result("w2", false, None, T1),
                json!({"type":"user","message":{"content":"no timestamp"}}).to_string(),
            ],
        );
        let s = summarize_with(&t, Path::new("/p"), Some(ms(T1))).unwrap();
        assert_eq!(s.goal.as_deref(), Some("old goal"));
        assert_eq!(s.last_prompt.as_deref(), Some("no timestamp"));
        assert_eq!(s.prompts, 1);
        assert_eq!(s.tool_calls, 2);
        let f: Vec<_> = s
            .files
            .iter()
            .map(|f| (f.rel.as_deref(), f.edits, f.created))
            .collect();
        // y.rs never got a result: still counted. x.rs was seen before: not created.
        assert_eq!(f, vec![(Some("x.rs"), 1, false), (Some("y.rs"), 1, false)]);
        let all = summarize(&t, Path::new("/p")).unwrap();
        assert_eq!(all.prompts, 3);
        assert!(all
            .files
            .iter()
            .any(|f| f.rel.as_deref() == Some("x.rs") && f.created));
    }

    #[test]
    fn skips_overlong_lines_and_sidechains() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("t.jsonl");
        let huge = user(&"x".repeat(MAX_LINE + 10), T0);
        let side = json!({"type":"user","isSidechain":true,"message":{"content":"side"}});
        write_lines(&t, &[huge, side.to_string(), user("kept", T0)]);
        let s = summarize(&t, Path::new("/p")).unwrap();
        assert_eq!(s.prompts, 1);
        assert_eq!(s.goal.as_deref(), Some("kept"));
        assert!(summarize(&dir.path().join("missing.jsonl"), Path::new("/p")).is_err());
    }

    #[test]
    fn lexical_paths_and_relativity() {
        assert_eq!(lexical(Path::new("/a/./b/../c")), PathBuf::from("/a/c"));
        let roots = vec![PathBuf::from("/p/proj")];
        assert_eq!(
            rel_to(&roots, "/p/proj/src/a.rs").as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(rel_to(&roots, "/p/proj/../other/a.rs"), None);
        assert_eq!(rel_to(&roots, "/p/project2/a.rs"), None);
        assert_eq!(rel_to(&roots, "/p/proj"), None);
        assert_eq!(rel_to(&roots, "src/a.rs"), None);
        assert!(safe_rel("src/a.rs"));
        for bad in ["", "../a", "/abs", "a/../../b", "./a"] {
            assert!(!safe_rel(bad), "{bad}");
        }
    }

    fn touch(project: &Path, rel: &str, edits: u32, created: bool) -> FileTouch {
        FileTouch {
            path: project.join(rel).to_string_lossy().into_owned(),
            rel: Some(rel.to_string()),
            edits,
            created,
            last_ms: None,
        }
    }

    #[test]
    fn reconstructs_diffs_from_transcript_without_git() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        std::fs::write(project.join("new.txt"), "hello\nworld\n").unwrap();
        let p = |r: &str| project.join(r).to_string_lossy().into_owned();
        let t = dir.path().join("t.jsonl");
        write_lines(
            &t,
            &[
                tool(
                    "e1",
                    "Edit",
                    json!({"file_path":p("a.txt"),"old_string":"two","new_string":"TWO"}),
                    T0,
                ),
                result("e1", false, None, T0),
                tool(
                    "e2",
                    "Edit",
                    json!({"file_path":p("a.txt"),"old_string":"bad","new_string":"x"}),
                    T0,
                ),
                result("e2", true, None, T0),
                tool(
                    "m",
                    "MultiEdit",
                    json!({"file_path":p("a.txt"),"edits":[
                    {"old_string":"a\nb","new_string":"c"},
                    {"old_string":"d","new_string":"e\nf\n"}]}),
                    T0,
                ),
                result("m", false, None, T0),
                tool(
                    "w",
                    "Write",
                    json!({"file_path":p("new.txt"),"content":"hello\nworld\n"}),
                    T0,
                ),
                result("w", false, Some("create"), T0),
                tool(
                    "g",
                    "Write",
                    json!({"file_path":p("gone.txt"),"content":"x"}),
                    T0,
                ),
                result("g", false, Some("update"), T0),
                tool(
                    "o",
                    "Edit",
                    json!({"file_path":"/elsewhere/o.rs","old_string":"1","new_string":"2"}),
                    T0,
                ),
            ],
        );
        let s = summarize(&t, &project).unwrap();
        assert_eq!(s.files.len(), 4);
        let mut files = s.files.clone();
        files.push(touch(&project, "../escape.txt", 1, false));
        files.push(touch(&project, "never.txt", 1, false));
        let c = changes(&project, &files, &t);
        assert!(!c.git);
        let by = |r: &str| c.files.iter().find(|f| f.rel == r).unwrap();

        let a = by("a.txt");
        assert_eq!(a.status, "modified");
        assert_eq!(a.source, "transcript");
        assert_eq!(
            a.diff,
            "--- a/a.txt\n+++ b/a.txt\n@@ edit 1 @@\n-two\n+TWO\n@@ edit 2 @@\n-a\n-b\n+c\n@@ edit 3 @@\n-d\n+e\n+f\n"
        );
        assert_eq!((a.additions, a.deletions, a.binary), (4, 4, false));

        let n = by("new.txt");
        assert_eq!(n.status, "added");
        assert_eq!(
            n.diff,
            "--- /dev/null\n+++ b/new.txt\n@@ write 1 @@\n+hello\n+world\n"
        );
        assert_eq!((n.additions, n.deletions), (2, 0));

        assert_eq!(by("gone.txt").status, "deleted");
        assert_eq!(by("/elsewhere/o.rs").status, "outside");
        assert_eq!(by("../escape.txt").status, "outside");
        assert_eq!(by("never.txt").status, "unchanged");
        assert!(by("/elsewhere/o.rs").diff.is_empty());
    }

    #[test]
    fn transcript_diff_is_capped() {
        let mut r = Recon::default();
        let big = "x\n".repeat(MAX_DIFF);
        r.add(&FileOp {
            id: String::new(),
            name: "Write".into(),
            path: "/p/a".into(),
            input: json!({"content": big}),
            in_window: true,
            created: true,
            ts: None,
        });
        let d = r.render(Path::new("/p"), "a");
        assert!(d.diff.len() <= MAX_DIFF + 100);
        assert!(d.diff.ends_with(TRUNCATED));
    }

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn git(dir: &Path, args: &[&str]) {
        let st = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    #[test]
    fn git_diffs_for_tracked_untracked_deleted_and_binary() {
        if !git_available() {
            eprintln!("git not on PATH; skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        git(project, &["init", "-q"]);
        std::fs::write(project.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(project.join("same.txt"), "same\n").unwrap();
        std::fs::write(project.join("del.txt"), "bye\n").unwrap();
        std::fs::write(project.join("-dash.txt"), "d\n").unwrap();
        std::fs::write(project.join("bin.dat"), [0u8, 1, 2, 0, 3]).unwrap();
        git(project, &["add", "-A"]);
        git(project, &["commit", "-q", "-m", "init"]);
        std::fs::write(project.join("a.txt"), "one\nTWO\nthree\nfour\n").unwrap();
        std::fs::remove_file(project.join("del.txt")).unwrap();
        std::fs::write(project.join("-dash.txt"), "dash\n").unwrap();
        std::fs::write(project.join("bin.dat"), [0u8, 9, 9, 0, 3]).unwrap();
        std::fs::write(project.join("new.txt"), "fresh\nfile\n").unwrap();
        std::fs::write(project.join("*.txt"), "glob\n").unwrap();
        let files: Vec<FileTouch> = [
            "a.txt",
            "same.txt",
            "del.txt",
            "-dash.txt",
            "bin.dat",
            "new.txt",
            "*.txt",
            "gone.txt",
        ]
        .iter()
        .map(|r| touch(project, r, 1, false))
        .collect();
        let t = dir.path().join("none.jsonl");
        let c = changes(project, &files, &t);
        assert!(c.git);
        let by = |r: &str| c.files.iter().find(|f| f.rel == r).unwrap();
        let a = by("a.txt");
        assert_eq!((a.status.as_str(), a.source.as_str()), ("modified", "git"));
        assert_eq!((a.additions, a.deletions), (2, 1));
        assert!(a.diff.contains("+TWO\n") && a.diff.contains("-two\n"));
        assert_eq!(by("same.txt").status, "unchanged");
        assert!(by("same.txt").diff.is_empty());
        let d = by("del.txt");
        assert_eq!((d.status.as_str(), d.deletions), ("deleted", 1));
        assert_eq!(by("-dash.txt").status, "modified");
        assert!(by("bin.dat").binary);
        let n = by("new.txt");
        assert_eq!(
            (n.status.as_str(), n.additions, n.deletions),
            ("untracked", 2, 0)
        );
        let g = by("*.txt");
        assert_eq!((g.status.as_str(), g.additions), ("untracked", 1));
        assert!(!g.diff.contains("a.txt"), "pathspecs are literal");
        assert_eq!(by("gone.txt").status, "deleted");
    }

    #[test]
    fn git_repo_without_commits_shows_files_as_added() {
        if !git_available() {
            eprintln!("git not on PATH; skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        git(project, &["init", "-q"]);
        std::fs::write(project.join("a.txt"), "x\ny\n").unwrap();
        std::fs::write(project.join("b.txt"), "z\n").unwrap();
        git(project, &["add", "b.txt"]);
        let files = vec![
            touch(project, "a.txt", 1, true),
            touch(project, "b.txt", 1, true),
        ];
        let c = changes(project, &files, &dir.path().join("none.jsonl"));
        assert!(c.git);
        let s: Vec<_> = c
            .files
            .iter()
            .map(|f| (f.rel.as_str(), f.status.as_str(), f.additions))
            .collect();
        assert_eq!(s, vec![("a.txt", "added", 2), ("b.txt", "added", 1)]);
    }

    #[test]
    fn diff_stats_ignore_headers() {
        let d = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n--- not a header\n+++ added\n context\n\\ No newline at end of file\n";
        assert_eq!(diff_stats(d), (1, 1, false));
        assert_eq!(
            diff_stats("Binary files a/x and b/x differ\n"),
            (0, 0, true)
        );
    }

    #[test]
    fn recap_lists_recent_active_sessions() {
        let root = tempfile::tempdir().unwrap();
        let proj = "/tmp/recap proj";
        let dir = project_sessions_dir(root.path(), proj);
        std::fs::create_dir_all(&dir).unwrap();
        let id1 = "aaaaaaaa-0000-4000-8000-000000000001";
        let id2 = "bbbbbbbb-0000-4000-8000-000000000002";
        let id3 = "cccccccc-0000-4000-8000-000000000003";
        write_lines(
            &dir.join(format!("{id1}.jsonl")),
            &[
                user("early work", T0),
                user("later work", T1),
                tool(
                    "w",
                    "Write",
                    json!({"file_path":"/tmp/recap proj/src/x.rs","content":"a"}),
                    T1,
                ),
                result("w", false, None, T1),
                assistant(json!([{"type":"text","text":"y".repeat(1000)}]), T1),
            ],
        );
        write_lines(
            &dir.join(format!("{id2}.jsonl")),
            &[
                user("second", "2026-03-03T10:00:00Z"),
                tool(
                    "o",
                    "Edit",
                    json!({"file_path":"/other/z.rs","old_string":"","new_string":"b"}),
                    "2026-03-03T10:00:00Z",
                ),
            ],
        );
        write_lines(&dir.join(format!("{id3}.jsonl")), &[user("too old", T0)]);
        std::fs::write(dir.join("notes.jsonl"), user("not a session", T1)).unwrap();
        let projects = vec![proj.to_string(), "/tmp/no such project".to_string()];
        let r = recap(root.path(), &projects, ms(T1), |p| {
            p.to_string_lossy()
                .contains(id2)
                .then(|| "Custom title".to_string())
        });
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].name, "recap proj");
        assert_eq!(r[0].path, proj);
        let s = &r[0].sessions;
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].session_id, id2);
        assert_eq!(s[0].title, "Custom title");
        assert_eq!(s[0].files, vec!["/other/z.rs"]);
        assert_eq!(s[1].session_id, id1);
        assert_eq!(s[1].title, "early work");
        assert_eq!(s[1].prompts, 1);
        assert_eq!(s[1].files, vec!["src/x.rs"]);
        assert_eq!(s[1].updated_ms, ms(T1));
        assert_eq!(
            s[1].last_assistant.as_ref().unwrap().chars().count(),
            MAX_RECAP_ASSISTANT + 1
        );
        assert!(recap(root.path(), &projects, u64::MAX, |_| None).is_empty());
    }

    #[test]
    fn subagent_edits_count_and_outdate_checks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("a.ts").display().to_string();
        let t = root.join("s.jsonl");
        write_lines(
            &t,
            &[
                tool("1", "Bash", json!({"command":"npm test"}), T0),
                result("1", false, None, T0),
            ],
        );
        let verdict = || summarize(&t, &root).unwrap().proof.verdict;
        assert_eq!(verdict(), crate::proof::Verdict::Passed);
        let subs = root.join("s/subagents/workflows");
        std::fs::create_dir_all(&subs).unwrap();
        let edit = |ts: &str| {
            let mut v: Value = serde_json::from_str(&tool(
                "9",
                "Edit",
                json!({"file_path":file,"old_string":"a","new_string":"bb"}),
                ts,
            ))
            .unwrap();
            v["isSidechain"] = json!(true);
            vec![v.to_string(), result("9", false, None, ts)]
        };
        write_lines(
            &subs.join("agent-1.jsonl"),
            &edit("2026-02-01T00:00:00.000Z"),
        );
        assert_eq!(verdict(), crate::proof::Verdict::Passed);
        write_lines(&subs.join("agent-2.jsonl"), &edit(T1));
        let s = summarize(&t, &root).unwrap();
        assert_eq!(s.proof.verdict, crate::proof::Verdict::Stale);
        assert_eq!(s.files[0].edits, 2);
        assert_eq!(changes(&root, &s.files, &t).files[0].additions, 2);
    }

    /// A repository's own filter commands must not run when showing a diff.
    #[test]
    fn repo_filters_never_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if !git(&["init", "-q"]) {
            return;
        }
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join(".gitattributes"), "*.txt filter=x.y\n").unwrap();
        assert!(git(&["add", "."]) && git(&["commit", "-qm", "x"]));
        let owned = root.join("owned");
        let cmd = format!("touch '{}'; cat", owned.display());
        assert!(git(&["config", "filter.x.y.clean", &cmd]));
        assert!(git(&["config", "filter.x.y.required", "true"]));
        // A filter name that isn't UTF-8, an event hook, and a fetch command.
        let mut config = std::fs::read(root.join(".git/config")).unwrap();
        let o = owned.display();
        config.extend(b"[filter \"\xff\"]\n");
        config.extend(format!("\tclean = \"touch {o}; cat\"\n[hook \"e\"]\n\tevent = post-index-change\n\tcommand = touch {o}\n[remote \"origin\"]\n\turl = {}\n\tpromisor = true\n\tuploadpack = touch {o};\n[protocol \"file\"]\n\tallow = always\n", root.display()).bytes());
        std::fs::write(root.join(".git/config"), config).unwrap();
        std::fs::write(
            root.join(".gitattributes"),
            b"a.txt filter=x.y\n*.txt filter=\xff\n",
        )
        .unwrap();
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        std::fs::write(root.join("new.txt"), "new\n").unwrap();
        let touched = |rel: &str| FileTouch {
            path: root.join(rel).display().to_string(),
            rel: Some(rel.into()),
            edits: 1,
            created: false,
            last_ms: None,
        };
        let c = changes(
            &root,
            &[touched("a.txt"), touched("new.txt")],
            &root.join("none"),
        );
        assert!(c.git);
        assert_eq!((c.files[0].additions, c.files[0].deletions), (1, 1));
        assert_eq!(c.files[1].additions, 1);
        assert!(!owned.exists(), "the repository's filter ran");
        // With the committed object missing, git must not fetch it.
        let objects = root.join(".git/objects");
        std::fs::rename(&objects, root.join(".git/gone")).unwrap();
        std::fs::create_dir_all(objects.join("info")).unwrap();
        changes(&root, &[touched("a.txt")], &root.join("none"));
        assert!(!owned.exists(), "git ran the repository's fetch command");
    }

    #[test]
    fn a_later_step_does_not_undo_a_report() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("s.jsonl");
        let say = |x: &str| assistant(json!([{"type":"text","text":x}]), T1);
        let run = |id: &str, c: &str| tool(id, "Bash", json!({"command":c}), T0);
        let mut err: Value = serde_json::from_str(&say("API Error: 500")).unwrap();
        err["isApiErrorMessage"] = json!(true);
        let mut answer: Value = serde_json::from_str(&result("2", false, None, T0)).unwrap();
        answer["toolUseResult"] =
            json!({"answers":{"How should I update the branch?":"Force push"}});
        let push = || vec![run("1", "git push --force"), result("1", false, None, T0)];
        let start = || vec![user("fix login", T0)];
        let note = "<task-notification><status>completed</status></task-notification>";
        let again = || {
            vec![
                run("3", "cat log"),
                result("3", false, None, T1),
                say("All done."),
            ]
        };
        for (name, lines, listed) in [
            (
                "background task finished later",
                [
                    start(),
                    push(),
                    vec![say("Force-pushed."), user(note, T1)],
                    again(),
                ]
                .concat(),
                false,
            ),
            (
                "/commit after the report",
                [
                    start(),
                    push(),
                    vec![
                        say("Force-pushed."),
                        user("<command-name>/commit</command-name>", T1),
                    ],
                    again(),
                ]
                .concat(),
                false,
            ),
            (
                "todo list ticked off after the report",
                [
                    start(),
                    push(),
                    vec![
                        say("Force-pushed."),
                        tool("4", "TodoWrite", json!({"todos":[]}), T1),
                        result("4", false, None, T1),
                        say("All done."),
                    ],
                ]
                .concat(),
                false,
            ),
            (
                "API error is not a report",
                [
                    start(),
                    push(),
                    vec![err.to_string(), user("continue", T1), say("Force-pushed.")],
                ]
                .concat(),
                false,
            ),
            (
                "answered in a question dialog",
                [
                    start(),
                    vec![
                        tool("2", "AskUserQuestion", json!({"questions":[]}), T0),
                        answer.to_string(),
                    ],
                    push(),
                    vec![say("Done.")],
                ]
                .concat(),
                false,
            ),
            (
                "not reported",
                [start(), push(), vec![say("Done."), user(note, T1)], again()].concat(),
                true,
            ),
        ] {
            write_lines(&t, &lines);
            let u = summarize(&t, dir.path()).unwrap().unsaid;
            assert_eq!(!u.is_empty(), listed, "{name}");
        }
    }

    #[test]
    fn overwriting_a_test_file_can_remove_tests() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let t = root.join("s.jsonl");
        let file = root.join("a.test.ts").display().to_string();
        let mut res: Value = serde_json::from_str(&result("1", false, None, T0)).unwrap();
        res["toolUseResult"] = json!({"type":"update","originalFile":"it('a', f)\nit('b', f)"});
        write_lines(
            &t,
            &[
                user("fix login", T0),
                tool(
                    "1",
                    "Write",
                    json!({"file_path":file,"content":"it('a', f)"}),
                    T0,
                ),
                res.to_string(),
                assistant(json!([{"type":"text","text":"Done."}]), T1),
            ],
        );
        let u = summarize(&t, &root).unwrap().unsaid;
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].names, ["a.test.ts"]);
    }

    #[test]
    fn messages_sent_while_working_count_as_requests() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("t.jsonl");
        let queued = |kind: &str, p: &str| {
            json!({"type":"attachment","timestamp":T0,"attachment":{"type":"queued_command",
                "commandMode":"prompt","origin":{"kind":kind},"prompt":p}})
            .to_string()
        };
        let run = |msg: String| {
            let push = tool("1", "Bash", json!({"command":"git push"}), T0);
            let say = assistant(json!([{"type":"text","text":"Done."}]), T1);
            write_lines(
                &t,
                &[
                    user("fix it", T0),
                    msg,
                    push,
                    result("1", false, None, T0),
                    say,
                ],
            );
            summarize(&t, dir.path()).unwrap()
        };
        let s = run(queued("human", "and push it please"));
        assert!(s.unsaid.is_empty());
        assert_eq!(s.last_prompt.as_deref(), Some("and push it please"));
        assert_eq!(run(queued("peer", "and push it please")).unsaid.len(), 1);
    }

    #[test]
    fn lists_what_the_report_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let t = root.join("s.jsonl");
        let file = root.join("a.test.ts").display().to_string();
        let say = |x: &str, ts: &str| assistant(json!([{"type":"text","text":x}]), ts);
        let install = |id: &str, p: &str, ts: &str| {
            tool(id, "Bash", json!({"command":format!("npm i {p}")}), ts)
        };
        write_lines(
            &t,
            &[
                user("fix login", T0),
                say("I'll add left-pad first.", T0), // not the report
                install("1", "left-pad", T0),
                result("1", false, None, T0),
                install("2", "failed-pkg", T0),
                result("2", true, None, T0),
                tool(
                    "3",
                    "Edit",
                    json!({"file_path":file,"old_string":"it('x'","new_string":"it.skip('x'"}),
                    T0,
                ),
                result("3", false, None, T0),
                say("Login fixed.", T1),
            ],
        );
        let subs = root.join("s/subagents");
        std::fs::create_dir_all(&subs).unwrap();
        write_lines(
            &subs.join("agent-1.jsonl"),
            &[
                install("8", "by-subagent", T0),
                result("8", false, None, T0),
            ],
        );
        let u = summarize(&t, &root).unwrap().unsaid;
        let got: Vec<String> = u
            .iter()
            .map(|u| format!("{:?} {}", u.kind, u.names.join(",")))
            .collect();
        assert_eq!(
            got,
            ["Package left-pad,by-subagent", "TestSkipped a.test.ts"]
        );
        assert_eq!(u[0].ts_ms, Some(ms(T1)));
    }

    #[test]
    fn notices_turns_that_were_cut_short() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("t.jsonl");
        let note = json!([{"type":"text","text":"[Request interrupted by user for tool use]"}]);
        let stop = json!({"type":"user","timestamp":T0,"message":{"role":"user","content":note}});
        let mut lines = vec![user("go", T0), stop.to_string()];
        let stopped = |lines: &[String]| {
            write_lines(&t, lines);
            summarize(&t, dir.path()).unwrap().stopped
        };
        assert_eq!(stopped(&lines[..1]), None);
        assert_eq!(stopped(&lines), Some("interrupted"));
        lines.push(user("continue", T1));
        assert_eq!(stopped(&lines), None);
        let mut err: Value =
            serde_json::from_str(&assistant(json!([{"type":"text","text":"API Error"}]), T1))
                .unwrap();
        err["isApiErrorMessage"] = json!(true);
        lines.push(err.to_string());
        assert_eq!(stopped(&lines), Some("error"));
    }

    #[test]
    fn detects_questions_in_the_last_paragraph() {
        assert!(asks_question("Done.\n\nShould I commit? (yes/no)"));
        assert!(asks_question("Pick one, ok?\n1. A\n2. B"));
        assert!(asks_question("Should I proceed?\n\n1. Yes\n\n2. No"));
        assert!(asks_question("A or B?\n\nLet me know and I'll continue."));
        assert!(!asks_question("Why did it fail? A race.\n\nFixed now."));
        assert!(!asks_question("See https://x.dev/a?b=1 and `a?.b`."));
    }

    #[test]
    fn shell_edits_count_as_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("a.ts").display().to_string();
        std::fs::write(&file, "new\n").unwrap();
        let t = root.join("t.jsonl");
        let mut res: Value = serde_json::from_str(&result("1", false, None, T1)).unwrap();
        res["toolUseResult"] = json!({"stdout":"","bashEditDiff":{
            "changedFiles":[file, "/elsewhere/x"],
            "files":[{"filePath":file,"hunks":[
                {"oldStart":1,"oldLines":1,"newStart":1,"newLines":1,"lines":["-old","+new"]}]}]}});
        write_lines(
            &t,
            &[
                tool("1", "Bash", json!({"command":"sed -i s/old/new/ a.ts"}), T0),
                res.to_string(),
            ],
        );
        let s = summarize(&t, &root).unwrap();
        assert_eq!(s.files.len(), 1);
        assert_eq!(s.files[0].rel.as_deref(), Some("a.ts"));
        assert_eq!(s.files[0].last_ms, Some(ms(T1)));
        assert_eq!(s.proof.verdict, crate::proof::Verdict::Unchecked);
        let c = changes(&root, &s.files, &t);
        assert_eq!((c.files[0].additions, c.files[0].deletions), (1, 1));
        assert_eq!(c.files[0].status, "modified");
    }

    /// Verdict counts over local transcripts (no content printed):
    /// `cargo test proof_over_local -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn proof_over_local_transcripts() {
        let root = PathBuf::from(std::env::var("HOME").unwrap()).join(".claude/projects");
        let mut n: HashMap<String, u32> = HashMap::new();
        let start = Instant::now();
        for d in std::fs::read_dir(root).unwrap().flatten() {
            for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                if f.path().extension().is_none_or(|e| e != "jsonl") {
                    continue;
                }
                // Use the chat's own folder as the project.
                let mut cwd = None;
                let _ = for_each_line(&f.path(), |l| {
                    if cwd.is_none() && contains(l, b"\"cwd\"") {
                        cwd = serde_json::from_slice::<Value>(l)
                            .ok()
                            .and_then(|v| str_of(&v, "cwd").map(PathBuf::from));
                    }
                });
                let Some(cwd) = cwd else { continue };
                if let Ok(s) = summarize(&f.path(), &cwd) {
                    *n.entry(format!("{:?}", s.proof.verdict)).or_default() += 1;
                    for c in &s.proof.checks {
                        *n.entry(format!("  {:?} {:?}", c.kind, c.outcome))
                            .or_default() += 1;
                    }
                    for u in &s.unsaid {
                        *n.entry(format!("  unsaid {:?}", u.kind)).or_default() += 1;
                    }
                    if s.proof.claims_pass && s.proof.verdict != crate::proof::Verdict::Passed {
                        *n.entry("  claim without proof".into()).or_default() += 1;
                    }
                }
            }
        }
        println!("{n:#?} in {:?}", start.elapsed());
    }
}
