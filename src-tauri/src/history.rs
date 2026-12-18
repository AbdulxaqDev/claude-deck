//! Saved Claude Code sessions ("history") for a project.
//!
//! Claude Code stores each session as `~/.claude/projects/<encoded cwd>/<session id>.jsonl`.
//! We only read the first and last 256 KiB of each file and cache titles by
//! (path, mtime, size), so listing stays cheap even for huge transcripts.

use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const CHUNK: u64 = 256 * 1024;
const MAX_TITLE_CHARS: usize = 100;
/// Upper bound on files inspected per listing (newest first).
const MAX_SCAN: usize = 300;

/// Claude Code's project directory naming: every non-alphanumeric char becomes '-'.
pub fn encode_project_path(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn project_sessions_dir(claude_projects_root: &Path, project_path: &str) -> PathBuf {
    claude_projects_root.join(encode_project_path(project_path))
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub session_id: String,
    pub title: String,
    pub mtime_ms: u64,
    pub size: u64,
}

/// (mtime, size, title) per transcript file.
type CacheEntry = (SystemTime, u64, Option<String>);

#[derive(Default)]
pub struct HistoryCache {
    entries: Mutex<HashMap<PathBuf, CacheEntry>>,
}

impl HistoryCache {
    pub fn list(
        &self,
        root: &Path,
        project_path: &str,
        exclude: &HashSet<String>,
        cap: usize,
    ) -> Vec<SessionInfo> {
        let dir = project_sessions_dir(root, project_path);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut files: Vec<(PathBuf, String, SystemTime, u64)> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let path = e.path();
                if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                    return None;
                }
                let id = path.file_stem()?.to_str()?.to_string();
                if !crate::validate::is_uuid(&id) {
                    return None; // only real session files (<uuid>.jsonl)
                }
                let md = e.metadata().ok()?;
                if !md.is_file() {
                    return None;
                }
                Some((path, id, md.modified().unwrap_or(UNIX_EPOCH), md.len()))
            })
            .collect();
        files.sort_by_key(|a| std::cmp::Reverse(a.2));

        let mut out = Vec::new();
        let mut cache = self.entries.lock().unwrap();
        for (path, id, mtime, size) in files.into_iter().take(MAX_SCAN) {
            if out.len() >= cap {
                break;
            }
            if exclude.contains(&id) || size == 0 {
                continue;
            }
            let title = match cache.get(&path) {
                Some((m, s, t)) if *m == mtime && *s == size => t.clone(),
                _ => {
                    let t = read_title(&path, size);
                    cache.insert(path.clone(), (mtime, size, t.clone()));
                    t
                }
            };
            if let Some(title) = title {
                out.push(SessionInfo {
                    session_id: id,
                    title,
                    mtime_ms: mtime
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0),
                    size,
                });
            }
        }
        out
    }
}

impl HistoryCache {
    /// Cached title of one transcript file.
    pub fn title_for(&self, path: &Path) -> Option<String> {
        let md = std::fs::metadata(path).ok()?;
        let mtime = md.modified().unwrap_or(UNIX_EPOCH);
        let size = md.len();
        let mut cache = self.entries.lock().unwrap();
        match cache.get(path) {
            Some((m, s, t)) if *m == mtime && *s == size => t.clone(),
            _ => {
                let t = read_title(path, size);
                cache.insert(path.to_path_buf(), (mtime, size, t.clone()));
                t
            }
        }
    }
}

fn read_title(path: &Path, size: u64) -> Option<String> {
    let mut f = crate::fsutil::open_file(path).ok()?;
    if size <= 2 * CHUNK {
        let mut buf = Vec::with_capacity(size as usize);
        f.read_to_end(&mut buf).ok()?;
        return parse_title(&buf, None);
    }
    let mut head = vec![0u8; CHUNK as usize];
    f.read_exact(&mut head).ok()?;
    f.seek(SeekFrom::Start(size - CHUNK)).ok()?;
    let mut tail = Vec::with_capacity(CHUNK as usize);
    f.read_to_end(&mut tail).ok()?;
    parse_title(&head, Some(&tail))
}

