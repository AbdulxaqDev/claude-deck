//! Detect Claude Code sessions of a project that are running *outside* Claude
//! Deck (iTerm, Terminal, VS Code, tmux, …).
//!
//! Process info comes straight from the kernel (libproc + KERN_PROCARGS2), no
//! subprocesses. Attribution of a process to a session transcript:
//!  1. exact: `--resume <id>` / `-r <id>` / `--session-id <id>` in its argv;
//!  2. otherwise: the most recently modified, not yet attributed transcript that
//!     was written after the process started or within the last 120 s
//!     (newest process first, one transcript per process).

use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const RECENT_SECS: u64 = 120;
/// Writes newer than this mean the session is actively working.
pub const RUNNING_SECS: u64 = 8;

#[derive(Debug, Clone, Default)]
pub struct ProcInfo {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub name: String,
    pub cwd: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Process start, unix seconds.
    pub start: u64,
}

impl ProcInfo {
    pub fn env_var(&self, k: &str) -> Option<&str> {
        self.env
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    }
}

/// A transcript file candidate: (session id, mtime in unix seconds).
#[derive(Debug, Clone)]
pub struct SessionFile {
    pub id: String,
    pub mtime: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Attributed {
    pub session_id: String,
    pub pid: i32,
    pub terminal: String,
    pub exact: bool,
}

/// Cheap first check by process name; `is_claude_process` decides by arguments.
/// The native installer names its program after the version ("2.1.352").
pub fn maybe_claude(name: &str) -> bool {
    name.starts_with("claude")
        || matches!(name, "node" | "bun")
        || (name.starts_with(|c: char| c.is_ascii_digit()) && name.contains('.'))
}

pub fn is_claude_process(p: &ProcInfo) -> bool {
    const NAMES: [&str; 2] = ["claude", "claude.exe"];
    let base = |s: &str| {
        Path::new(s)
            .file_name()
            .and_then(|f| f.to_str())
            .map(str::to_string)
    };
    match p.args.first().and_then(|a| base(a)) {
        // The native binary is multi-call (e.g. argv[0] "ugrep" for its bundled
        // grep), so argv[0] decides; the process name only when argv is unreadable.
        Some(b) if NAMES.contains(&b.as_str()) => return true,
        None if NAMES.contains(&p.name.as_str()) => return true,
        _ => {}
    }
    // Script installs: `node …/@anthropic-ai/claude-code/cli.js`
    matches!(p.name.as_str(), "node" | "bun")
        && p.args
            .iter()
            .take(3)
            .any(|a| a.contains("@anthropic-ai/claude-code/"))
}

/// Session id named on the command line, if any.
pub fn session_arg(args: &[String]) -> Option<String> {
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        for flag in ["--resume", "--session-id"] {
            if let Some(v) = a.strip_prefix(&format!("{flag}=")) {
                return Some(v.to_string());
            }
        }
        if matches!(a.as_str(), "--resume" | "-r" | "--session-id") {
            if let Some(v) = it.next() {
                if !v.starts_with('-') {
                    return Some(v.clone());
                }
            }
        }
    }
    None
}

pub fn terminal_label(p: &ProcInfo) -> String {
    if p.env_var("CLAUDE_DECK_CHAT").is_some() {
        return "Claude Deck".into();
    }
    if p.env_var("TMUX").is_some_and(|v| !v.is_empty()) {
        return "tmux".into();
    }
    match p.env_var("TERM_PROGRAM").unwrap_or("") {
        "iTerm.app" => "iTerm",
        "Apple_Terminal" => "Terminal",
        "vscode" => "VS Code",
        "WarpTerminal" => "Warp",
        "ghostty" => "Ghostty",
        "WezTerm" => "WezTerm",
        "Hyper" => "Hyper",
        "zed" => "Zed",
        "tmux" => "tmux",
        _ => "external",
    }
    .into()
}

