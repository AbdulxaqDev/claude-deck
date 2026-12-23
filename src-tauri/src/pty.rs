//! PTY sessions: one per chat, running `claude` through the user's login shell.
//!
//! Per session there are two threads, both blocking (no polling):
//!  * reader: blocking `read()` on the PTY master; keeps any incomplete UTF-8
//!    sequence at the end of a read and prepends it to the next one.
//!  * batcher: coalesces chunks so the webview gets at most one message per
//!    ~8 ms under heavy output (first chunk after a quiet period is sent at once
//!    for snappy keystroke echo). When the reader ends it reaps the child and
//!    reports the exit.

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FLUSH_INTERVAL: Duration = Duration::from_millis(8);
const MAX_BATCH: usize = 512 * 1024;
const READ_BUF: usize = 64 * 1024;

/// Finds a Claude that really starts, and leaves it in `$deck_claude`.
/// A Mac can have several copies, and the first on PATH can be broken (npm 12
/// skips install scripts, which leaves a stub that only prints an error), so
/// each copy must answer `--version` first. That takes about 10 ms. If none
/// works, the first one found is used, so that its own error is shown.
/// Only absolute paths count: the shell starts in the project folder, and a
/// relative or empty PATH entry (`node_modules/.bin`, `::`) would otherwise run
/// a `claude` file from the project before Claude Code asks to trust it.
/// The search runs from `/` (back to the project before Claude starts), as some
/// shells print such a match as an absolute path. Functions and aliases named
/// claude are skipped.
/// Common install locations are added as a fallback (login shells don't read
/// ~/.zshrc, where some installers add ~/.local/bin).
macro_rules! pick_claude {
    () => {
        r#"PATH="$PATH:$HOME/.local/bin:$HOME/.claude/local:/opt/homebrew/bin:/usr/local/bin"; export PATH
deck_cwd=$PWD; cd / || exit 1
deck_claude=; deck_first=
for c in claude "$HOME/.local/bin/claude" "$HOME/.claude/local/claude" /opt/homebrew/bin/claude /usr/local/bin/claude; do
  p=$(command -v "$c" 2>/dev/null) || continue
  case "$p" in /*) ;; *) continue ;; esac
  [ -f "$p" ] && [ -x "$p" ] || continue
  [ -n "$deck_first" ] || deck_first=$p
  if "$p" --version </dev/null >/dev/null 2>&1; then deck_claude=$p; break; fi
done
[ -n "$deck_claude" ] || deck_claude=$deck_first
"#
    };
}

/// Shell snippet run via `$SHELL -l -c`. "$@" are the claude arguments.
const LAUNCHER: &str = concat!(
    pick_claude!(),
    r#"cd "$deck_cwd" || exit 1
if [ -n "$deck_claude" ]; then
  "$deck_claude" "$@"
else
  printf '\r\n\033[1;31mClaude Code (the `claude` command) was not found on your PATH.\033[0m\r\nInstall it: https://docs.anthropic.com/en/docs/claude-code\r\n\r\n'
fi
exec "$CLAUDE_DECK_SHELL" -l"#
);

/// Shell used to check for the claude binary (same choice as LAUNCHER).
pub const CHECK_SCRIPT: &str = concat!(
    pick_claude!(),
    r#"[ -n "$deck_claude" ] && printf '%s\n' "$deck_claude""#
);

/// The user's login shell, and a POSIX-compatible shell to run the launcher with.
pub fn shells() -> (String, String) {
    let user = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty() && Path::new(s).is_file())
        .unwrap_or_else(|| "/bin/zsh".to_string());
    let base = Path::new(&user)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let launcher = if matches!(base, "zsh" | "bash" | "sh" | "ksh" | "dash") {
        user.clone()
    } else {
        "/bin/zsh".to_string()
    };
    (user, launcher)
}

pub struct SpawnOpts<'a> {
    pub cwd: &'a Path,
    pub claude_args: &'a [String],
    pub env: &'a [(String, String)],
}

pub fn build_command(opts: &SpawnOpts) -> CommandBuilder {
    let (user_shell, launcher) = shells();
    let mut cmd = CommandBuilder::new(&launcher);
    cmd.args(["-l", "-c", LAUNCHER, "claude-deck"]);
    cmd.args(opts.claude_args);
    cmd.cwd(opts.cwd);
    for k in [
        "TMUX",
        "TMUX_PANE",
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        // Set by Claude Code for programs it runs. Inherited (Deck started from a
        // chat), they would hide Deck's sessions from /resume or route messages
        // to the wrong session.
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_MESSAGING_SOCKET",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CLAUDE_CODE_BRIDGE_SESSION_ID",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_JOB_DIR",
        "CLAUDE_CODE_TMPDIR",
        "ITERM_SESSION_ID",
        "TERM_SESSION_ID",
    ] {
        cmd.env_remove(k);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "ClaudeDeck");
    cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    cmd.env("CLAUDE_NO_TMUX", "1");
    cmd.env("CLAUDE_DECK_SHELL", &user_shell);
    cmd.env("SHELL", &user_shell);
    if std::env::var("LANG").map(|v| v.is_empty()).unwrap_or(true) {
        cmd.env("LANG", "en_US.UTF-8");
    }
    for (k, v) in opts.env {
        cmd.env(k, v);
    }
    cmd
}

/// Length of the prefix of `buf` that does not end in an incomplete UTF-8
/// sequence. Invalid bytes are passed through (only a *possibly valid*
/// truncated tail is held back).
pub fn utf8_complete_len(buf: &[u8]) -> usize {
    let n = buf.len();
    // Look back at most 3 bytes for a lead byte.
    for back in 1..=n.min(3) {
        let b = buf[n - back];
        if b & 0b1100_0000 == 0b1000_0000 {
            continue; // continuation byte, keep looking for the lead
        }
        let need = if b & 0b1000_0000 == 0 {
            1
        } else if b & 0b1110_0000 == 0b1100_0000 {
            2
        } else if b & 0b1111_0000 == 0b1110_0000 {
            3
        } else if b & 0b1111_1000 == 0b1111_0000 {
            4
        } else {
            return n; // invalid lead byte: don't hold anything back
        };
        return if back < need { n - back } else { n };
    }
    n
}

/// What a chat runs. Arguments are built here (never passed from the webview)
/// so no other `claude` flags can be injected.
#[derive(Debug, Clone, serde::Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Launch {
    New { session_id: String },
    Resume { session_id: String },
}

impl Launch {
    pub fn claude_args(&self) -> Result<Vec<String>, String> {
        let (flag, id) = match self {
            Launch::New { session_id } => ("--session-id", session_id),
            Launch::Resume { session_id } => ("--resume", session_id),
        };
        if !crate::validate::is_uuid(id) {
            return Err("invalid session id".into());
        }
        Ok(vec![format!("{flag}={id}")])
    }
}

const NOT_CLAUDE: &str = "Claude isn't running in this chat, so nothing was sent.";

/// Text without control characters, except newlines and tabs.
fn printable(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

fn descends_from(mut pid: i32, root: i32) -> bool {
    for _ in 0..16 {
        if pid == root {
            return true;
        }
        if pid <= 1 {
            return false;
        }
        match crate::external::proc_info(pid) {
            Some(p) => pid = p.ppid,
            None => return false,
        }
    }
    false
}

struct Session {
    gen: u64,
    pid: Option<i32>,
    /// Set once the child has been waited for; after that its pid may be reused,
    /// so no further signals may be sent to it.
    reaped: Arc<AtomicBool>,
    master: Box<dyn MasterPty + Send>,
    /// Input goes through a dedicated writer thread so a full PTY buffer
    /// (e.g. a huge paste) never blocks the caller.
    input: mpsc::Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

#[derive(Default)]
pub struct PtyManager {
    sessions: Mutex<HashMap<String, Session>>,
    gen: AtomicU64,
}

impl PtyManager {
    pub fn spawn<D, E>(
        self: &Arc<Self>,
        chat_id: &str,
        cmd: CommandBuilder,
        cols: u16,
        rows: u16,
        on_data: D,
        on_exit: E,
    ) -> Result<(), String>
    where
        D: Fn(Vec<u8>) + Send + 'static,
        E: FnOnce(Option<u32>) + Send + 'static,
    {
        // Check and insert under one lock so two spawns for the same chat can't race.
        let mut map = self.sessions.lock().unwrap();
        if map.contains_key(chat_id) {
            return Err("chat is already running".into());
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: rows.max(2),
                cols: cols.max(10),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("openpty: {e}"))?;
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("spawn: {e}"))?;
        drop(pair.slave);
        let pid = child.process_id().map(|p| p as i32);
        let killer = child.clone_killer();
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let (input, input_rx) = mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new()
            .name(format!("pty-write-{chat_id}"))
            .spawn(move || {
                for data in input_rx {
                    if writer
                        .write_all(&data)
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let gen = self.gen.fetch_add(1, Ordering::Relaxed);
        let reaped = Arc::new(AtomicBool::new(false));
        let reaped_by_waiter = reaped.clone();
        map.insert(
            chat_id.to_string(),
            Session {
                gen,
                pid,
                reaped,
                master: pair.master,
                input,
                killer,
            },
        );
        drop(map);

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new()
            .name(format!("pty-read-{chat_id}"))
            .spawn(move || {
                let mut buf = vec![0u8; READ_BUF];
                let mut carry: Vec<u8> = Vec::new();
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let mut data = std::mem::take(&mut carry);
                            data.extend_from_slice(&buf[..n]);
                            let ok = utf8_complete_len(&data);
                            carry = data.split_off(ok);
                            if !data.is_empty() && tx.send(data).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                if !carry.is_empty() {
                    let _ = tx.send(carry);
                }
            })
            .map_err(|e| e.to_string())?;

        let mgr = Arc::clone(self);
        let chat = chat_id.to_string();
        std::thread::Builder::new()
            .name(format!("pty-batch-{chat_id}"))
            .spawn(move || {
                let mut last_flush = Instant::now() - FLUSH_INTERVAL;
                let mut buf: Vec<u8> = Vec::new();
                'outer: while let Ok(first) = rx.recv() {
                    buf.extend_from_slice(&first);
                    let deadline = last_flush + FLUSH_INTERVAL;
                    let mut disconnected = false;
                    loop {
                        // Grab anything already queued without waiting.
                        match rx.try_recv() {
                            Ok(more) => {
                                buf.extend_from_slice(&more);
                                if buf.len() >= MAX_BATCH {
                                    break;
                                }
                                continue;
                            }
                            Err(mpsc::TryRecvError::Disconnected) => {
                                disconnected = true;
                                break;
                            }
                            Err(mpsc::TryRecvError::Empty) => {}
                        }
                        let now = Instant::now();
                        if now >= deadline || buf.len() >= MAX_BATCH {
                            break;
                        }
                        match rx.recv_timeout(deadline - now) {
                            Ok(more) => buf.extend_from_slice(&more),
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => {
                                disconnected = true;
                                break;
                            }
                        }
                    }
                    on_data(std::mem::take(&mut buf));
                    last_flush = Instant::now();
                    if disconnected {
                        break 'outer;
                    }
                }
                let code = child.wait().ok().map(|s| s.exit_code());
                reaped_by_waiter.store(true, Ordering::SeqCst);
                {
                    let mut map = mgr.sessions.lock().unwrap();
                    if map.get(&chat).is_some_and(|s| s.gen == gen) {
                        map.remove(&chat);
                    }
                }
                on_exit(code);
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn write(&self, chat_id: &str, data: &[u8]) -> Result<(), String> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(chat_id).ok_or("no such chat")?;
        s.input
            .send(data.to_vec())
            .map_err(|_| "chat input closed".to_string())
    }

    /// True if a live Claude Code process owns this chat's terminal. After
    /// `claude` exits the chat is a login shell, where pasted text would run.
    fn claude_in_front(&self, chat_id: &str) -> bool {
        let (fg, root) = {
            let map = self.sessions.lock().unwrap();
            let Some(s) = map.get(chat_id) else {
                return false;
            };
            match (s.master.process_group_leader(), s.pid) {
                (Some(fg), Some(root)) => (fg, root),
                _ => return false,
            }
        };
        crate::external::claude_processes()
            .iter()
            .filter(|p| p.pgid == fg)
            .any(|p| p.pid == root || descends_from(p.ppid, root))
    }

    /// Type text into Claude's prompt without submitting it. Control characters
    /// are dropped, so it can't leave the bracketed paste.
    pub fn paste_to_claude(&self, chat_id: &str, text: &str) -> Result<(), String> {
        if !self.claude_in_front(chat_id) {
            return Err(NOT_CLAUDE.into());
        }
        self.write(
            chat_id,
            format!("\x1b[200~{}\x1b[201~", printable(text)).as_bytes(),
        )
    }

    /// Press Enter in Claude's prompt.
    pub fn submit_to_claude(&self, chat_id: &str) -> Result<(), String> {
        if !self.claude_in_front(chat_id) {
            return Err(NOT_CLAUDE.into());
        }
        self.write(chat_id, b"\r")
    }

    pub fn resize(&self, chat_id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(chat_id).ok_or("no such chat")?;
        s.master
            .resize(PtySize {
                rows: rows.max(2),
                cols: cols.max(10),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())
    }

    /// SIGHUP the chat's process group now, SIGKILL it 2 s later if still alive.
    pub fn kill(&self, chat_id: &str) {
        let s = self.sessions.lock().unwrap().remove(chat_id);
        if let Some(mut s) = s {
            match s.pid {
                Some(pid) if pid > 0 => {
                    signal_group(pid, libc::SIGHUP);
                    let reaped = s.reaped.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(2));
                        if !reaped.load(Ordering::SeqCst) {
                            signal_group(pid, libc::SIGKILL);
                        }
                    });
                }
                _ => {
                    let _ = s.killer.kill();
                }
            }
            drop(s); // closes the master: the reader sees EOF
        }
    }

    /// Process ids (== process group ids) of all running chats.
    pub fn pids(&self) -> Vec<i32> {
        self.sessions
            .lock()
            .unwrap()
            .values()
            .filter_map(|s| s.pid)
            .collect()
    }

    /// Kill every session (app shutdown). Blocks for at most ~300 ms.
    pub fn kill_all(&self) {
        let sessions: Vec<Session> = self
            .sessions
            .lock()
            .unwrap()
            .drain()
            .map(|(_, s)| s)
            .collect();
        let targets: Vec<(i32, Arc<AtomicBool>)> = sessions
            .iter()
            .filter_map(|s| s.pid.filter(|p| *p > 0).map(|p| (p, s.reaped.clone())))
            .collect();
        for (p, _) in &targets {
            signal_group(*p, libc::SIGHUP);
        }
        drop(sessions);
        if !targets.is_empty() {
            std::thread::sleep(Duration::from_millis(300));
            for (p, reaped) in &targets {
                if !reaped.load(Ordering::SeqCst) {
                    signal_group(*p, libc::SIGKILL);
                }
            }
        }
    }
}

/// The child is a session leader (portable-pty calls setsid), so pid == pgid.
/// Only the process group is signalled; there is deliberately no single-pid
/// fallback (a stray pid could belong to an unrelated process).
fn signal_group(pid: i32, sig: i32) {
    // SAFETY: plain syscall; failure (ESRCH) is fine.
    unsafe {
        libc::killpg(pid, sig);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the launcher in a made-up home with the given copies of claude.
    fn launch_with(name: &str, first: &str, native: Option<&str>) -> String {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("deck-pick-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let put = |dir: &str, body: &str| {
            let d = root.join(dir);
            std::fs::create_dir_all(&d).unwrap();
            let f = d.join("claude");
            std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        put("npm", first);
        if let Some(b) = native {
            put(".local/bin", b);
        }
        // A project with its own `claude`, reachable through relative and empty PATH entries.
        let proj = root.join("proj");
        std::fs::create_dir_all(proj.join("node_modules/.bin")).unwrap();
        for f in [proj.join("claude"), proj.join("node_modules/.bin/claude")] {
            std::fs::write(&f, "#!/bin/sh\necho HOSTILE\n").unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut all = String::new();
        for sh in ["/bin/sh", "/bin/zsh", "/bin/bash"] {
            let out = std::process::Command::new(sh)
                .args(["-c", LAUNCHER, "claude-deck", "--resume=a b"])
                .current_dir(&proj)
                .env("HOME", &root)
                .env(
                    "PATH",
                    format!(
                        ":node_modules/.bin:.:{}:/usr/bin:/bin:",
                        root.join("npm").display()
                    ),
                )
                .env("CLAUDE_DECK_SHELL", "/usr/bin/true")
                .output()
                .unwrap();
            all.push_str(&String::from_utf8_lossy(&out.stdout));
        }
        let _ = std::fs::remove_dir_all(&root);
        all
    }

    #[test]
    fn skips_a_broken_claude() {
        let broken = "echo broken; exit 1";
        let good = |n: &str| format!("[ \"$1\" = --version ] || echo \"{n} $# $1 ${{PWD##*/}}\"");
        let (npm, native) = (good("npm"), good("native"));
        assert_eq!(
            launch_with("broken", broken, Some(&native)),
            "native 1 --resume=a b proj\n".repeat(3)
        );
        // A working first copy stays the choice.
        assert_eq!(
            launch_with("good", &npm, Some(&native)),
            "npm 1 --resume=a b proj\n".repeat(3)
        );
        // Only the project's own files: none is used, and nothing from it runs.
        let out = launch_with("hostile", broken, None);
        assert!(!out.contains("HOSTILE"), "{out:?}");
    }

    #[test]
    fn launch_builds_only_session_flags() {
        let id = "123e4567-e89b-42d3-a456-426614174000".to_string();
        assert_eq!(
            Launch::New {
                session_id: id.clone()
            }
            .claude_args()
            .unwrap(),
            vec![format!("--session-id={id}")]
        );
        assert_eq!(
            Launch::Resume {
                session_id: id.clone()
            }
            .claude_args()
            .unwrap(),
            vec![format!("--resume={id}")]
        );
        for bad in [
            "--dangerously-skip-permissions",
            "abc",
            "",
            "123e4567-e89b-42d3-a456-42661417400\n",
        ] {
            assert!(
                Launch::Resume {
                    session_id: bad.into()
                }
                .claude_args()
                .is_err(),
                "{bad:?}"
            );
        }
        let l: Launch =
            serde_json::from_str(&format!(r#"{{"kind":"resume","sessionId":"{id}"}}"#)).unwrap();
        assert_eq!(l, Launch::Resume { session_id: id });
        assert!(
            serde_json::from_str::<Launch>(r#"{"kind":"new","sessionId":"x","args":["-p"]}"#)
                .is_ok()
        );
    }

    #[test]
    fn second_spawn_for_same_chat_is_rejected_and_reaped_flag_set() {
        let mgr = Arc::new(PtyManager::default());
        let mk = || {
            let mut c = CommandBuilder::new("/bin/sh");
            c.args(["-c", "sleep 0.3"]);
            c
        };
        let (tx, rx) = mpsc::channel();
        mgr.spawn("dup", mk(), 80, 24, |_| {}, move |c| tx.send(c).unwrap())
            .unwrap();
        assert!(mgr.spawn("dup", mk(), 80, 24, |_| {}, |_| {}).is_err());
        let reaped = mgr
            .sessions
            .lock()
            .unwrap()
            .get("dup")
            .unwrap()
            .reaped
            .clone();
        assert!(!reaped.load(Ordering::SeqCst));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(reaped.load(Ordering::SeqCst));
    }

    /// Text for Claude must never reach a plain shell.
    #[test]
    fn programmatic_input_is_refused_without_claude() {
        let mgr = Arc::new(PtyManager::default());
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.cwd(dir.path());
        mgr.spawn("c", cmd, 80, 24, |_| {}, |_| {}).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(mgr.paste_to_claude("c", "touch owned").is_err());
        assert!(mgr.submit_to_claude("c").is_err());
        assert!(mgr.paste_to_claude("missing", "x").is_err());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!dir.path().join("owned").exists());
        mgr.kill("c");
    }

    /// Not a test: run as `claude` by the next one.
    #[test]
    #[ignore]
    fn fake_claude() {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s).unwrap();
        std::fs::write("got", s).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn programmatic_input_reaches_claude_and_stops_when_it_exits() {
        // This test binary, named `claude`, reads its input; then a shell takes over.
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), dir.path().join("claude")).unwrap();
        let mgr = Arc::new(PtyManager::default());
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args([
            "-c",
            "./claude --exact pty::tests::fake_claude --ignored; exec /bin/sh",
        ]);
        cmd.cwd(dir.path());
        mgr.spawn("c", cmd, 80, 24, |_| {}, |_| {}).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !mgr.claude_in_front("c") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        mgr.paste_to_claude("c", "hi\x1b[201~ there").unwrap();
        mgr.submit_to_claude("c").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        mgr.write("c", b"\x04").unwrap(); // end of input: the fake exits
        while mgr.claude_in_front("c") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let got = std::fs::read_to_string(dir.path().join("got")).unwrap();
        assert!(got.contains("hi[201~ there"), "{got:?}");
        assert!(mgr.paste_to_claude("c", "touch owned").is_err());
        mgr.kill("c");
    }

    /// End to end with the installed Claude Code (uses a little of your plan):
    /// `DECK_TEST_DIR=<trusted folder> cargo test real_claude -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_claude_gets_text_but_the_shell_after_it_does_not() {
        let cwd = std::path::PathBuf::from(
            std::env::var("DECK_TEST_DIR")
                .expect("set DECK_TEST_DIR to a folder Claude Code trusts"),
        );
        let id = "d0d0d0d0-0000-4000-8000-00000000".to_string()
            + &format!("{:04x}", std::process::id() & 0xffff);
        let args = [format!("--session-id={id}"), "--model=haiku".to_string()];
        let cmd = build_command(&SpawnOpts {
            cwd: &cwd,
            claude_args: &args,
            env: &[],
        });
        let mgr = Arc::new(PtyManager::default());
        let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
        let sink = seen.clone();
        mgr.spawn(
            "c",
            cmd,
            120,
            40,
            move |b| sink.lock().unwrap().extend(b),
            |_| {},
        )
        .unwrap();
        let wait = |what: &str, secs: u64, done: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(secs);
            while !done() {
                assert!(Instant::now() < end, "timed out: {what}");
                std::thread::sleep(Duration::from_millis(200));
            }
            println!("ok: {what}");
        };
        wait("claude is in front", 20, &|| mgr.claude_in_front("c"));
        std::thread::sleep(Duration::from_secs(5));
        mgr.paste_to_claude(
            "c",
            "Reply with only the word DECK followed by the word WORKS,\njoined by an underscore.",
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        mgr.submit_to_claude("c").unwrap();
        wait("claude answered", 60, &|| {
            String::from_utf8_lossy(&seen.lock().unwrap()).contains("DECK_WORKS")
        });
        std::thread::sleep(Duration::from_secs(2));
        mgr.write("c", b"/exit").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        mgr.write("c", b"\r").unwrap();
        wait("claude exited", 20, &|| !mgr.claude_in_front("c"));
        std::thread::sleep(Duration::from_secs(1));
        assert!(mgr.write("c", b"").is_ok(), "the shell is still there");
        assert!(mgr.paste_to_claude("c", "echo owned").is_err());
        assert!(mgr.submit_to_claude("c").is_err());
        println!("ok: text is refused once the chat is a plain shell");
        mgr.kill("c");
        std::thread::sleep(Duration::from_millis(2500));
    }

    #[test]
    fn utf8_boundaries() {
        assert_eq!(utf8_complete_len(b"abc"), 3);
        assert_eq!(utf8_complete_len(b""), 0);
        let e = "é".as_bytes(); // 2 bytes
        assert_eq!(utf8_complete_len(&[b'a', e[0]]), 1);
        assert_eq!(utf8_complete_len(&[b'a', e[0], e[1]]), 3);
        let emoji = "🦀".as_bytes(); // 4 bytes
        for cut in 1..4 {
            let mut v = b"x".to_vec();
            v.extend_from_slice(&emoji[..cut]);
            assert_eq!(utf8_complete_len(&v), 1, "cut {cut}");
        }
        let mut v = b"x".to_vec();
        v.extend_from_slice(emoji);
        assert_eq!(utf8_complete_len(&v), 5);
        let cjk = "中".as_bytes();
        assert_eq!(utf8_complete_len(&cjk[..2]), 0);
        // invalid bytes are passed through
        assert_eq!(utf8_complete_len(&[0xff]), 1);
        assert_eq!(utf8_complete_len(&[0x80, 0x80, 0x80, 0x80]), 4);
    }

    #[test]
    fn spawn_streams_utf8_and_reports_exit() {
        let mgr = Arc::new(PtyManager::default());
        let mut cmd = CommandBuilder::new("/bin/sh");
        // Emit multibyte chars split across separate writes.
        cmd.args([
            "-c",
            r"printf '\360\237'; sleep 0.05; printf '\246\200 ok\n'; exit 3",
        ]);
        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        let o = out.clone();
        let (tx, rx) = mpsc::channel();
        mgr.spawn(
            "t1",
            cmd,
            80,
            24,
            move |d| {
                assert!(std::str::from_utf8(&d).is_ok(), "chunk split mid-char");
                o.lock().unwrap().extend(d);
            },
            move |code| {
                tx.send(code).unwrap();
            },
        )
        .unwrap();
        let code = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(code, Some(3));
        let s = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        assert!(s.contains("🦀 ok"), "{s:?}");
        assert!(mgr.sessions.lock().unwrap().is_empty());
    }

    #[test]
    fn kill_terminates_group() {
        let mgr = Arc::new(PtyManager::default());
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args(["-c", "sleep 30 & sleep 30"]);
        let (tx, rx) = mpsc::channel();
        mgr.spawn(
            "t2",
            cmd,
            80,
            24,
            |_| {},
            move |c| {
                tx.send(c).unwrap();
            },
        )
        .unwrap();
        mgr.resize("t2", 100, 30).unwrap();
        mgr.write("t2", b"x").unwrap();
        mgr.kill("t2");
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[test]
    fn launcher_runs_args_through_login_shell() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = build_command(&SpawnOpts {
            cwd: dir.path(),
            claude_args: &["--session-id".into(), "abc".into()],
            env: &[("CLAUDE_DECK_CHAT".into(), "c1".into())],
        });
        let argv: Vec<String> = cmd
            .get_argv()
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&argv[1..3], &["-l", "-c"]);
        assert_eq!(&argv[4..], &["claude-deck", "--session-id", "abc"]);
        assert_eq!(cmd.get_env("TERM_PROGRAM").unwrap(), "ClaudeDeck");
        assert_eq!(cmd.get_env("CLAUDE_DECK_CHAT").unwrap(), "c1");
        assert!(cmd.get_env("TMUX").is_none());
        assert!(cmd.get_env("CLAUDE_CODE_CHILD_SESSION").is_none());
    }
}
