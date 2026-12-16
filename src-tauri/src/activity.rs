//! What a chat is running right now: background shells, subagents, monitors,
//! scheduled wakeups/crons and the current foreground tool, derived from the
//! session transcript (the source of truth) and read incrementally.
//!
//! Record shapes relied on (Claude Code 2.1.x):
//!  * assistant `tool_use` blocks: `Bash{command,description,run_in_background}`,
//!    `Agent|Task{description,subagent_type,run_in_background}`,
//!    `Monitor{command,description,timeout_ms}`, `TaskStop{task_id|shell_id}`,
//!    `KillShell|KillBash{shell_id}`, `ScheduleWakeup{delaySeconds,reason,stop}`,
//!    `CronCreate{cron,prompt,recurring}`, `CronDelete{id}`;
//!  * user `tool_result` blocks with the record's `toolUseResult`:
//!    Bash `{backgroundTaskId, backgroundOutputPath?}`, Agent
//!    `{status:"async_launched"|"completed", agentId, totalToolUseCount?,
//!    totalDurationMs?}`, Monitor `{taskId,timeoutMs,persistent}`, TaskStop
//!    `{task_id}`, ScheduleWakeup `{scheduledFor}`, CronCreate `{id,
//!    humanSchedule, recurring, nextFireAt}`, TaskOutput/BashOutput
//!    `{status|task.status}`;
//!  * `<task-notification>` text (user records and queue-operation enqueues)
//!    with `<task-id> <tool-use-id> <output-file> <status> <summary> <event>`;
//!  * attachment `task_status{taskId,taskType,status,description,outputFilePath}`;
//!  * system `scheduled_task_fire{taskId}`.
//!
//! Subagent transcripts live at `<session>/subagents/agent-<agentId>.jsonl`
//! (with `agent-<agentId>.meta.json` = `{agentType, description}`).

use crate::insight::parse_rfc3339_ms;
use crate::transcript::tool_summary;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_LINE: usize = 8 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;
/// Ended items kept per chat.
const KEEP_ENDED: usize = 40;
const MAX_TITLE: usize = 120;
const MAX_DETAIL: usize = 160;
/// A running agent whose transcript hasn't changed for this long is "unknown".
const AGENT_STALE_MS: u64 = 30 * 60 * 1000;
/// Output tail limits.
const MAX_OUTPUT: u64 = 256 * 1024;
const AGENT_TAIL: u64 = 512 * 1024;
const MAX_STEPS: usize = 120;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// shell | agent | monitor | wakeup | cron | tool
    pub kind: &'static str,
    /// Stable key: the tool_use id that started it.
    pub id: String,
    /// Claude's task id (shell/monitor/agent id, cron id).
    pub task_id: Option<String>,
    pub title: String,
    /// Agent type, tool name or schedule.
    pub sub: Option<String>,
    /// running | scheduled | completed | failed | killed | stopped | unknown
    pub status: String,
    pub background: bool,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// Current step / last event / exit summary.
    pub detail: Option<String>,
    pub exit_code: Option<i64>,
    pub tool_count: Option<u64>,
    /// Output or steps can be shown (activity_output).
    pub has_output: bool,
    /// Wakeup/cron: when it fires next.
    pub due_ms: Option<u64>,
}

#[derive(Debug, Clone)]
struct Track {
    item: Item,
    output: Option<PathBuf>,
    agent_id: Option<String>,
    /// Monitor timeout.
    timeout_ms: Option<u64>,
}

impl Track {
    fn running(&self) -> bool {
        matches!(self.item.status.as_str(), "running" | "scheduled")
    }
    fn end(&mut self, status: &str, ts: u64) {
        if self.running() {
            self.item.status = status.to_string();
            self.item.ended_ms = Some(ts.max(self.item.started_ms));
        }
    }
}

struct PendingTool {
    name: String,
    input: Value,
    ts: u64,
}

fn clip(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        return one;
    }
    let mut t: String = one.chars().take(max).collect();
    t.push('…');
    t
}

fn s_of<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// Text inside `<name>…</name>` in `block`.
fn tag<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&close)? + start;
    Some(block[start..end].trim())
}