/// Pure attribution logic (see module docs). `procs` must already be filtered
/// to external claude processes running in the project directory.
/// `skip_ids`: sessions open as Claude Deck chats; a process naming one of
/// them on its command line is ignored entirely (never re-attributed).
pub fn attribute(
    procs: &[ProcInfo],
    sessions: &[SessionFile],
    skip_ids: &HashSet<String>,
    now: u64,
) -> Vec<Attributed> {
    let known: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    let pids: HashSet<i32> = procs.iter().map(|p| p.pid).collect();
    // Ignore claude processes spawned by another claude process (sub-processes).
    let procs: Vec<&ProcInfo> = procs.iter().filter(|p| !pids.contains(&p.ppid)).collect();

    let mut out: Vec<Attributed> = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let mut unknown: Vec<&ProcInfo> = Vec::new();
    for p in &procs {
        let arg = session_arg(&p.args);
        if arg.as_ref().is_some_and(|id| skip_ids.contains(id)) {
            continue;
        }
        match arg {
            Some(id) if known.contains(id.as_str()) && !taken.contains(&id) => {
                taken.insert(id.clone());
                out.push(Attributed {
                    session_id: id,
                    pid: p.pid,
                    terminal: terminal_label(p),
                    exact: true,
                });
            }
            _ => unknown.push(p),
        }
    }
    let mut by_mtime: Vec<&SessionFile> = sessions.iter().collect();
    by_mtime.sort_by_key(|s| std::cmp::Reverse(s.mtime));
    unknown.sort_by_key(|p| std::cmp::Reverse(p.start));
    for p in unknown {
        let pick = by_mtime.iter().find(|s| {
            !taken.contains(&s.id)
                && (s.mtime + 5 >= p.start || now.saturating_sub(s.mtime) <= RECENT_SECS)
        });
        if let Some(s) = pick {
            taken.insert(s.id.clone());
            out.push(Attributed {
                session_id: s.id.clone(),
                pid: p.pid,
                terminal: terminal_label(p),
                exact: false,
            });
        }
    }
    out
}

/// Environment variables read from other processes (all others are dropped).
pub const ENV_KEEP: &[&str] = &[
    "TERM_PROGRAM",
    "TMUX",
    "CLAUDE_DECK_CHAT",
    "CLAUDE_DECK_SOCK",
];

/// Parse a KERN_PROCARGS2 buffer: argc, exec path, padding, argv, env.
pub fn parse_procargs(buf: &[u8]) -> (Vec<String>, Vec<(String, String)>) {
    if buf.len() < 4 {
        return (vec![], vec![]);
    }
    let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]).max(0) as usize;
    let mut parts = buf[4..].split(|b| *b == 0);
    parts.next(); // exec path
    let mut strings = parts.skip_while(|s| s.is_empty());
    let args: Vec<String> = strings
        .by_ref()
        .take(argc)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    // Only the few variables Claude Deck needs are kept; everything else in a
    // process environment (tokens, keys, …) is discarded immediately.
    let env = strings
        .take_while(|s| !s.is_empty())
        .filter_map(|s| {
            let eq = s.iter().position(|b| *b == b'=')?;
            let key = std::str::from_utf8(&s[..eq]).ok()?;
            if !ENV_KEEP.contains(&key) {
                return None;
            }
            Some((
                key.to_string(),
                String::from_utf8_lossy(&s[eq + 1..]).into_owned(),
            ))
        })
        .collect();
    (args, env)
}

#[cfg(target_os = "macos")]
mod sys {
    use super::{parse_procargs, ProcInfo};
    use std::ffi::CStr;
    use std::mem::{size_of, zeroed};
    use std::path::PathBuf;

