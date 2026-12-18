//! Voice input: runs the "Claude Deck Voice" helper (src-tauri/voice) and passes its
//! text on to the page. The helper owns the microphone permission; this process
//! never touches audio. Text is kept in memory only and is never logged.

use crate::words::Glossary;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, RwLock};
use tauri::ipc::Channel;

const APP: &str = "Claude Deck Voice.app";
const PROGRAM: &str = "Contents/MacOS/Claude Deck Voice";
const FILES: [&str; 4] = [
    PROGRAM,
    "Contents/Info.plist",
    "Contents/Resources/icon.icns",
    "Contents/_CodeSignature/CodeResources",
];
/// More than ten minutes of speech; a longer line means something is wrong.
const MAX_LINE: u64 = 256 * 1024;

struct Session {
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
}

impl Session {
    fn end(self) {
        drop(self.stdin);
        // Child::kill does nothing once the process was waited for.
        let _ = self.child.lock().unwrap().kill();
    }
}

#[derive(Default)]
struct Slot {
    session: Option<Session>,
    /// Runs up to this one were cancelled, even if they have not started yet.
    cancelled: u64,
}

/// At most one helper runs at a time.
#[derive(Default)]
pub struct Voice(Mutex<Slot>);

impl Voice {
    fn start(
        &self,
        run: u64,
        exe: &Path,
        mode: &str,
        first_line: Option<String>,
        names: Option<Arc<RwLock<Glossary>>>,
        out: Channel<Value>,
    ) -> Result<(), String> {
        let mut slot = self.0.lock().unwrap();
        if run <= slot.cancelled {
            return Err("cancelled".into());
        }
        if let Some(old) = slot.session.take() {
            old.end();
        }
        let keep = ["HOME", "TMPDIR", "USER", "LANG"];
        let mut child = Command::new(exe)
            .arg(mode)
            .env_clear()
            .envs(keep.iter().filter_map(|k| Some((k, std::env::var_os(k)?))))
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Voice input could not start: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("no input pipe")?;
        let stdout = child.stdout.take().ok_or("no output pipe")?;
        if let Some(l) = first_line {
            // Short (see `names_line`), and the helper reads it at once.
            let _ = stdin.write_all(l.as_bytes());
        }
        let child = Arc::new(Mutex::new(child));
        slot.session = Some(Session {
            child: child.clone(),
            stdin,
        });
        std::thread::spawn(move || {
            let ended = pump(stdout, names.as_deref(), |v| out.send(v).is_ok());
            if !ended {
                let _ = out.send(json!({ "type": "error", "code": "ended" }));
            }
            let mut c = child.lock().unwrap();
            let _ = c.kill();
            let _ = c.wait();
        });
        Ok(())
    }

    /// End the helper, and never start `run` or an earlier one.
    pub fn cancel(&self, run: u64) {
        let mut slot = self.0.lock().unwrap();
        slot.cancelled = slot.cancelled.max(run);
        if let Some(s) = slot.session.take() {
            s.end();
        }
    }

    fn stop(&self) {
        if let Some(s) = self.0.lock().unwrap().session.as_mut() {
            let _ = s.stdin.write_all(b"stop\n");
        }
    }
}

/// Forward the helper's lines. True when it finished properly.
fn pump(from: impl Read, names: Option<&RwLock<Glossary>>, send: impl Fn(Value) -> bool) -> bool {
    let mut r = BufReader::new(from);
    loop {
        let mut line = Vec::new();
        match r.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(n) if n > 0 && line.ends_with(b"\n") => {}
            _ => return false,
        }
        let Some(v) = event(&line, names) else {
            continue;
        };
        let last = matches!(
            v["type"].as_str(),
            Some("done" | "error" | "installed" | "command")
        );
        if !send(v) || last {
            return last;
        }
    }
}