/// "… exit code 3 …" → 3
fn exit_code_in(s: &str) -> Option<i64> {
    let i = s.find("exit code")? + "exit code".len();
    let digits: String = s[i..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse().ok()
}

/// Incremental parser of one session transcript.
#[derive(Default)]
pub struct Parser {
    tracks: Vec<Track>,
    /// tool_use id / task id → index in `tracks`.
    keys: HashMap<String, usize>,
    pending: HashMap<String, PendingTool>,
    /// The most recent foreground tool call still waiting for its result.
    fg: Option<String>,
    pub last_ms: u64,
}

impl Parser {
    fn find(&self, key: &str) -> Option<usize> {
        self.keys.get(key).copied()
    }

    fn add(&mut self, t: Track) -> usize {
        let i = self.tracks.len();
        self.keys.insert(t.item.id.clone(), i);
        if let Some(tid) = &t.item.task_id {
            self.keys.insert(tid.clone(), i);
        }
        self.tracks.push(t);
        i
    }

    fn alias(&mut self, i: usize, task_id: &str) {
        self.tracks[i].item.task_id = Some(task_id.to_string());
        self.keys.insert(task_id.to_string(), i);
    }

    fn new_track(kind: &'static str, id: &str, title: String, ts: u64) -> Track {
        Track {
            item: Item {
                kind,
                id: id.to_string(),
                task_id: None,
                title,
                sub: None,
                status: "running".into(),
                background: true,
                started_ms: ts,
                ended_ms: None,
                detail: None,
                exit_code: None,
                tool_count: None,
                has_output: false,
                due_ms: None,
            },
            output: None,
            agent_id: None,
            timeout_ms: None,
        }
    }

    /// Feed one JSONL line.
    pub fn feed_line(&mut self, line: &str) {
        const MARKERS: [&str; 5] = [
            "\"tool_use\"",
            "\"tool_result\"",
            "<task-notification>",
            "\"task_status\"",
            "scheduled_task_fire",
        ];
        if !MARKERS.iter().any(|m| line.contains(m)) {
            if let Some(ts) = quick_ts(line) {
                self.last_ms = self.last_ms.max(ts);
            }
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        self.feed(&v);
    }

    pub fn feed(&mut self, v: &Value) {
        let ts = s_of(v, "timestamp")
            .and_then(parse_rfc3339_ms)
            .unwrap_or(self.last_ms);
        self.last_ms = self.last_ms.max(ts);
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let content = v.pointer("/message/content");
        match s_of(v, "type").unwrap_or("") {
            "assistant" => {
                for b in content.and_then(Value::as_array).into_iter().flatten() {
                    if s_of(b, "type") == Some("tool_use") {
                        self.on_tool_use(b, ts);
                    }
                }
            }
            "user" => match content {
                Some(Value::String(s)) => self.on_text(s, ts),
                Some(Value::Array(blocks)) => {
                    for b in blocks {
                        match s_of(b, "type") {
                            Some("tool_result") => {
                                self.on_tool_result(b, v.get("toolUseResult"), ts)
                            }
                            Some("text") => {
                                if let Some(t) = s_of(b, "text") {
                                    self.on_text(t, ts);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
            "queue-operation" => {
                if s_of(v, "operation") == Some("enqueue") {
                    if let Some(s) = s_of(v, "content") {
                        self.on_text(s, ts);
                    }
                }
            }
            "attachment" => {
                if let Some(a) = v.get("attachment") {
                    if s_of(a, "type") == Some("task_status") {
                        self.on_task_status(a, ts);
                    }
                }
            }
            "system" => {
                if s_of(v, "subtype") == Some("scheduled_task_fire") {
                    if let Some(i) = s_of(v, "taskId").and_then(|id| self.find(id)) {
                        let t = &mut self.tracks[i];
                        t.item.detail = Some("Fired".into());
                        if t.item.kind == "cron" && t.item.sub.as_deref() != Some("recurring") {
                            t.end("completed", ts);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn on_tool_use(&mut self, b: &Value, ts: u64) {
        let (Some(id), Some(name)) = (s_of(b, "id"), s_of(b, "name")) else {
            return;
        };
        let input = b.get("input").cloned().unwrap_or(Value::Null);
        let bg = input.get("run_in_background").and_then(Value::as_bool) == Some(true);
        match name {
            "Bash" if bg => {
                let title = clip(
                    s_of(&input, "description")
                        .or(s_of(&input, "command"))
                        .unwrap_or("command"),
                    MAX_TITLE,
                );
                let mut t = Self::new_track("shell", id, title, ts);
                t.item.sub = s_of(&input, "command").map(|c| clip(c, MAX_TITLE));
                self.add(t);
            }
            "Agent" | "Task" => {
                let title = clip(s_of(&input, "description").unwrap_or("agent"), MAX_TITLE);
                let mut t = Self::new_track("agent", id, title, ts);
                t.item.sub = Some(
                    s_of(&input, "subagent_type")
                        .unwrap_or("general-purpose")
                        .to_string(),
                );
                t.item.background = bg;
                t.item.has_output = true;
                self.add(t);
            }
            "Monitor" => {
                let title = clip(
                    s_of(&input, "description")
                        .or(s_of(&input, "command"))
                        .unwrap_or("monitor"),
                    MAX_TITLE,
                );
                let mut t = Self::new_track("monitor", id, title, ts);
                t.timeout_ms = input.get("timeout_ms").and_then(Value::as_u64);
                self.add(t);
            }
            _ => {
                if !bg {
                    self.fg = Some(id.to_string());
                }
            }
        }
        self.pending.insert(
            id.to_string(),
            PendingTool {
                name: name.to_string(),
                input,
                ts,
            },
        );
    }

    fn on_tool_result(&mut self, b: &Value, r: Option<&Value>, ts: u64) {
        let Some(id) = s_of(b, "tool_use_id") else {
            return;
        };
        if self.fg.as_deref() == Some(id) {
            self.fg = None;
        }
        let Some(p) = self.pending.remove(id) else {
            return;
        };
        let is_error = b.get("is_error").and_then(Value::as_bool) == Some(true);
        let r = r.filter(|r| r.is_object());
        let rs = |k: &str| r.and_then(|r| s_of(r, k));
        match p.name.as_str() {
            "Bash" => {
                let Some(task) = rs("backgroundTaskId") else {
                    if let Some(i) = self.find(id) {
                        // A background launch that failed.
                        self.tracks[i].end(if is_error { "failed" } else { "completed" }, ts);
                    }
                    return;
                };
                let i = match self.find(id) {
                    Some(i) => i,
                    None => {
                        // Moved to the background (Ctrl+B or its timeout).
                        let title = clip(
                            s_of(&p.input, "description")
                                .or(s_of(&p.input, "command"))
                                .unwrap_or("command"),
                            MAX_TITLE,
                        );
                        let mut t = Self::new_track("shell", id, title, p.ts);
                        t.item.sub = s_of(&p.input, "command").map(|c| clip(c, MAX_TITLE));
                        self.add(t)
                    }
                };
                self.alias(i, task);
                if let Some(out) = rs("backgroundOutputPath") {
                    self.tracks[i].output = Some(PathBuf::from(out));
                }
                self.tracks[i].item.has_output = true;
            }
            "Agent" | "Task" => {
                let Some(i) = self.find(id) else { return };
                if let Some(a) = rs("agentId") {
                    self.tracks[i].agent_id = Some(a.to_string());
                    self.alias(i, a);
                }
                if let Some(a) = rs("agentType") {
                    self.tracks[i].item.sub = Some(a.to_string());
                }
                match rs("status") {
                    Some("async_launched") | Some("remote_launched") => {
                        self.tracks[i].item.background = true;
                        if let Some(t) = rs("taskId") {
                            self.alias(i, t);
                        }
                    }
                    _ if is_error => self.tracks[i].end("failed", ts),
                    _ => {
                        let t = &mut self.tracks[i];
                        t.item.tool_count = r
                            .and_then(|r| r.get("totalToolUseCount"))
                            .and_then(Value::as_u64)
                            .or(t.item.tool_count);
                        if let Some(d) = r
                            .and_then(|r| r.get("totalDurationMs"))
                            .and_then(Value::as_u64)
                        {
                            t.end("completed", t.item.started_ms + d);
                        } else {
                            t.end("completed", ts);
                        }
                    }
                }
            }
            "Monitor" => {
                let Some(i) = self.find(id) else { return };
                if is_error {
                    self.tracks[i].end("failed", ts);
                    return;
                }
                if let Some(t) = rs("taskId") {
                    self.alias(i, t);
                }
                let t = &mut self.tracks[i];
                t.timeout_ms = r
                    .and_then(|r| r.get("timeoutMs"))
                    .and_then(Value::as_u64)
                    .or(t.timeout_ms);
                if r.and_then(|r| r.get("persistent")).and_then(Value::as_bool) == Some(true) {
                    t.timeout_ms = None;
                }
                t.item.has_output = true;
            }
            "TaskStop" | "KillShell" | "KillBash" => {
                if is_error {
                    return;
                }
                let target = rs("task_id")
                    .or(s_of(&p.input, "task_id"))
                    .or(s_of(&p.input, "shell_id"));
                if let Some(i) = target.and_then(|t| self.find(t)) {
                    self.tracks[i].end("killed", ts);
                }
            }
            "TaskOutput" | "BashOutput" | "AgentOutputTool" | "BashOutputTool" => {
                let task = r.and_then(|r| r.get("task")).unwrap_or(&Value::Null);
                let status = s_of(task, "status").or(rs("status"));
                let target = s_of(task, "task_id")
                    .or(rs("shellId"))
                    .or(s_of(&p.input, "task_id"))
                    .or(s_of(&p.input, "bash_id"))
                    .or(s_of(&p.input, "shell_id"));
                if let (Some(st), Some(i)) = (status, target.and_then(|t| self.find(t))) {
                    if matches!(st, "completed" | "failed" | "killed") {
                        let code = task
                            .get("exitCode")
                            .or(r.and_then(|r| r.get("exitCode")))
                            .and_then(Value::as_i64);
                        let t = &mut self.tracks[i];
                        t.item.exit_code = code.or(t.item.exit_code);
                        t.end(st, ts);
                    }
                }
            }
            "ScheduleWakeup" => {
                // Only one wakeup is pending at a time: a new one replaces it.
                for t in self.tracks.iter_mut().filter(|t| t.item.kind == "wakeup") {
                    match t.item.due_ms {
                        Some(d) if d <= ts => t.end("completed", d),
                        _ => t.end("stopped", ts),
                    }
                }
                let stop = p.input.get("stop").and_then(Value::as_bool) == Some(true)
                    || r.and_then(|r| r.get("stopped")).and_then(Value::as_bool) == Some(true);
                let due = r
                    .and_then(|r| r.get("scheduledFor"))
                    .and_then(Value::as_u64);
                if stop || is_error || due.is_none() {
                    return;
                }
                let title = clip(s_of(&p.input, "reason").unwrap_or("Wake up"), MAX_TITLE);
                let mut t = Self::new_track("wakeup", id, title, p.ts);
                t.item.status = "scheduled".into();
                t.item.due_ms = due;
                t.item.background = false;
                self.add(t);
            }
            "CronCreate" => {
                let Some(cid) = rs("id").filter(|_| !is_error) else {
                    return;
                };
                let title = clip(
                    s_of(&p.input, "prompt").unwrap_or("Scheduled prompt"),
                    MAX_TITLE,
                );
                let mut t = Self::new_track("cron", id, title, p.ts);
                t.item.status = "scheduled".into();
                let recurring =
                    r.and_then(|r| r.get("recurring")).and_then(Value::as_bool) == Some(true);
                t.item.sub = Some(if recurring { "recurring" } else { "once" }.into());
                t.item.detail = rs("humanSchedule").map(|s| clip(s, MAX_DETAIL));
                t.item.due_ms = r
                    .and_then(|r| r.get("nextFireAt"))
                    .and_then(Value::as_f64)
                    .map(|f| f as u64);
                let i = self.add(t);
                self.alias(i, cid);
            }
            "CronDelete" => {
                if let Some(i) = s_of(&p.input, "id").and_then(|c| self.find(c)) {
                    if !is_error {
                        self.tracks[i].end("stopped", ts);
                    }
                }
            }
            _ => {}
        }
    }

    fn on_text(&mut self, s: &str, ts: u64) {
        if !s.contains("<task-notification>") {
            return;
        }
        for part in s.split("<task-notification>").skip(1) {
            let block = part.split("</task-notification>").next().unwrap_or(part);
            self.on_notification(block, ts);
        }
    }

    fn on_notification(&mut self, block: &str, ts: u64) {
        let task = tag(block, "task-id");
        let tool = tag(block, "tool-use-id");
        let Some(i) = task
            .and_then(|t| self.find(t))
            .or_else(|| tool.and_then(|t| self.find(t)))
        else {
            return;
        };
        if let (Some(t), true) = (task, self.tracks[i].item.task_id.is_none()) {
            self.alias(i, t);
        }
        let summary = tag(block, "summary").unwrap_or("");
        let t = &mut self.tracks[i];
        if let Some(out) = tag(block, "output-file").filter(|o| !o.is_empty()) {
            if t.item.kind != "agent" {
                t.output = Some(PathBuf::from(out));
                t.item.has_output = true;
            }
        }
        if let Some(ev) = tag(block, "event") {
            t.item.detail = Some(clip(ev, MAX_DETAIL));
        }
        if let Some(n) = tag(block, "tool_uses")
            .or_else(|| tag(block, "tool-uses"))
            .and_then(|n| n.parse().ok())
        {
            t.item.tool_count = Some(n);
        }
        match tag(block, "status") {
            Some(st @ ("completed" | "failed" | "killed" | "stopped")) => {
                t.item.exit_code = exit_code_in(summary).or(t.item.exit_code);
                let st = if st == "completed" && t.item.exit_code.is_some_and(|c| c != 0) {
                    "failed"
                } else {
                    st
                };
                if !summary.is_empty() {
                    t.item.detail = Some(clip(summary, MAX_DETAIL));
                }
                t.end(st, ts);
            }
            _ => {
                if t.running() && t.item.kind == "shell" && !summary.is_empty() {
                    t.item.detail = Some(clip(summary, MAX_DETAIL));
                }
            }
        }
    }

    fn on_task_status(&mut self, a: &Value, ts: u64) {
        let Some(task) = s_of(a, "taskId") else {
            return;
        };
        let i = match self.find(task) {
            Some(i) => i,
            None => {
                let kind = match s_of(a, "taskType") {
                    Some("local_bash") => "shell",
                    Some("local_agent") | Some("remote_agent") => "agent",
                    _ => return,
                };
                let tool = a
                    .pointer("/shell/toolUseId")
                    .and_then(Value::as_str)
                    .unwrap_or(task);
                if let Some(i) = self.find(tool) {
                    self.alias(i, task);
                    i
                } else {
                    let title = clip(s_of(a, "description").unwrap_or("task"), MAX_TITLE);
                    let mut t = Self::new_track(kind, tool, title, ts);
                    t.item.task_id = Some(task.to_string());
                    t.item.sub = a
                        .pointer("/shell/command")
                        .and_then(Value::as_str)
                        .map(|c| clip(c, MAX_TITLE));
                    if kind == "agent" {
                        t.agent_id = Some(task.to_string());
                    }
                    t.item.has_output = true;
                    self.add(t)
                }
            }
        };
        let t = &mut self.tracks[i];
        if let Some(o) = s_of(a, "outputFilePath") {
            if t.item.kind == "shell" {
                t.output = Some(PathBuf::from(o));
            }
        }
        if let Some(st @ ("completed" | "failed" | "killed" | "stopped")) = s_of(a, "status") {
            t.end(st, ts);
        }
    }
}

/// Cheap timestamp grab without parsing the whole record.
fn quick_ts(line: &str) -> Option<u64> {
    let i = line.find("\"timestamp\":\"")? + "\"timestamp\":\"".len();
    let end = line[i..].find('"')? + i;
    parse_rfc3339_ms(&line[i..end])
}

// ---------------------------------------------------------------- files

/// Incremental line reader that reads everything appended since last time.
#[derive(Default)]
struct Reader {
    offset: u64,
    carry: Vec<u8>,
    overlong: bool,
    ino: u64,
}

impl Reader {
    /// Calls `f` for each new complete line. Returns false if the file was
    /// replaced or truncated (the caller should start over).
    fn read(&mut self, path: &Path, mut f: impl FnMut(&str)) -> std::io::Result<bool> {
        let mut file = File::open(path)?;
        let md = file.metadata()?;
        if (self.ino != 0 && md.ino() != self.ino) || md.len() < self.offset {
            return Ok(false);
        }
        self.ino = md.ino();
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            self.offset += n as u64;
            let mut rest = &buf[..n];
            while let Some(nl) = rest.iter().position(|b| *b == b'\n') {
                if !self.overlong {
                    self.carry.extend_from_slice(&rest[..nl]);
                    f(&String::from_utf8_lossy(&self.carry));
                }
                self.carry.clear();
                self.overlong = false;
                rest = &rest[nl + 1..];
            }
            if !self.overlong {
                self.carry.extend_from_slice(rest);
                if self.carry.len() > MAX_LINE {
                    self.carry = Vec::new();
                    self.overlong = true;
                }
            }
        }
        Ok(true)
    }
}

/// What we know about one subagent transcript (read incrementally).
#[derive(Default)]
struct AgentTail {
    reader: Reader,
    tool_count: u64,
    step: Option<String>,
    first_ms: u64,
}

impl AgentTail {
    fn update(&mut self, path: &Path) {
        let mut steps = 0;
        let mut step = None;
        let mut first = self.first_ms;
        let ok = self.reader.read(path, |line| {
            if first == 0 {
                first = quick_ts(line).unwrap_or(0);
            }
            if !line.contains("\"tool_use\"") && !line.contains("\"text\"") {
                return;
            }
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                return;
            };
            if s_of(&v, "type") != Some("assistant") {
                return;
            }
            for b in v
                .pointer("/message/content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                match s_of(b, "type") {
                    Some("tool_use") => {
                        steps += 1;
                        let name = s_of(b, "name").unwrap_or("tool");
                        let input = b.get("input").cloned().unwrap_or(Value::Null);
                        step = Some(clip(
                            &format!("{} {}", short_tool(name), tool_summary(name, &input)),
                            MAX_DETAIL,
                        ));
                    }
                    Some("text") => {
                        if let Some(t) = s_of(b, "text").filter(|t| !t.trim().is_empty()) {
                            step = Some(clip(t, MAX_DETAIL));
                        }
                    }
                    _ => {}
                }
            }
        });
        if !matches!(ok, Ok(true)) {
            *self = AgentTail::default();
            return;
        }
        self.first_ms = first;
        self.tool_count += steps;
        if step.is_some() {
            self.step = step;
        }
    }
}

fn short_tool(name: &str) -> &str {
    name.rsplit("__").next().unwrap_or(name)
}

#[derive(Default)]
struct Tracker {
    reader: Reader,
    parser: Parser,
    agents: HashMap<PathBuf, AgentTail>,
    /// Foreground agents matched to their transcript by meta.json.
    claimed: HashMap<String, PathBuf>,
    used: u64,
}

fn store() -> &'static Mutex<HashMap<PathBuf, Tracker>> {
    static S: OnceLock<Mutex<HashMap<PathBuf, Tracker>>> = OnceLock::new();
    S.get_or_init(Mutex::default)
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn subagents_dir(transcript: &Path) -> PathBuf {
    transcript.with_extension("").join("subagents")
}

/// The subagent transcript of `t`, if found.
fn agent_file(
    transcript: &Path,
    t: &Track,
    claimed: &mut HashMap<String, PathBuf>,
) -> Option<PathBuf> {
    let dir = subagents_dir(transcript);
    if let Some(a) = &t.agent_id {
        if a.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            let p = dir.join(format!("agent-{a}.jsonl"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(p) = claimed.get(&t.item.id) {
        return Some(p.clone());
    }
    if !t.running() {
        return None;
    }
    // A foreground agent: its id is only known when it finishes. Match the
    // newest unclaimed meta.json with the same description and type.
    let mut best: Option<(u64, PathBuf)> = None;
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".meta.json") else {
            continue;
        };
        let jsonl = dir.join(format!("{stem}.jsonl"));
        if claimed.values().any(|c| *c == jsonl) {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        if md.len() > 64 * 1024 {
            continue;
        }
        let created = md
            .created()
            .or_else(|_| md.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        if created + 5_000 < t.item.started_ms {
            continue;
        }
        let Ok(meta) = std::fs::read(&p)
            .map_err(|_| ())
            .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|_| ()))
        else {
            continue;
        };
        let same_desc = s_of(&meta, "description")
            .map(|d| clip(d, MAX_TITLE))
            .as_deref()
            == Some(t.item.title.as_str());
        let same_type = match (s_of(&meta, "agentType"), t.item.sub.as_deref()) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        if same_desc && same_type && best.as_ref().is_none_or(|(c, _)| created < *c) {
            best = Some((created, jsonl));
        }
    }
    let (_, p) = best?;
    claimed.insert(t.item.id.clone(), p.clone());
    Some(p)
}

fn mtime_ms(p: &Path) -> Option<u64> {
    std::fs::metadata(p)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

/// Claude's temp roots for this user, where background task output lives.
fn temp_roots() -> Vec<PathBuf> {
    // SAFETY: getuid never fails.
    let uid = unsafe { libc::getuid() };
    let mut v = vec![
        PathBuf::from(format!("/private/tmp/claude-{uid}")),
        PathBuf::from(format!("/tmp/claude-{uid}")),
        std::env::temp_dir().join(format!("claude-{uid}")),
    ];
    if let Some(t) = std::env::var_os("CLAUDE_CODE_TMPDIR") {
        v.push(PathBuf::from(t).join(format!("claude-{uid}")));
    }
    v
}

/// Where a shell's output should be when the transcript didn't say.
fn derived_output(transcript: &Path, task: &str) -> Option<PathBuf> {
    if !task
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return None;
    }
    let dir = transcript.parent()?.file_name()?;
    let session = transcript.file_stem()?;
    temp_roots()
        .into_iter()
        .map(|r| {
            r.join(dir)
                .join(session)
                .join("tasks")
                .join(format!("{task}.output"))
        })
        .find(|p| p.is_file())
}

/// Options from the UI about the chat's process.
#[derive(Clone, Copy)]
pub struct Liveness {
    /// A Claude process runs in this chat.
    pub alive: bool,
    /// When that process started (anything older that still "runs" belonged
    /// to an earlier process, which took it down when it exited).
    pub since_ms: Option<u64>,
}

/// Snapshot of the chat's activity. Reads only what was appended since the
/// previous call for the same transcript.
pub fn activity_for(transcript: &Path, live: Liveness) -> std::io::Result<Vec<Item>> {
    let mut map = store().lock().unwrap();
    if map.len() > 64 && !map.contains_key(transcript) {
        // Drop the least recently used half.
        let mut ages: Vec<(u64, PathBuf)> = map.iter().map(|(k, t)| (t.used, k.clone())).collect();
        ages.sort();
        for (_, k) in ages.into_iter().take(32) {
            map.remove(&k);
        }
    }
    let tr = map.entry(transcript.to_path_buf()).or_default();
    tr.used = now_ms();
    let parser = &mut tr.parser;
    let ok = tr.reader.read(transcript, |l| parser.feed_line(l))?;
    if !ok {
        *tr = Tracker::default();
        let parser = &mut tr.parser;
        tr.reader.read(transcript, |l| parser.feed_line(l))?;
    }
    Ok(snapshot(transcript, tr, live, now_ms()))
}

fn snapshot(transcript: &Path, tr: &mut Tracker, live: Liveness, now: u64) -> Vec<Item> {
    let mut out = Vec::new();
    let since = live.since_ms.unwrap_or(0).saturating_sub(5_000);
    for i in 0..tr.parser.tracks.len() {
        let t = &mut tr.parser.tracks[i];
        // Resolve output paths.
        if t.item.kind == "shell" && t.output.is_none() {
            if let Some(task) = t.item.task_id.clone() {
                t.output = derived_output(transcript, &task);
            }
        }
        // Agents: live step and tool count from their own transcript.
        if t.item.kind == "agent" && (t.running() || t.item.tool_count.is_none()) {
            let t2 = t.clone();
            if let Some(p) = agent_file(transcript, &t2, &mut tr.claimed) {
                let tail = tr.agents.entry(p.clone()).or_default();
                tail.update(&p);
                let t = &mut tr.parser.tracks[i];
                if t.running() {
                    t.item.detail = tail.step.clone().or(t.item.detail.take());
                    t.item.tool_count = Some(tail.tool_count);
                    if let Some(m) = mtime_ms(&p) {
                        if now.saturating_sub(m) > AGENT_STALE_MS {
                            t.item.status = "unknown".into();
                            t.item.ended_ms = Some(m);
                            t.item.detail = Some("No sign of life for 30 minutes".into());
                        }
                    }
                } else if t.item.tool_count.is_none() {
                    t.item.tool_count = Some(tail.tool_count);
                }
            }
        }
        let t = &mut tr.parser.tracks[i];
        let mut item = t.item.clone();
        if t.running() {
            match item.kind {
                "wakeup" | "cron" if item.due_ms.is_some_and(|d| d <= now) => {
                    if item.kind == "wakeup" || item.sub.as_deref() == Some("once") {
                        t.end("completed", item.due_ms.unwrap_or(now));
                        item = t.item.clone();
                    }
                }
                "monitor" => {
                    if let Some(to) = t.timeout_ms {
                        if item.started_ms + to + 60_000 < now {
                            t.end("completed", item.started_ms + to);
                            t.item.detail = Some("Timed out".into());
                            item = t.item.clone();
                        }
                    }
                }
                _ => {}
            }
        }
        // Stale guards: the process that ran it is gone.
        if matches!(item.status.as_str(), "running" | "scheduled") {
            if !live.alive {
                item.status = "stopped".into();
                item.ended_ms = Some(tr.parser.last_ms.max(item.started_ms));
                item.detail = Some("Claude is not running in this chat".into());
            } else if item.started_ms < since {
                item.status = "stopped".into();
                item.ended_ms = Some(item.started_ms);
                item.detail = Some("Ended with an earlier Claude run".into());
            } else if item.kind == "shell"
                && !t.output.as_ref().is_some_and(|p| p.exists())
                && item.task_id.is_some()
                && now.saturating_sub(item.started_ms) > 120_000
            {
                // Output file gone: the temp dir was cleaned or the shell
                // belongs to another machine; we can't tell if it runs.
                item.status = "unknown".into();
                item.detail = Some("Output file is gone".into());
                item.has_output = false;
            }
        }
        if item.kind == "shell" {
            item.has_output = t.output.as_ref().is_some_and(|p| p.exists());
        }
        out.push(item);
    }
    // The current foreground tool.
    if live.alive {
        if let Some(p) = tr
            .parser
            .fg
            .as_ref()
            .and_then(|id| tr.parser.pending.get(id).map(|p| (id, p)))
        {
            let (id, p) = p;
            if p.ts >= since && !matches!(p.name.as_str(), "Agent" | "Task") {
                let mut t = Parser::new_track(
                    "tool",
                    id,
                    clip(&tool_summary(&p.name, &p.input), MAX_TITLE),
                    p.ts,
                );
                t.item.sub = Some(short_tool(&p.name).to_string());
                t.item.background = false;
                out.push(t.item);
            }
        }
    }
    let running = |i: &Item| matches!(i.status.as_str(), "running" | "scheduled");
    // Running first (newest first), then ended (most recently ended first).
    out.sort_by(|a, b| {
        running(b).cmp(&running(a)).then_with(|| {
            let ka = a.ended_ms.unwrap_or(a.started_ms);
            let kb = b.ended_ms.unwrap_or(b.started_ms);
            kb.cmp(&ka)
        })
    });
    let first_ended = out.iter().position(|i| !running(i)).unwrap_or(out.len());
    out.truncate(first_ended + KEEP_ENDED);
    out
}

// ---------------------------------------------------------------- output

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub ms: u64,
    /// tool | text | error
    pub kind: &'static str,
    pub name: Option<String>,
    pub text: String,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Output {
    Text {
        text: String,
        size: u64,
        truncated: bool,
        mtime_ms: u64,
    },
    Steps {
        steps: Vec<Step>,
        mtime_ms: u64,
    },
    None {
        reason: String,
    },
}

/// `path` canonicalized, if it is a regular file of ours inside one of
/// Claude's temp roots or the projects dir (agent output files are symlinks
/// into the projects dir).
pub fn allowed_file(path: &Path, projects: &Path) -> Option<PathBuf> {
    let canon = std::fs::canonicalize(path).ok()?;
    let md = std::fs::metadata(&canon).ok()?;
    // SAFETY: getuid never fails.
    if !md.is_file() || md.uid() != unsafe { libc::getuid() } {
        return None;
    }
    let ext_ok = canon
        .extension()
        .is_some_and(|e| e == "output" || e == "jsonl");
    let mut roots: Vec<PathBuf> = temp_roots()
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    roots.extend(std::fs::canonicalize(projects).ok());
    (ext_ok && roots.iter().any(|r| canon.starts_with(r))).then_some(canon)
}

/// Terminal output made readable: ANSI escapes and control characters
/// removed, carriage-return progress lines collapsed to their last state.
pub fn clean_terminal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.next() {
                Some('[') => {
                    for d in it.by_ref() {
                        if ('\x40'..='\x7e').contains(&d) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(d) = it.next() {
                        if d == '\x07' {
                            break;
                        }
                        if d == '\x1b' {
                            it.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' | '\t' | '\r' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.split('\n')
        .map(|l| {
            if l.contains('\r') {
                l.split('\r').rfind(|p| !p.is_empty()).unwrap_or("")
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Tail of a text file (at most `max` bytes), starting at a line boundary.
pub fn text_tail(path: &Path, max: u64) -> std::io::Result<Output> {
    let mut f = File::open(path)?;
    let md = f.metadata()?;
    let size = md.len();
    let start = size.saturating_sub(max);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(max).read_to_end(&mut buf)?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        if let Some(nl) = text.find('\n') {
            text.drain(..=nl);
        }
    }
    Ok(Output::Text {
        text: clean_terminal(&text),
        size,
        truncated: start > 0,
        mtime_ms: mtime_ms(path).unwrap_or(0),
    })
}

/// Recent steps of a subagent transcript.
pub fn agent_steps(path: &Path) -> std::io::Result<Output> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    let start = size.saturating_sub(AGENT_TAIL);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(AGENT_TAIL).read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.split('\n').collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let mut steps = Vec::new();
    for line in lines {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let ms = s_of(&v, "timestamp")
            .and_then(parse_rfc3339_ms)
            .unwrap_or(0);
        let blocks = v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        match s_of(&v, "type") {
            Some("assistant") => {
                for b in blocks {
                    match s_of(b, "type") {
                        Some("tool_use") => {
                            let name = s_of(b, "name").unwrap_or("tool");
                            let input = b.get("input").cloned().unwrap_or(Value::Null);
                            steps.push(Step {
                                ms,
                                kind: "tool",
                                name: Some(short_tool(name).to_string()),
                                text: tool_summary(name, &input),
                            });
                        }
                        Some("text") => {
                            if let Some(t) = s_of(b, "text").filter(|t| !t.trim().is_empty()) {
                                steps.push(Step {
                                    ms,
                                    kind: "text",
                                    name: None,
                                    text: clip(t, 600),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for b in blocks {
                    if s_of(b, "type") == Some("tool_result")
                        && b.get("is_error").and_then(Value::as_bool) == Some(true)
                    {
                        let text = match b.get("content") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Array(a)) => a
                                .iter()
                                .filter_map(|p| s_of(p, "text"))
                                .collect::<Vec<_>>()
                                .join(" "),
                            _ => String::new(),
                        };
                        steps.push(Step {
                            ms,
                            kind: "error",
                            name: None,
                            text: clip(&text, 300),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    let skip = steps.len().saturating_sub(MAX_STEPS);
    steps.drain(..skip);
    Ok(Output::Steps {
        steps,
        mtime_ms: mtime_ms(path).unwrap_or(0),
    })
}

/// Output of one item of a chat (looked up in the parsed state, never from a
/// path the UI sends).
pub fn item_output(transcript: &Path, projects: &Path, item_id: &str, max: u64) -> Output {
    let none = |r: &str| Output::None { reason: r.into() };
    let (output, agent) = {
        let mut map = store().lock().unwrap();
        let Some(tr) = map.get_mut(transcript) else {
            return none("Not loaded yet");
        };
        let Some(i) = tr.parser.find(item_id) else {
            return none("Not found");
        };
        let t = tr.parser.tracks[i].clone();
        if t.item.kind == "agent" {
            (None, agent_file(transcript, &t, &mut tr.claimed))
        } else {
            let out = t.output.clone().or_else(|| {
                t.item
                    .task_id
                    .as_deref()
                    .and_then(|id| derived_output(transcript, id))
            });
            (out, None)
        }
    };
    if let Some(p) = agent {
        return match allowed_file(&p, projects) {
            Some(p) => agent_steps(&p).unwrap_or_else(|e| none(&e.to_string())),
            None => none("This agent's steps aren't readable"),
        };
    }
    match output.and_then(|p| allowed_file(&p, projects)) {
        Some(p) => {
            text_tail(&p, max.clamp(1024, MAX_OUTPUT)).unwrap_or_else(|e| none(&e.to_string()))
        }
        None => none("No output file (it may have been cleaned up)"),
    }
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub async fn chat_activity(
    app: tauri::AppHandle,
    project: String,
    session_id: String,
    alive: bool,
    since_ms: Option<u64>,
) -> Result<Vec<Item>, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<crate::AppState>();
        let (_, path) = crate::session_transcript(&st, &project, &session_id)?;
        if !path.is_file() {
            return Ok(Vec::new());
        }
        activity_for(&path, Liveness { alive, since_ms }).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn activity_output(
    app: tauri::AppHandle,
    project: String,
    session_id: String,
    item_id: String,
    max_bytes: Option<u64>,
) -> Result<Output, String> {
    use tauri::Manager;
    if item_id.is_empty() || item_id.len() > 128 {
        return Err("invalid item id".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<crate::AppState>();
        let (_, path) = crate::session_transcript(&st, &project, &session_id)?;
        Ok(item_output(
            &path,
            &st.claude_projects,
            &item_id,
            max_bytes.unwrap_or(64 * 1024),
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const T0: &str = "2026-03-01T10:00:00.000Z";
    const T1: &str = "2026-03-01T10:00:05.000Z";
    const T2: &str = "2026-03-01T10:01:00.000Z";
    const T3: &str = "2026-03-01T10:02:00.000Z";

    fn ms(ts: &str) -> u64 {
        parse_rfc3339_ms(ts).unwrap()
    }
    fn tool_use(id: &str, name: &str, input: Value, ts: &str) -> String {
        json!({"type":"assistant","timestamp":ts,"message":{"role":"assistant","content":[
            {"type":"tool_use","id":id,"name":name,"input":input}]}})
        .to_string()
    }
    fn result(id: &str, r: Value, is_error: bool, ts: &str) -> String {
        json!({"type":"user","timestamp":ts,"toolUseResult":r,"message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":id,"content":"ok","is_error":is_error}]}})
        .to_string()
    }
    fn notify(body: &str, ts: &str) -> String {
        json!({"type":"user","timestamp":ts,"origin":{"kind":"task-notification"},
            "message":{"role":"user","content":format!("<task-notification>\n{body}\n</task-notification>")}})
        .to_string()
    }
    fn parse(lines: &[String]) -> Parser {
        let mut p = Parser::default();
        for l in lines {
            p.feed_line(l);
        }
        p
    }
    fn alive() -> Liveness {
        Liveness {
            alive: true,
            since_ms: None,
        }
    }
    fn snap(p: Parser, live: Liveness, now: u64) -> Vec<Item> {
        let mut tr = Tracker {
            parser: p,
            ..Tracker::default()
        };
        snapshot(
            Path::new("/nonexistent/bookshop/s.jsonl"),
            &mut tr,
            live,
            now,
        )
    }

    #[test]
    fn background_shell_lifecycle() {
        let lines = vec![
            tool_use(
                "toolu_1",
                "Bash",
                json!({"command":"npm run dev","description":"Start bookshop dev server","run_in_background":true}),
                T0,
            ),
            result(
                "toolu_1",
                json!({"backgroundTaskId":"bk1","stdout":"","stderr":"","interrupted":false}),
                false,
                T1,
            ),
        ];
        let mut p = parse(&lines);
        let items = snap(std::mem::take(&mut p), alive(), ms(T2));
        assert_eq!(items.len(), 1);
        let s = &items[0];
        assert_eq!(
            (s.kind, s.status.as_str(), s.title.as_str()),
            ("shell", "running", "Start bookshop dev server")
        );
        assert_eq!(s.task_id.as_deref(), Some("bk1"));
        assert_eq!(s.sub.as_deref(), Some("npm run dev"));
        assert_eq!(s.started_ms, ms(T0));

        let mut lines = lines;
        lines.push(notify("<task-id>bk1</task-id>\n<tool-use-id>toolu_1</tool-use-id>\n<output-file>/tmp/x/bk1.output</output-file>\n<status>completed</status>\n<summary>Background command \"Start bookshop dev server\" failed with exit code 2</summary>", T2));
        let items = snap(parse(&lines), alive(), ms(T3));
        assert_eq!(items[0].status, "failed", "non-zero exit is a failure");
        assert_eq!(items[0].exit_code, Some(2));
        assert_eq!(items[0].ended_ms, Some(ms(T2)));
    }

    #[test]
    fn still_running_notice_and_taskstop() {
        let lines = vec![
            tool_use("toolu_1", "Bash", json!({"command":"pytest -x","run_in_background":true}), T0),
            result("toolu_1", json!({"backgroundTaskId":"bk2"}), false, T0),
            notify("<task-id>bk2</task-id>\n<summary>Background command \"pytest -x\" is still running after 1m</summary>", T1),
        ];
        let items = snap(parse(&lines), alive(), ms(T2));
        assert_eq!(items[0].status, "running");
        assert!(items[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("still running"));
        let mut lines = lines;
        lines.push(tool_use(
            "toolu_2",
            "TaskStop",
            json!({"task_id":"bk2"}),
            T2,
        ));
        lines.push(result(
            "toolu_2",
            json!({"task_id":"bk2","task_type":"local_bash","message":"stopped"}),
            false,
            T2,
        ));
        let items = snap(parse(&lines), alive(), ms(T3));
        assert_eq!(items[0].status, "killed");
    }

    #[test]
    fn foreground_command_moved_to_background() {
        let lines = vec![
            tool_use(
                "toolu_9",
                "Bash",
                json!({"command":"cargo build --release","timeout":120000}),
                T0,
            ),
            result(
                "toolu_9",
                json!({"backgroundTaskId":"bk9","timedOutAfterMs":120000}),
                false,
                T2,
            ),
        ];
        let items = snap(parse(&lines), alive(), ms(T3));
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].kind, items[0].status.as_str()),
            ("shell", "running")
        );
        assert_eq!(items[0].started_ms, ms(T0));
    }

    #[test]
    fn agents_foreground_and_background() {
        let lines = vec![
            tool_use(
                "toolu_a",
                "Agent",
                json!({"description":"Review checkout flow","subagent_type":"Explore","prompt":"p"}),
                T0,
            ),
            tool_use(
                "toolu_b",
                "Agent",
                json!({"description":"Write cart tests","subagent_type":"general-purpose","prompt":"p","run_in_background":true}),
                T0,
            ),
            result(
                "toolu_b",
                json!({"status":"async_launched","agentId":"a1b2c3","isAsync":true,"outputFile":"/tmp/x/a1b2c3.output"}),
                false,
                T1,
            ),
        ];
        let items = snap(parse(&lines), alive(), ms(T2));
        assert_eq!(items.len(), 2);
        assert!(items
            .iter()
            .all(|i| i.kind == "agent" && i.status == "running"));
        let bg = items.iter().find(|i| i.id == "toolu_b").unwrap();
        assert!(bg.background);
        assert_eq!(bg.task_id.as_deref(), Some("a1b2c3"));
        let fg = items.iter().find(|i| i.id == "toolu_a").unwrap();
        assert!(!fg.background);
        assert_eq!(fg.sub.as_deref(), Some("Explore"));

        let mut lines = lines;
        lines.push(result("toolu_a", json!({"status":"completed","agentId":"a9","totalToolUseCount":7,"totalDurationMs":30000}), false, T2));
        lines.push(notify("<task-id>a1b2c3</task-id>\n<tool-use-id>toolu_b</tool-use-id>\n<status>completed</status>\n<summary>Agent \"Write cart tests\" finished</summary>\n<usage><tool_uses>12</tool_uses></usage>", T3));
        let items = snap(parse(&lines), alive(), ms(T3));
        let fg = items.iter().find(|i| i.id == "toolu_a").unwrap();
        assert_eq!(
            (fg.status.as_str(), fg.tool_count, fg.ended_ms),
            ("completed", Some(7), Some(ms(T0) + 30_000))
        );
        let bg = items.iter().find(|i| i.id == "toolu_b").unwrap();
        assert_eq!((bg.status.as_str(), bg.tool_count), ("completed", Some(12)));
    }

    #[test]
    fn monitors_wakeups_and_crons() {
        let lines = vec![
            tool_use("toolu_m", "Monitor", json!({"command":"tail -f orders.log","description":"Watch order log","timeout_ms":300000}), T0),
            result("toolu_m", json!({"taskId":"bm1","timeoutMs":300000,"persistent":false}), false, T0),
            json!({"type":"user","timestamp":T1,"message":{"role":"user","content":"<task-notification>\n<task-id>bm1</task-id>\n<summary>Monitor event: \"Watch order log\"</summary>\n<event>order 42 shipped</event>\n</task-notification>"}}).to_string(),
            tool_use("toolu_w", "ScheduleWakeup", json!({"delaySeconds":600,"reason":"Check the build","prompt":"p"}), T0),
            result("toolu_w", json!({"scheduledFor": ms(T0) + 600_000,"clampedDelaySeconds":600,"wasClamped":false}), false, T0),
            tool_use("toolu_c", "CronCreate", json!({"cron":"0 9 * * *","prompt":"Summarize new orders","recurring":true}), T0),
            result("toolu_c", json!({"id":"cr1","humanSchedule":"every day at 9:00","recurring":true,"durable":false,"nextFireAt": ms(T0) as f64 + 3_600_000.0}), false, T0),
        ];
        let items = snap(parse(&lines), alive(), ms(T2));
        let k = |kind: &str| items.iter().find(|i| i.kind == kind).unwrap().clone();
        assert_eq!(k("monitor").status, "running");
        assert_eq!(k("monitor").detail.as_deref(), Some("order 42 shipped"));
        assert_eq!(
            (k("wakeup").status.as_str(), k("wakeup").due_ms),
            ("scheduled", Some(ms(T0) + 600_000))
        );
        assert_eq!(k("cron").status, "scheduled");
        assert_eq!(k("cron").detail.as_deref(), Some("every day at 9:00"));

        // Later: the wakeup fired, the monitor timed out; the cron keeps going.
        let items = snap(parse(&lines), alive(), ms(T0) + 3_000_000);
        let k = |kind: &str| items.iter().find(|i| i.kind == kind).unwrap().clone();
        assert_eq!(k("wakeup").status, "completed");
        assert_eq!(k("monitor").status, "completed");
        assert_eq!(k("cron").status, "scheduled");

        let mut lines = lines;
        lines.push(tool_use("toolu_d", "CronDelete", json!({"id":"cr1"}), T2));
        lines.push(result("toolu_d", json!({"id":"cr1"}), false, T2));
        let items = snap(parse(&lines), alive(), ms(T3));
        assert_eq!(
            items.iter().find(|i| i.kind == "cron").unwrap().status,
            "stopped"
        );
    }

    #[test]
    fn foreground_tool_and_stale_guards() {
        let lines = vec![
            tool_use(
                "toolu_1",
                "Bash",
                json!({"command":"npm run dev","run_in_background":true}),
                T0,
            ),
            result("toolu_1", json!({"backgroundTaskId":"bk1"}), false, T0),
            tool_use(
                "toolu_2",
                "Read",
                json!({"file_path":"/src/bookshop/cart.ts"}),
                T1,
            ),
        ];
        let items = snap(parse(&lines), alive(), ms(T1) + 1000);
        let tool = items.iter().find(|i| i.kind == "tool").unwrap();
        assert_eq!(
            (tool.sub.as_deref(), tool.title.as_str()),
            (Some("Read"), "/src/bookshop/cart.ts")
        );

        // Claude exited: nothing is running any more.
        let items = snap(
            parse(&lines),
            Liveness {
                alive: false,
                since_ms: None,
            },
            ms(T2),
        );
        assert!(items.iter().all(|i| i.status == "stopped"));
        assert!(!items.iter().any(|i| i.kind == "tool"));

        // A new Claude process: things from the earlier run are over.
        let items = snap(
            parse(&lines),
            Liveness {
                alive: true,
                since_ms: Some(ms(T3)),
            },
            ms(T3),
        );
        assert_eq!(
            items.iter().find(|i| i.kind == "shell").unwrap().status,
            "stopped"
        );

        // The shell's output file vanished long ago: unknown.
        let items = snap(parse(&lines), alive(), ms(T0) + 10 * 60_000);
        assert_eq!(
            items.iter().find(|i| i.kind == "shell").unwrap().status,
            "unknown"
        );

        // Its result arrives: no foreground tool.
        let mut lines = lines;
        lines.push(result("toolu_2", json!({}), false, T2));
        assert!(!snap(parse(&lines), alive(), ms(T2))
            .iter()
            .any(|i| i.kind == "tool"));
    }

    #[test]
    fn task_status_attachment_and_sidechains() {
        let lines = vec![
            json!({"type":"attachment","timestamp":T0,"attachment":{"type":"task_status","taskId":"bk5","taskType":"local_bash","status":"running","description":"Serve storefront","outputFilePath":"/tmp/claude-x/bk5.output","shell":{"command":"python -m http.server","kind":"bash","toolUseId":"toolu_5"}}}).to_string(),
            // A subagent's own background shell must not show up in the chat.
            json!({"type":"assistant","isSidechain":true,"timestamp":T0,"message":{"content":[{"type":"tool_use","id":"toolu_s","name":"Bash","input":{"command":"sleep 99","run_in_background":true}}]}}).to_string(),
        ];
        let items = snap(parse(&lines), alive(), ms(T1));
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].id.as_str(), items[0].title.as_str()),
            ("toolu_5", "Serve storefront")
        );
        assert_eq!(items[0].sub.as_deref(), Some("python -m http.server"));
    }

    #[test]
    fn incremental_reads_and_agent_steps_from_files() {
        let d = tempfile::tempdir().unwrap();
        let tr = d.path().join("11111111-2222-4333-8444-555555555555.jsonl");
        let lines = [tool_use(
            "toolu_a",
            "Agent",
            json!({"description":"Index book catalog","subagent_type":"Explore","prompt":"p"}),
            T0,
        )];
        std::fs::write(&tr, lines.join("\n") + "\n").unwrap();
        let subs = d
            .path()
            .join("11111111-2222-4333-8444-555555555555/subagents");
        std::fs::create_dir_all(&subs).unwrap();
        std::fs::write(
            subs.join("agent-aaa1.meta.json"),
            r#"{"agentType":"Explore","description":"Index book catalog"}"#,
        )
        .unwrap();
        let sub_lines = [
            json!({"type":"user","isSidechain":true,"timestamp":T0,"message":{"content":"p"}}).to_string(),
            json!({"type":"assistant","isSidechain":true,"timestamp":T1,"message":{"content":[{"type":"tool_use","id":"t1","name":"Glob","input":{"pattern":"books/**/*.json"}}]}}).to_string(),
            json!({"type":"assistant","isSidechain":true,"timestamp":T1,"message":{"content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"/books/catalog.json"}}]}}).to_string(),
        ];
        std::fs::write(subs.join("agent-aaa1.jsonl"), sub_lines.join("\n") + "\n").unwrap();
        // started_ms is far in the past relative to file creation: fine.
        let live = Liveness {
            alive: true,
            since_ms: None,
        };
        let items = activity_for(&tr, live).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].tool_count, Some(2));
        assert_eq!(items[0].detail.as_deref(), Some("Read /books/catalog.json"));

        // Append: only new bytes are read; the agent finishes.
        let mut f = std::fs::OpenOptions::new().append(true).open(&tr).unwrap();
        use std::io::Write;
        writeln!(f, "{}", result("toolu_a", json!({"status":"completed","agentId":"aaa1","totalToolUseCount":2,"totalDurationMs":5000}), false, T2)).unwrap();
        drop(f);
        let items = activity_for(&tr, live).unwrap();
        assert_eq!(items[0].status, "completed");

        // Steps for the drawer.
        let projects = d.path();
        match item_output(&tr, projects, "toolu_a", 4096) {
            Output::Steps { steps, .. } => {
                assert_eq!(steps.len(), 2);
                assert_eq!(steps[0].name.as_deref(), Some("Glob"));
            }
            other => panic!("{other:?}"),
        }
        // Unknown ids and files outside allowed roots are refused.
        assert!(matches!(
            item_output(&tr, projects, "nope", 4096),
            Output::None { .. }
        ));
        assert!(allowed_file(Path::new("/etc/hosts"), projects).is_none());
        assert!(
            allowed_file(&subs.join("agent-aaa1.meta.json"), projects).is_none(),
            "wrong extension"
        );
    }

    #[test]
    fn terminal_text_is_cleaned() {
        assert_eq!(clean_terminal("\x1b[32mok\x1b[0m done\n"), "ok done\n");
        assert_eq!(clean_terminal("10%\r50%\r100%\nnext"), "100%\nnext");
        assert_eq!(clean_terminal("\x1b]0;title\x07a\x07b"), "ab");
        assert_eq!(exit_code_in("failed with exit code 127"), Some(127));
        assert_eq!(exit_code_in("finished"), None);
    }

    #[test]
    fn output_tail_starts_at_a_line() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("bk1.output");
        std::fs::write(&p, "first line\nsecond line\nthird\n").unwrap();
        match text_tail(&p, 15).unwrap() {
            Output::Text {
                text, truncated, ..
            } => {
                assert!(truncated);
                assert_eq!(text, "third\n");
            }
            other => panic!("{other:?}"),
        }
    }
}