    fn pid_list() -> Vec<i32> {
        // SAFETY: libproc calls with correctly sized buffers.
        unsafe {
            let n = libc::proc_listallpids(std::ptr::null_mut(), 0);
            if n <= 0 {
                return vec![];
            }
            let mut pids = vec![0i32; n as usize + 128];
            let bytes = (pids.len() * size_of::<i32>()) as libc::c_int;
            let got = libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes);
            if got <= 0 {
                return vec![];
            }
            pids.truncate(got as usize);
            pids.retain(|p| *p > 0);
            pids
        }
    }

    fn name(pid: i32) -> String {
        let mut buf = [0u8; 256];
        // SAFETY: buffer size passed correctly.
        let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf8_lossy(&buf[..n as usize]).into_owned()
    }

    fn bsdinfo(pid: i32) -> Option<libc::proc_bsdinfo> {
        // SAFETY: zeroed POD struct, size passed correctly.
        unsafe {
            let mut info: libc::proc_bsdinfo = zeroed();
            let sz = size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let r = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                sz,
            );
            (r == sz).then_some(info)
        }
    }

    fn cwd(pid: i32) -> Option<PathBuf> {
        // SAFETY: zeroed POD struct, size passed correctly; path is NUL-terminated.
        unsafe {
            let mut info: libc::proc_vnodepathinfo = zeroed();
            let sz = size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
            let r = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&mut info as *mut libc::proc_vnodepathinfo).cast(),
                sz,
            );
            if r != sz {
                return None;
            }
            // vip_path is a fixed 1024-byte buffer; never read past it.
            let raw: &[u8] = std::slice::from_raw_parts(
                info.pvi_cdir.vip_path.as_ptr().cast::<u8>(),
                std::mem::size_of_val(&info.pvi_cdir.vip_path),
            );
            let p = CStr::from_bytes_until_nul(raw).ok()?;
            let s = p.to_string_lossy();
            (!s.is_empty()).then(|| PathBuf::from(s.into_owned()))
        }
    }

    fn procargs(pid: i32) -> Option<Vec<u8>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        // SAFETY: standard two-call sysctl pattern.
        unsafe {
            let mut size: libc::size_t = 0;
            if libc::sysctl(
                mib.as_mut_ptr(),
                3,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            ) != 0
            {
                return None;
            }
            let mut buf = vec![0u8; size];
            if libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buf.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            ) != 0
            {
                return None;
            }
            buf.truncate(size);
            Some(buf)
        }
    }

    /// Info for one of *our own user's* processes (None for anyone else's).
    pub fn proc_info(pid: i32) -> Option<ProcInfo> {
        let bsd = bsdinfo(pid)?;
        // SAFETY: getuid never fails.
        if bsd.pbi_uid != unsafe { libc::getuid() } {
            return None;
        }
        let name = name(pid);
        let (args, env) = procargs(pid)
            .map(|b| parse_procargs(&b))
            .unwrap_or_default();
        Some(ProcInfo {
            pid,
            ppid: bsd.pbi_ppid as i32,
            pgid: bsd.pbi_pgid as i32,
            name,
            cwd: cwd(pid),
            args,
            env,
            start: bsd.pbi_start_tvsec,
        })
    }

    /// All processes that look like Claude Code (cheap name check first).
    pub fn claude_processes() -> Vec<ProcInfo> {
        pid_list()
            .into_iter()
            .filter(|pid| super::maybe_claude(&name(*pid)))
            .filter_map(proc_info) // also enforces same uid before reading argv/env
            .filter(super::is_claude_process)
            .collect()
    }
}

#[cfg(target_os = "macos")]
pub use sys::{claude_processes, proc_info};

#[cfg(not(target_os = "macos"))]
pub fn claude_processes() -> Vec<ProcInfo> {
    Vec::new()
}
#[cfg(not(target_os = "macos"))]
pub fn proc_info(_pid: i32) -> Option<ProcInfo> {
    None
}

/// Decide whether "Take over" may signal `pid`: `in_project` is the process
/// as currently found among this project's external claude processes, `any`
/// the same pid looked up globally. Returns Ok(true) to signal, Ok(false) if
/// it is already gone, Err if it is no longer the process the user confirmed.
pub fn takeover_decision(
    in_project: Option<&ProcInfo>,
    any: Option<&ProcInfo>,
    confirmed_start: u64,
) -> Result<bool, String> {
    match (in_project, any) {
        (Some(p), _) if p.start == confirmed_start => Ok(true),
        (Some(_), _) => Err("that process changed; refresh and try again".into()),
        (None, Some(p)) if p.start == confirmed_start => {
            Err("that process is not running in this project any more".into())
        }
        (None, _) => Ok(false),
    }
}