/// One checked event: only known fields get through. Text for Claude (`names` given) gets
/// its code words fixed; commands for Deck stay as they were heard.
fn event(line: &[u8], names: Option<&RwLock<Glossary>>) -> Option<Value> {
    let fix = |t: &str| match names {
        Some(n) => crate::words::fix(t, &n.read().unwrap()),
        None => t.to_string(),
    };
    let v: Value = serde_json::from_slice(line).ok()?;
    let text = |k: &str| {
        let t: String = v[k]
            .as_str()
            .unwrap_or("")
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        t
    };
    let word = |k: &str| {
        let t = v[k].as_str().unwrap_or("");
        t.chars()
            .filter(|c| c.is_ascii_lowercase() || *c == '_')
            .take(24)
            .collect::<String>()
    };
    Some(match v["type"].as_str()? {
        t @ ("ready" | "asking" | "quiet" | "installed") => json!({ "type": t }),
        t @ ("level" | "download") => {
            json!({ "type": t, "v": v["v"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) })
        }
        "text" => {
            // Fix both parts together: a name may be split between them.
            let done = fix(&text("final"));
            let all = fix(&format!("{}{}", text("final"), text("partial")));
            match all.strip_prefix(&done) {
                Some(rest) => json!({ "type": "text", "final": done, "partial": rest }),
                None => json!({ "type": "text", "final": "", "partial": all }),
            }
        }
        "done" => {
            let guesses: Vec<String> = v["guesses"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .take(10)
                .map(|g| g.chars().filter(|c| !c.is_control()).take(300).collect())
                .collect();
            json!({ "type": "done", "text": fix(&text("text")), "guesses": guesses, "reason": word("reason") })
        }
        "command" => {
            let action: String = v["action"]
                .as_str()?
                .chars()
                .filter(char::is_ascii_alphabetic)
                .take(24)
                .collect();
            let value: String = text("value").chars().take(200).collect();
            json!({ "type": "command", "action": action, "value": value })
        }
        "error" => json!({ "type": "error", "code": word("code") }),
        _ => return None,
    })
}

/// Where the helper runs from, ready to use.
///
/// It must not run inside Claude Deck.app: macOS would count it as Claude Deck, and the
/// microphone permission would belong to Deck and every command in its chats. The copy in
/// Deck's own folder is compared with the signed original every time.
fn install(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    let from = helper().ok_or("Voice input is missing from this copy of Claude Deck.")?;
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    copy_app(&from, &dir.join("voice"))
        .map_err(|e| format!("Voice input could not be prepared: {e}"))
}

fn copy_app(from: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    const MAX: u64 = 16 * 1024 * 1024;
    crate::fsutil::ensure_private_dir(dir)?;
    let to = dir.join(APP);
    let mut files = vec![];
    for f in FILES {
        files.push((f, crate::fsutil::read_file(&from.join(f), MAX)?));
    }
    let same = files.iter().all(|(f, want)| {
        crate::fsutil::read_file(&to.join(f), MAX).is_ok_and(|have| have == *want)
    });
    if !same {
        let tmp = dir.join(format!("new-{}", crate::fsutil::random_suffix()));
        for (f, data) in &files {
            let p = tmp.join(f);
            std::fs::create_dir_all(p.parent().unwrap_or(&tmp))?;
            // Written, not copied: the download mark of Claude Deck must not come along.
            std::fs::write(&p, data)?;
        }
        std::fs::set_permissions(tmp.join(PROGRAM), std::fs::Permissions::from_mode(0o700))?;
        match std::fs::symlink_metadata(&to) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&to)?,
            Ok(_) => std::fs::remove_file(&to)?,
            Err(_) => {}
        }
        std::fs::rename(&tmp, &to)?;
    }
    Ok(to.join(PROGRAM))
}

/// The signed original inside this app (Contents/Helpers), never one from PATH.
fn helper() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.canonicalize().ok()?;
    let contents = p.parent()?.parent()?;
    Some(contents.join("Helpers").join(APP)).filter(|p| p.join(PROGRAM).is_file())
}

/// Apple's on-device engine needs macOS 26.
fn macos_major() -> u32 {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    let name = c"kern.osproductversion";
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return 0;
    }
    let s = String::from_utf8_lossy(&buf[..len.min(buf.len())]);
    s.split('.')
        .next()
        .and_then(|m| m.parse().ok())
        .unwrap_or(0)
}

#[tauri::command]
pub fn voice_supported() -> bool {
    macos_major() >= 26 && helper().is_some()
}

/// Start listening; `project` (an open one) provides the names to recognize.
#[tauri::command]
pub async fn voice_start(
    app: tauri::AppHandle,
    project: String,
    run: u64,
    events: Channel<Value>,
) -> Result<(), String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<crate::AppState>();
        let root = crate::allowed_project(&state, &project)?;
        let exe = install(&app)?;
        let names = Arc::new(RwLock::new(Glossary::default()));
        let filled = names.clone();
        std::thread::spawn(move || {
            let g = Glossary::scan(&root);
            *filled.write().unwrap() = g;
        });
        app.state::<Voice>()
            .start(run, &exe, "listen", None, Some(names), events)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Download Apple's language file (only after the user clicked Download).
#[tauri::command]
pub async fn voice_install(
    app: tauri::AppHandle,
    run: u64,
    events: Channel<Value>,
) -> Result<(), String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let exe = install(&app)?;
        app.state::<Voice>()
            .start(run, &exe, "install", None, None, events)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The names the helper may expect, as its first line of input: short, and free of control characters.
fn names_line(text: &str, projects: &[String], chats: &[String]) -> String {
    let clean = |s: &String| -> String {
        let t: String = s
            .chars()
            .map(|c| if c.is_control() || c == '_' { ' ' } else { c })
            .take(60)
            .collect();
        t.trim().to_string()
    };
    let list = |l: &[String]| -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let mut room = 5000usize;
        for n in l.iter().map(clean).filter(|n| !n.is_empty()).take(40) {
            let Some(left) = room.checked_sub(n.len() + 4) else {
                break;
            };
            room = left;
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    };
    let text: String = text.chars().filter(|c| !c.is_control()).take(300).collect();
    let v = json!({ "text": text, "projects": list(projects), "chats": list(chats) });
    format!("{v}\n")
}