/// Split into complete lines. A head chunk may end mid-line (drop the last
/// partial line); a tail chunk may start mid-line (drop the first one).
fn lines(buf: &[u8], is_head_partial: bool, is_tail: bool) -> Vec<&str> {
    let mut v: Vec<&[u8]> = buf.split(|b| *b == b'\n').collect();
    if is_tail && !v.is_empty() {
        v.remove(0);
    }
    if is_head_partial && !buf.ends_with(b"\n") {
        v.pop();
    }
    v.into_iter()
        .filter_map(|l| std::str::from_utf8(l).ok())
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

fn record_type(v: &Value) -> Option<&str> {
    v.get("type").and_then(Value::as_str)
}

/// Find the last record of `ty` holding string field `key`, searching tail then head.
fn last_field(chunks: &[Vec<&str>], needle: &str, ty: &str, key: &str) -> Option<String> {
    for chunk in chunks {
        for line in chunk.iter().rev() {
            if !line.contains(needle) {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if record_type(&v) == Some(ty) {
                    if let Some(s) = v.get(key).and_then(Value::as_str) {
                        let t = clean_title(s);
                        if !t.is_empty() {
                            return Some(t);
                        }
                    }
                }
            }
        }
    }
    None
}

pub fn clean_title(s: &str) -> String {
    let first = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let collapsed: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > MAX_TITLE_CHARS {
        let mut t: String = collapsed.chars().take(MAX_TITLE_CHARS - 1).collect();
        t.push('…');
        t
    } else {
        collapsed
    }
}

fn is_noise(text: &str) -> bool {
    let t = text.trim_start();
    t.is_empty()
        || t.starts_with('<')
        || t.starts_with("Caveat:")
        || t.starts_with("[Request interrupted")
}

/// Text of a genuine user prompt, or None for meta/sidechain/tool results/noise.
fn user_prompt_text(v: &Value) -> Option<String> {
    if record_type(v) != Some("user") {
        return None;
    }
    if v.get("isMeta").and_then(Value::as_bool) == Some(true)
        || v.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let content = v.get("message")?.get("content")?;
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .find(|t| !is_noise(t))?
            .to_string(),
        _ => return None,
    };
    if is_noise(&text) {
        return None;
    }
    let t = clean_title(&text);
    (!t.is_empty()).then_some(t)
}

/// Title priority: custom-title > summary > ai-title > first real user message.
pub fn parse_title(head: &[u8], tail: Option<&[u8]>) -> Option<String> {
    let head_lines = lines(head, tail.is_some(), false);
    let mut chunks = Vec::new();
    if let Some(t) = tail {
        chunks.push(lines(t, false, true));
    }
    chunks.push(head_lines);

    if let Some(t) = last_field(&chunks, "custom-title", "custom-title", "customTitle") {
        return Some(t);
    }
    if let Some(t) = last_field(&chunks, "\"summary\"", "summary", "summary") {
        return Some(t);
    }
    if let Some(t) = last_field(&chunks, "ai-title", "ai-title", "aiTitle") {
        return Some(t);
    }
    let head_lines = chunks.last().unwrap();
    head_lines
        .iter()
        .filter(|l| l.contains("\"user\""))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| user_prompt_text(&v))
}

