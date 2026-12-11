//! Unix socket that receives "<chat id> <state>\n" lines from the
//! `claude-deck-hook` helper (run by Claude Code hooks inside each chat's PTY).
//! Purely event-driven: one blocking accept loop on a dedicated thread.

use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const STATES: &[&str] = &["running", "waiting", "done", "idle", "clear"];

/// Socket path: ~/.claude-deck/run/deck-<pid>.sock (short enough for sun_path).
pub fn socket_path(home: &Path) -> PathBuf {
    home.join(".claude-deck")
        .join("run")
        .join(format!("deck-{}.sock", std::process::id()))
}

fn valid_chat_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

pub fn parse_line(line: &str) -> Option<(String, String)> {
    let mut it = line.split_whitespace();
    let chat = it.next()?;
    let state = it.next()?;
    if it.next().is_some() || !valid_chat_id(chat) || !STATES.contains(&state) {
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
        std::fs::create_dir_all(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        cleanup_stale(dir);
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    std::thread::Builder::new()
        .name("state-sock".into())
        .spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut s) = conn else { continue };
                let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
                // Emit each line as soon as it arrives (the client may not half-close).
                let mut reader = BufReader::new((&mut s).take(4096));
                let mut line = String::new();
                for _ in 0..16 {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if let Some((chat, state)) = parse_line(&line) {
                                on_state(chat, state);
                            }
                        }
                    }
                }
            }
        })?;
    Ok(())
}

/// Remove sockets left behind by crashed instances (pid no longer alive).
fn cleanup_stale(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(pid) = name
            .strip_prefix("deck-")
            .and_then(|r| r.strip_suffix(".sock"))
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