/// Listen for one short command for Deck itself. It stops by itself.
#[tauri::command]
pub async fn voice_command(
    app: tauri::AppHandle,
    run: u64,
    projects: Vec<String>,
    chats: Vec<String>,
    events: Channel<Value>,
) -> Result<(), String> {
    ask(
        app,
        run,
        "command",
        names_line("", &projects, &chats),
        events,
    )
    .await
}

/// Ask Apple's on-device model which command a sentence means. It only answers; the page
/// shows the answer and waits for Enter.
#[tauri::command]
pub async fn voice_understand(
    app: tauri::AppHandle,
    run: u64,
    text: String,
    projects: Vec<String>,
    chats: Vec<String>,
    events: Channel<Value>,
) -> Result<(), String> {
    ask(
        app,
        run,
        "understand",
        names_line(&text, &projects, &chats),
        events,
    )
    .await
}

async fn ask(
    app: tauri::AppHandle,
    run: u64,
    mode: &'static str,
    line: String,
    events: Channel<Value>,
) -> Result<(), String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let exe = install(&app)?;
        app.state::<Voice>()
            .start(run, &exe, mode, Some(line), None, events)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Finish: the helper answers with "done" and the whole text.
#[tauri::command]
pub fn voice_stop(voice: tauri::State<Voice>) {
    voice.stop();
}

#[tauri::command]
pub fn voice_cancel(voice: tauri::State<Voice>, run: u64) {
    voice.cancel(run);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &str) -> (Vec<Value>, bool) {
        let got = Mutex::new(vec![]);
        let ok = pump(input.as_bytes(), Some(&RwLock::default()), |v| {
            got.lock().unwrap().push(v);
            true
        });
        (got.into_inner().unwrap(), ok)
    }

    #[test]
    fn passes_known_events_only() {
        let (got, ok) = run(concat!(
            "{\"type\":\"ready\",\"extra\":\"x\"}\n",
            "not json\n{\"type\":\"evil\"}\n",
            "{\"type\":\"level\",\"v\":7}\n",
            "{\"type\":\"text\",\"final\":\"Run NPM\",\"partial\":\" test\\u001b[31m\"}\n",
            "{\"type\":\"done\",\"text\":\"Use GIT.\",\"reason\":\"stop\"}\n",
            "{\"type\":\"level\",\"v\":0}\n",
        ));
        assert!(ok);
        assert_eq!(
            got,
            [
                json!({ "type": "ready" }),
                json!({ "type": "level", "v": 1.0 }),
                json!({ "type": "text", "final": "Run npm", "partial": " test [31m" }),
                json!({ "type": "done", "text": "Use git.", "guesses": [], "reason": "stop" }),
            ]
        );
    }

    #[test]
    fn commands_stay_as_they_were_heard() {
        let line = br#"{"type":"done","text":"Open GIT","guesses":["open GIT","x\u0007y",3],"reason":"pause"}"#;
        assert_eq!(
            event(line, None).unwrap(),
            json!({ "type": "done", "text": "Open GIT", "guesses": ["open GIT", "xy"], "reason": "pause" })
        );
        let line = br#"{"type":"command","action":"openChat; rm","value":"Login\npage"}"#;
        assert_eq!(
            event(line, None).unwrap(),
            json!({ "type": "command", "action": "openChatrm", "value": "Login page" })
        );
    }

    #[test]
    fn the_names_always_fit_in_the_pipe() {
        let many: Vec<String> = (0..500)
            .map(|i| format!("{i}\n\"\\{}", "ü\"".repeat(90)))
            .collect();
        let l = names_line(&"\"".repeat(9000), &many, &many);
        assert!(
            l.len() < 60_000 && l.matches('\n').count() == 1 && l.ends_with('\n'),
            "{}",
            l.len()
        );
        let v: Value =
            serde_json::from_str(&names_line("", &["vr_ui_team".into(), " ".into()], &[])).unwrap();
        assert_eq!(v["projects"], json!(["vr ui team"]));
    }

    #[test]
    fn a_crash_or_endless_line_is_an_error() {
        assert!(!run("{\"type\":\"ready\"}\n").1);
        assert!(!run(&"x".repeat(MAX_LINE as usize + 10)).1);
    }

    #[test]
    fn the_copy_is_repaired_when_it_was_changed() {
        let d = tempfile::tempdir().unwrap();
        let from = d.path().join(APP);
        for f in FILES {
            std::fs::create_dir_all(from.join(f).parent().unwrap()).unwrap();
            std::fs::write(from.join(f), f).unwrap();
        }
        let dir = d.path().join("voice");
        let exe = copy_app(&from, &dir).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), PROGRAM);
        std::fs::write(&exe, "something else").unwrap();
        std::fs::write(dir.join(APP).join("Contents/extra"), "x").unwrap();
        assert_eq!(copy_app(&from, &dir).unwrap(), exe);
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), PROGRAM);
        assert!(!dir.join(APP).join("Contents/extra").exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn a_cancelled_run_never_starts() {
        let v = Voice::default();
        v.cancel(5);
        v.cancel(3);
        assert_eq!(v.0.lock().unwrap().cancelled, 5);
    }

    #[test]
    fn knows_the_macos_version() {
        assert!(macos_major() >= 11);
    }
}
