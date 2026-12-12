//! Unix socket that receives "<chat id> <state>\n" lines from the
//! `claude-deck-hook` helper (run by Claude Code hooks inside each chat's PTY).
//! Purely event-driven: one blocking accept loop on a dedicated thread.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const STATES: &[&str] = &[
    "prompt", "asking", "running", "waiting", "done", "rest", "idle", "clear",
];

/// Socket path: ~/.claude-deck/run/deck-<pid>.sock (short enough for sun_path).
pub fn socket_path(home: &Path) -> PathBuf {
    home.join(".claude-deck")
        .join("run")
        .join(format!("deck-{}.sock", std::process::id()))
}

pub fn parse_line(line: &str) -> Option<(String, String)> {
    let mut it = line.split_whitespace();
    let chat = it.next()?;
    let state = it.next()?;
    if it.next().is_some() || !crate::validate::is_chat_id(chat) || !STATES.contains(&state) {
        return None;
    }
    Some((chat.to_string(), state.to_string()))
}

/// Bind the socket and start the accept thread. `on_state(chat_id, state)`.
pub fn start<F>(path: &Path, on_state: F) -> std::io::Result<()>
where
    F: Fn(String, String) + Send + 'static,
{
    if let Some(dir) = path.parent() {
        // The run dir must be private; otherwise no socket.
        crate::fsutil::ensure_private_dir(dir)?;
        cleanup_stale(dir);
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new()
        .name("state-sock".into())
        .spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut s) = conn else { continue };
                if let Some(line) = read_one_line(&mut s) {
                    if let Some((chat, state)) = parse_line(&line) {
                        on_state(chat, state);
                    }
                }
            }
        })?;
    Ok(())
}

pub const MAX_LINE: usize = 128;
pub const CONN_DEADLINE: Duration = Duration::from_millis(500);

/// Read at most one line of at most MAX_LINE bytes, spending at most
/// CONN_DEADLINE on the connection in total (slow clients can't stall us).
fn read_one_line(s: &mut impl ReadTimeout) -> Option<String> {
    let deadline = Instant::now() + CONN_DEADLINE;
    let mut buf = [0u8; MAX_LINE];
    let mut n = 0;
    while n < MAX_LINE {
        let left = deadline.checked_duration_since(Instant::now())?;
        if left.is_zero() {
            return None;
        }
        // macOS rejects SO_RCVTIMEO (EINVAL) once the peer has already closed;
        // then reads can't block anyway, so the error is safe to ignore.
        let _ = s.set_timeout(left);
        match s.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => {
                n += k;
                if buf[..n].contains(&b'\n') {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let end = buf[..n].iter().position(|b| *b == b'\n').unwrap_or(n);
    std::str::from_utf8(&buf[..end]).ok().map(str::to_string)
}

/// A readable stream with a settable read timeout (UnixStream; mockable in tests).
pub trait ReadTimeout: Read {
    fn set_timeout(&mut self, d: Duration) -> std::io::Result<()>;
}

impl ReadTimeout for std::os::unix::net::UnixStream {
    fn set_timeout(&mut self, d: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(d))
    }
}

/// Remove sockets left behind by crashed instances (pid no longer alive).
fn cleanup_stale(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        // deck-<pid>.sock and deck-<pid>-perm.sock
        let Some(pid) = name
            .strip_prefix("deck-")
            .and_then(|r| r.strip_suffix(".sock"))
            .map(|r| r.strip_suffix("-perm").unwrap_or(r))
        else {
            continue;
        };
        let Ok(pid) = pid.parse::<i32>() else {
            continue;
        };
        // SAFETY: kill with signal 0 only checks for process existence.
        let alive = unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        if !alive {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    #[test]
    fn parses_lines() {
        assert_eq!(
            parse_line("3f2a-11 running"),
            Some(("3f2a-11".into(), "running".into()))
        );
        assert_eq!(
            parse_line("abc done\r"),
            Some(("abc".into(), "done".into()))
        );
        assert_eq!(parse_line("abc bogus"), None);
        assert_eq!(parse_line("a/b done"), None);
        assert_eq!(parse_line("abc done extra"), None);
        assert_eq!(parse_line(""), None);
    }

    #[test]
    fn slow_or_huge_clients_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run/t.sock");
        let (tx, rx) = mpsc::channel();
        start(&path, move |c, s| tx.send((c, s)).unwrap()).unwrap();
        // A client that connects and never sends anything...
        let _idle = UnixStream::connect(&path).unwrap();
        // ...and one that sends a huge line without newline.
        let mut big = UnixStream::connect(&path).unwrap();
        let _ = big.write_all(&[b'a'; 4096]);
        // A well-behaved client is still served promptly.
        let t0 = std::time::Instant::now();
        let mut c = UnixStream::connect(&path).unwrap();
        c.write_all(b"ok-1 done\n").unwrap();
        let got = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(got, ("ok-1".into(), "done".into()));
        assert!(
            t0.elapsed() < Duration::from_millis(1500),
            "{:?}",
            t0.elapsed()
        );
        let mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn socket_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sock");
        let (tx, rx) = mpsc::channel();
        start(&path, move |c, s| tx.send((c, s)).unwrap()).unwrap();
        let mut c = UnixStream::connect(&path).unwrap();
        c.write_all(b"chat1 waiting\n").unwrap();
        drop(c);
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got, ("chat1".into(), "waiting".into()));
    }
}