/// Ask a process to exit (SIGTERM) and wait up to `timeout` for it to go away.
pub fn terminate(pid: i32, timeout: std::time::Duration) -> bool {
    // SAFETY: plain signal syscalls.
    unsafe {
        if libc::kill(pid, libc::SIGTERM) != 0 {
            return libc::kill(pid, 0) != 0; // already gone?
        }
    }
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
        // SAFETY: existence check only.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_names_claude_runs_under() {
        for n in [
            "claude",
            "claude.exe",
            "node",
            "bun",
            "2.1.352",
            "2.2.0-beta.1",
        ] {
            assert!(maybe_claude(n), "{n}");
        }
        for n in ["zsh", "7zz", "", "Finder", "vim"] {
            assert!(!maybe_claude(n), "{n}");
        }
    }

    /// With a chat open on this Mac: cargo test finds_running -- --ignored --nocapture
    #[test]
    #[ignore]
    fn finds_running_claude() {
        let all = claude_processes();
        let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        println!("{names:?}");
        assert!(!all.is_empty());
    }

    fn proc(pid: i32, args: &[&str], start: u64, term: &str) -> ProcInfo {
        ProcInfo {
            pid,
            ppid: 100_000,
            pgid: pid,
            name: "claude".into(),
            cwd: Some("/p".into()),
            args: args.iter().map(|s| s.to_string()).collect(),
            env: vec![("TERM_PROGRAM".into(), term.into())],
            start,
        }
    }
    fn sf(id: &str, mtime: u64) -> SessionFile {
        SessionFile {
            id: id.into(),
            mtime,
        }
    }

    #[test]
    fn parses_session_args() {
        let a = |v: &[&str]| session_arg(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a(&["claude", "--resume", "abc"]).as_deref(), Some("abc"));
        assert_eq!(
            a(&["claude", "-r", "abc", "--model", "x"]).as_deref(),
            Some("abc")
        );
        assert_eq!(a(&["claude", "--session-id=xyz"]).as_deref(), Some("xyz"));
        assert_eq!(a(&["claude", "--resume"]), None);
        assert_eq!(a(&["claude", "--resume", "--verbose"]), None);
        assert_eq!(a(&["claude", "--continue"]), None);
    }

    #[test]
    fn exact_ids_win_then_newest_files_by_process_start() {
        let now = 10_000;
        let procs = vec![
            proc(1, &["claude", "--resume", "s-old"], 100, "iTerm.app"),
            proc(2, &["claude"], 9_000, "Apple_Terminal"), // started recently
            proc(3, &["claude"], 5_000, "vscode"),
        ];
        let sessions = vec![
            sf("s-old", 200),
            sf("a", 9_500),
            sf("b", 6_000),
            sf("c", 4_000),
        ];
        let r = attribute(&procs, &sessions, &HashSet::new(), now);
        assert_eq!(r.len(), 3);
        assert_eq!(
            r[0],
            Attributed {
                session_id: "s-old".into(),
                pid: 1,
                terminal: "iTerm".into(),
                exact: true
            }
        );
        assert_eq!(
            (r[1].pid, r[1].session_id.as_str(), r[1].terminal.as_str()),
            (2, "a", "Terminal")
        );
        assert_eq!(
            (r[2].pid, r[2].session_id.as_str(), r[2].exact),
            (3, "b", false)
        );
    }

    #[test]
    fn unknown_process_needs_a_fresh_or_post_start_file() {
        let procs = vec![proc(7, &["claude"], 9_000, "")];
        // Only an old transcript written long before the process started: not attributed.
        assert!(attribute(&procs, &[sf("old", 1_000)], &HashSet::new(), 10_000).is_empty());
        // Recently written (within 120 s) counts even if before start (e.g. --continue).
        let r = attribute(
            &[proc(7, &["claude", "--continue"], 9_990, "")],
            &[sf("x", 9_950)],
            &HashSet::new(),
            10_000,
        );
        assert_eq!(r[0].session_id, "x");
        assert_eq!(r[0].terminal, "external");
    }

    #[test]
    fn unknown_exact_id_falls_back_and_children_are_ignored() {
        let mut child = proc(9, &["claude"], 9_100, "");
        child.ppid = 8;
        let procs = vec![
            proc(8, &["claude", "--resume", "missing"], 9_000, "iTerm.app"),
            child,
        ];
        let r = attribute(&procs, &[sf("s1", 9_500)], &HashSet::new(), 10_000);
        assert_eq!(
            r,
            vec![Attributed {
                session_id: "s1".into(),
                pid: 8,
                terminal: "iTerm".into(),
                exact: false
            }]
        );
    }

    #[test]
    fn processes_of_sessions_open_in_deck_are_skipped() {
        let procs = vec![proc(
            1,
            &["claude", "--resume", "deck-open"],
            9_000,
            "iTerm.app",
        )];
        let skip: HashSet<String> = ["deck-open".to_string()].into();
        // Even though another fresh transcript exists, the process is not re-attributed.
        assert!(attribute(&procs, &[sf("other", 9_900)], &skip, 10_000).is_empty());
    }

    #[test]
    fn one_transcript_per_process() {
        let procs = vec![
            proc(1, &["claude"], 9_000, ""),
            proc(2, &["claude"], 9_001, ""),
        ];
        let r = attribute(&procs, &[sf("only", 9_500)], &HashSet::new(), 10_000);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].pid, 2);
    }

    #[test]
    fn takeover_requires_same_process_start() {
        let p = proc(5, &["claude"], 1_000, "");
        assert_eq!(takeover_decision(Some(&p), Some(&p), 1_000), Ok(true));
        // pid reused by a different process (other start time) → refuse.
        assert!(takeover_decision(Some(&p), Some(&p), 999).is_err());
        // Same process but it left the project folder → refuse.
        assert!(takeover_decision(None, Some(&p), 1_000).is_err());
        // Gone, or pid now belongs to an unrelated process → nothing to signal.
        assert_eq!(takeover_decision(None, None, 1_000), Ok(false));
        assert_eq!(takeover_decision(None, Some(&p), 7), Ok(false));
    }

    #[test]
    fn terminal_labels() {
        let mut p = proc(1, &["claude"], 0, "iTerm.app");
        assert_eq!(terminal_label(&p), "iTerm");
        p.env.push(("TMUX".into(), "/tmp/tmux,1,0".into()));
        assert_eq!(terminal_label(&p), "tmux");
        p.env = vec![("CLAUDE_DECK_CHAT".into(), "x".into())];
        assert_eq!(terminal_label(&p), "Claude Deck");
    }

    #[test]
    fn detects_claude_processes() {
        let mut p = proc(1, &["/opt/homebrew/bin/claude"], 0, "");
        assert!(is_claude_process(&p));
        p.name = "claude.exe".into();
        assert!(is_claude_process(&p));
        p.args = vec!["ugrep".into(), "-G".into()];
        assert!(
            !is_claude_process(&p),
            "bundled multi-call tools are not sessions"
        );
        p.args.clear();
        assert!(is_claude_process(&p));
        p.name = "claude-deck".into();
        p.args = vec!["/Applications/Claude Deck.app/Contents/MacOS/claude-deck".into()];
        assert!(!is_claude_process(&p));
        p.name = "node".into();
        p.args = vec![
            "node".into(),
            "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js".into(),
        ];
        assert!(is_claude_process(&p));
        p.args = vec!["node".into(), "server.js".into()];
        assert!(!is_claude_process(&p));
    }

    #[test]
    fn parses_kern_procargs2() {
        let mut b = 2i32.to_ne_bytes().to_vec();
        b.extend_from_slice(
            b"/usr/bin/claude\0\0\0\0claude\0--resume\0TERM_PROGRAM=iTerm.app\0HOME=/h\0API_KEY=secret\0\0\0junk",
        );
        let (args, env) = parse_procargs(&b);
        assert_eq!(args, vec!["claude", "--resume"]);
        // Only allow-listed variables survive (HOME is dropped).
        assert_eq!(env, vec![("TERM_PROGRAM".into(), "iTerm.app".into())]);
        assert_eq!(parse_procargs(&[1, 0]), (vec![], vec![]));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_own_process_info() {
        let me = proc_info(std::process::id() as i32).expect("own process info");
        assert!(me.cwd.is_some());
        assert!(!me.args.is_empty());
        assert!(me.start > 0);
    }

    /// Manual check against the real process table:
    /// `cargo test print_claude_processes -- --ignored --nocapture`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn print_claude_processes() {
        for p in claude_processes() {
            println!(
                "pid={} ppid={} pgid={} start={} cwd={:?} term={} session={:?} args={:?}",
                p.pid,
                p.ppid,
                p.pgid,
                p.start,
                p.cwd,
                terminal_label(&p),
                session_arg(&p.args),
                p.args
            );
        }
    }

    /// Manual end-to-end check for one project folder:
    /// `DECK_PROJECT=/path/to/project cargo test print_project_attribution -- --ignored --nocapture`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn print_project_attribution() {
        let Ok(project) = std::env::var("DECK_PROJECT") else {
            return;
        };
        let canon = std::fs::canonicalize(&project).unwrap();
        let procs: Vec<ProcInfo> = claude_processes()
            .into_iter()
            .filter(|p| p.cwd.as_deref() == Some(canon.as_path()))
            .collect();
        let home = std::env::var("HOME").unwrap();
        let dir = crate::history::project_sessions_dir(
            &Path::new(&home).join(".claude/projects"),
            &project,
        );
        let files: Vec<SessionFile> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let id = e.path().file_stem()?.to_str()?.to_string();
                let m = e.metadata().ok()?.modified().ok()?;
                Some(SessionFile {
                    id,
                    mtime: m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs(),
                })
            })
            .collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        for a in attribute(&procs, &files, &HashSet::new(), now) {
            let path = dir.join(format!("{}.jsonl", a.session_id));
            let mtime = files.iter().find(|f| f.id == a.session_id).unwrap().mtime;
            let lines = crate::transcript::tail_lines(&path, 64 * 1024);
            let mut lt = crate::transcript::LineTail::starting_at_tail(
                std::fs::metadata(&path).unwrap().len(),
                1 << 20,
            )
            .0;
            let items = crate::transcript::lines_to_items(&lt.read_new(&path).unwrap().lines);
            println!(
                "{a:?} status={} items={} last={:?}",
                crate::transcript::derive_status(&lines, now.saturating_sub(mtime)),
                items.len(),
                items.last()
            );
        }
    }
}