pub fn session_exists(root: &Path, project_path: &str, session_id: &str) -> bool {
    if session_id.is_empty() || session_id.contains('/') || session_id.contains("..") {
        return false;
    }
    project_sessions_dir(root, project_path)
        .join(format!("{session_id}.jsonl"))
        .is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn user(text: &str) -> String {
        serde_json::json!({"type":"user","message":{"role":"user","content":text}}).to_string()
    }

    fn write(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
        let p = dir.join(name);
        let mut f = std::fs::File::create(&p).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        p
    }

    #[test]
    fn encodes_paths_like_claude_code() {
        assert_eq!(encode_project_path("/Users/me/my_app"), "-Users-me-my-app");
        assert_eq!(encode_project_path("/a/b.c d/ü"), "-a-b-c-d--");
        assert_eq!(encode_project_path("Proj123"), "Proj123");
    }

    #[test]
    fn custom_title_wins_and_last_one_counts() {
        let lines = [
            user("hello there"),
            r#"{"type":"summary","summary":"A summary"}"#.to_string(),
            r#"{"type":"custom-title","customTitle":"First name"}"#.to_string(),
            r#"{"type":"ai-title","aiTitle":"AI title"}"#.to_string(),
            r#"{"type":"custom-title","customTitle":"Renamed"}"#.to_string(),
        ]
        .join("\n");
        assert_eq!(
            parse_title(lines.as_bytes(), None).as_deref(),
            Some("Renamed")
        );
    }

    #[test]
    fn summary_then_ai_title_priority() {
        let a = [
            user("hi"),
            r#"{"type":"ai-title","aiTitle":"AI"}"#.into(),
            r#"{"type":"summary","summary":"Sum"}"#.into(),
        ]
        .join("\n");
        assert_eq!(parse_title(a.as_bytes(), None).as_deref(), Some("Sum"));
        let b = [
            user("hi"),
            r#"{"type":"ai-title","aiTitle":"AI  title\nmore"}"#.into(),
        ]
        .join("\n");
        assert_eq!(parse_title(b.as_bytes(), None).as_deref(), Some("AI title"));
    }

    #[test]
    fn first_real_user_message_skips_noise() {
        let lines = [
            r#"{"type":"user","isMeta":true,"message":{"content":"meta stuff"}}"#.to_string(),
            r#"{"type":"user","isSidechain":true,"message":{"content":"side"}}"#.to_string(),
            user("<command-name>/clear</command-name>"),
            user("Caveat: The messages below were generated"),
            user("[Request interrupted by user]"),
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#.to_string(),
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"assistant"}]}}"#.to_string(),
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"},{"type":"text","text":"  Fix the   login bug\nplease"}]}}"#.to_string(),
            user("later message"),
        ]
        .join("\n");
        assert_eq!(
            parse_title(lines.as_bytes(), None).as_deref(),
            Some("Fix the login bug")
        );
    }

    #[test]
    fn untitled_returns_none() {
        let lines = [
            r#"{"type":"user","isMeta":true,"message":{"content":"x"}}"#.to_string(),
            "not json".into(),
        ]
        .join("\n");
        assert_eq!(parse_title(lines.as_bytes(), None), None);
        assert_eq!(parse_title(b"", None), None);
    }

    #[test]
    fn long_titles_truncated() {
        let long = "x".repeat(500);
        let t = parse_title(user(&long).as_bytes(), None).unwrap();
        assert_eq!(t.chars().count(), MAX_TITLE_CHARS);
        assert!(t.ends_with('…'));
    }

    #[test]
    fn big_file_reads_head_and_tail_only() {
        let dir = tempfile::tempdir().unwrap();
        let filler = serde_json::json!({"type":"assistant","message":{"content":"y".repeat(1000)}})
            .to_string();
        let mut lines = vec![user("first prompt")];
        lines.extend(std::iter::repeat_n(filler, 1200)); // ~1.2 MB
        lines.push(r#"{"type":"custom-title","customTitle":"Tail title"}"#.into());
        let p = write(dir.path(), "big.jsonl", &lines);
        let size = p.metadata().unwrap().len();
        assert!(size > 2 * CHUNK);
        assert_eq!(read_title(&p, size).as_deref(), Some("Tail title"));
    }

    #[test]
    fn listing_sorts_caches_excludes_and_caps() {
        let root = tempfile::tempdir().unwrap();
        let proj = "/tmp/some project";
        let dir = project_sessions_dir(root.path(), proj);
        std::fs::create_dir_all(&dir).unwrap();
        write(
            &dir,
            "aaaaaaaa-0000-4000-8000-000000000001.jsonl",
            &[user("old one")],
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(
            &dir,
            "bbbbbbbb-0000-4000-8000-000000000002.jsonl",
            &[user("new one")],
        );
        write(
            &dir,
            "cccccccc-0000-4000-8000-000000000003.jsonl",
            &[r#"{"type":"user","isMeta":true,"message":{"content":"x"}}"#.into()],
        );
        write(&dir, "notes.txt", &["ignored".into()]);
        write(&dir, "not-a-uuid.jsonl", &[user("ignored too")]);
        let cache = HistoryCache::default();
        let none = HashSet::new();
        let all = cache.list(root.path(), proj, &none, 30);
        let titles: Vec<_> = all.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, vec!["new one", "old one"]);
        assert_eq!(all[0].session_id, "bbbbbbbb-0000-4000-8000-000000000002");
        let ex: HashSet<String> = ["bbbbbbbb-0000-4000-8000-000000000002".to_string()].into();
        assert_eq!(cache.list(root.path(), proj, &ex, 30).len(), 1);
        assert_eq!(cache.list(root.path(), proj, &none, 1).len(), 1);
        assert!(session_exists(
            root.path(),
            proj,
            "aaaaaaaa-0000-4000-8000-000000000001"
        ));
        assert!(!session_exists(root.path(), proj, "zzz"));
        assert!(!session_exists(root.path(), proj, "../x"));
    }
}
