//! Opt-in installation of Claude Code hooks that power the status icons.
//!
//! `enable` installs `~/.claude-deck/bin/claude-deck-hook` and MERGES one hook
//! entry per event into `~/.claude/settings.json`; `disable` removes exactly the
//! entries it wrote. Writes to settings.json are careful:
//!  * aborts without writing if the file is not valid JSON;
//!  * a one-time backup (`settings.json.bak-claude-deck`, 0600, never overwritten);
//!  * atomic replace via a uniquely named temp file with the original file mode;
//!  * a symlinked settings.json is updated at its target (the link is kept);
//!  * optimistic concurrency: if the file changed while we worked, retry once;
//!  * numbers are preserved verbatim (serde_json `arbitrary_precision`).

use crate::fsutil;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const HOOK_SCRIPT: &str = include_str!("../resources/claude-deck-hook.sh");
const BACKUP_SUFFIX: &str = "bak-claude-deck";

/// (event, matcher, state argument)
pub const EVENTS: &[(&str, Option<&str>, &str)] = &[
    ("SessionStart", None, "idle"),
    ("UserPromptSubmit", None, "running"),
    ("PostToolUse", Some("*"), "running"),
    ("Notification", None, "notification"),
    ("Stop", None, "done"),
    ("SessionEnd", None, "clear"),
    ("PermissionRequest", None, "permission"),
];

/// Permission requests wait for the user's decision in the app.
fn timeout_for(state: &str) -> u32 {
    if state == "permission" {
        3600
    } else {
        5
    }
}

pub fn settings_path(home: &Path) -> PathBuf {
    home.join(".claude").join("settings.json")
}

pub fn deck_dir(home: &Path) -> PathBuf {
    home.join(".claude-deck")
}

pub fn script_path(home: &Path) -> PathBuf {
    deck_dir(home).join("bin").join("claude-deck-hook")
}

fn command_for(state: &str) -> String {
    format!("\"$HOME/.claude-deck/bin/claude-deck-hook\" {state}")
}

/// `--settings` for a Deck chat: Deck's status line reports the model, effort
/// and usage limits to Deck, then runs the user's own status line command (from
/// ~/.claude/settings.json), so the terminal looks the same. Returns the JSON and
/// the user's command. None when the helper isn't installed (no hooks).
pub fn statusline_settings(home: &Path) -> Option<(String, Option<String>)> {
    let p = script_path(home);
    if std::fs::read_to_string(&p).ok().as_deref() != Some(HOOK_SCRIPT) {
        return None;
    }
    let user = load(home)
        .ok()
        .and_then(|l| l.value.get("statusLine").cloned());
    let mut line = serde_json::Map::new();
    line.insert("type".into(), "command".into());
    line.insert("command".into(), command_for("statusline").into());
    let mut user_cmd = None;
    if let Some(u) = user.as_ref().and_then(Value::as_object) {
        if u.get("type").and_then(Value::as_str) == Some("command") {
            user_cmd = u
                .get("command")
                .and_then(Value::as_str)
                .filter(|c| !c.trim().is_empty())
                .map(str::to_string);
        }
        for k in ["padding", "refreshInterval"] {
            if let Some(v) = u.get(k).filter(|v| v.is_number()) {
                line.insert(k.into(), v.clone());
            }
        }
    }
    let json = serde_json::json!({ "statusLine": line }).to_string();
    Some((json, user_cmd))
}

/// Exactly the commands this app writes (disable removes only these).
fn is_our_command(cmd: &str) -> bool {
    EVENTS.iter().any(|(_, _, st)| cmd == command_for(st))
}

fn group_for(matcher: Option<&str>, state: &str) -> Value {
    let mut g = Map::new();
    if let Some(m) = matcher {
        g.insert("matcher".into(), json!(m));
    }
    g.insert(
        "hooks".into(),
        json!([{ "type": "command", "command": command_for(state), "timeout": timeout_for(state) }]),
    );
    Value::Object(g)
}

/// The exact JSON that `enable` merges into settings.json.
pub fn snippet() -> Value {
    let mut hooks = Map::new();
    for (ev, m, st) in EVENTS {
        hooks.insert((*ev).into(), json!([group_for(*m, st)]));
    }
    json!({ "hooks": hooks })
}

fn hook_is_ours(h: &Value) -> bool {
    h.get("command")
        .and_then(Value::as_str)
        .is_some_and(is_our_command)
}

fn group_has_ours(g: &Value) -> bool {
    g.get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|hs| hs.iter().any(hook_is_ours))
}

fn event_has_ours(hooks: &Map<String, Value>, ev: &str) -> bool {
    hooks
        .get(ev)
        .and_then(Value::as_array)
        .is_some_and(|gs| gs.iter().any(group_has_ours))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksStatus {
    pub enabled: bool,
    pub partial: bool,
    pub script_installed: bool,
    pub settings_path: String,
    pub snippet: String,
    pub error: Option<String>,
}

/// What we read, so we can detect concurrent modification before replacing.
#[derive(Debug, Clone, PartialEq)]
struct Fingerprint {
    mtime_ns: i128,
    size: u64,
    hash: u64,
}

struct Loaded {
    /// The real file to replace (symlinks resolved).
    target: PathBuf,
    raw: Option<String>,
    value: Value,
    mode: u32,
    fp: Option<Fingerprint>,
}

fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let md = std::fs::metadata(path).ok()?;
    let bytes = std::fs::read(path).ok()?;
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    Some(Fingerprint {
        mtime_ns: md.mtime() as i128 * 1_000_000_000 + md.mtime_nsec() as i128,
        size: md.len(),
        hash: h.finish(),
    })
}

fn load(home: &Path) -> Result<Loaded, String> {
    let p = settings_path(home);
    let target = match std::fs::canonicalize(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(&p).is_ok() {
                return Err(format!(
                    "{} is a dangling symlink; nothing was changed",
                    p.display()
                ));
            }
            return Ok(Loaded {
                target: p,
                raw: None,
                value: json!({}),
                mode: 0o600,
                fp: None,
            });
        }
        Err(e) => return Err(format!("cannot read {}: {e}", p.display())),
    };
    let fp = fingerprint(&target);
    let raw = std::fs::read_to_string(&target)
        .map_err(|e| format!("cannot read {}: {e}", p.display()))?;
    let mode = std::fs::metadata(&target)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0o600);
    let value = if raw.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str::<Value>(&raw).map_err(|e| {
            format!(
                "{} is not valid JSON ({e}); nothing was changed",
                p.display()
            )
        })?
    };
    Ok(Loaded {
        target,
        raw: Some(raw),
        value,
        mode,
        fp,
    })
}

pub fn status(home: &Path) -> HooksStatus {
    let snippet = serde_json::to_string_pretty(&snippet()).unwrap_or_default();
    let mut st = HooksStatus {
        enabled: false,
        partial: false,
        script_installed: script_path(home).is_file(),
        settings_path: settings_path(home).display().to_string(),
        snippet,
        error: None,
    };
    match load(home) {
        Ok(l) => {
            if let Some(h) = l.value.get("hooks").and_then(Value::as_object) {
                let n = EVENTS
                    .iter()
                    .filter(|(ev, _, _)| event_has_ours(h, ev))
                    .count();
                st.enabled = n == EVENTS.len();
                st.partial = n > 0 && n < EVENTS.len();
            }
        }
        Err(e) => st.error = Some(e),
    }
    st
}

/// Install/refresh the helper script in a private, user-owned directory.
pub fn install_script(home: &Path) -> Result<(), String> {
    let p = script_path(home);
    let dir = p.parent().unwrap();
    fsutil::ensure_private_dir(&deck_dir(home)).map_err(|e| e.to_string())?;
    fsutil::ensure_private_dir(dir).map_err(|e| e.to_string())?;
    if let Ok(md) = std::fs::symlink_metadata(&p) {
        if md.file_type().is_symlink() {
            return Err(format!(
                "{} is a symlink; refusing to write it",
                p.display()
            ));
        }
        if std::fs::read_to_string(&p).ok().as_deref() == Some(HOOK_SCRIPT)
            && md.permissions().mode() & 0o777 == 0o700
        {
            return Ok(());
        }
    }
    fsutil::atomic_write(&p, HOOK_SCRIPT.as_bytes(), 0o700, || Ok(()))
}

/// Apply `change` to settings.json. `change` returns false when nothing needs
/// to be written. Retries once if the file is modified concurrently.
fn modify(
    home: &Path,
    change: impl Fn(&mut Value) -> Result<bool, String>,
) -> Result<bool, String> {
    for attempt in 0..2 {
        let mut l = load(home)?;
        if !change(&mut l.value)? {
            return Ok(false);
        }
        let mut out = serde_json::to_string_pretty(&l.value).map_err(|e| e.to_string())?;
        out.push('\n');
        serde_json::from_str::<Value>(&out).map_err(|e| e.to_string())?;
        if let Some(raw) = &l.raw {
            // One-time backup of the user's original file; never overwritten.
            let bak = settings_path(home).with_extension(format!("json.{BACKUP_SUFFIX}"));
            fsutil::create_new_private(&bak, raw.as_bytes())
                .map_err(|e| format!("backup failed ({e}); nothing was changed"))?;
        } else if let Some(dir) = l.target.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let expected = l.fp.clone();
        let target = l.target.clone();
        let res = fsutil::atomic_write(&l.target, out.as_bytes(), l.mode, || {
            let now = if expected.is_some() {
                fingerprint(&target)
            } else {
                None
            };
            let appeared = expected.is_none() && target.exists();
            if now != expected || appeared {
                Err("CONFLICT".into())
            } else {
                Ok(())
            }
        });
        match res {
            Ok(()) => return Ok(true),
            Err(e) if e == "CONFLICT" && attempt == 0 => continue,
            Err(e) if e == "CONFLICT" => return Err(
                "settings.json is being changed by another program; nothing was changed, try again"
                    .into(),
            ),
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Install the helper and merge our hook entries. Returns true if settings changed.
pub fn enable(home: &Path) -> Result<bool, String> {
    // Validate settings.json before touching anything else.
    load(home)?;
    install_script(home)?;
    modify(home, |root| {
        let obj = root
            .as_object_mut()
            .ok_or("settings.json is not a JSON object; nothing was changed")?;
        let hooks = obj.entry("hooks").or_insert_with(|| json!({}));
        let hooks = hooks
            .as_object_mut()
            .ok_or("\"hooks\" in settings.json is not an object; nothing was changed")?;
        let mut changed = false;
        for (ev, m, st) in EVENTS {
            if event_has_ours(hooks, ev) {
                continue;
            }
            let arr = hooks.entry(*ev).or_insert_with(|| json!([]));
            let arr = arr
                .as_array_mut()
                .ok_or_else(|| format!("hooks.{ev} is not an array; nothing was changed"))?;
            arr.push(group_for(*m, st));
            changed = true;
        }
        Ok(changed)
    })
}

/// Remove exactly the entries this app wrote. Returns true if settings changed.
pub fn disable(home: &Path) -> Result<bool, String> {
    modify(home, |root| {
        let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
            return Ok(false);
        };
        let mut changed = false;
        let mut emptied = Vec::new();
        for (ev, groups) in hooks.iter_mut() {
            let Some(groups) = groups.as_array_mut() else {
                continue;
            };
            if !groups.iter().any(group_has_ours) {
                continue;
            }
            changed = true;
            groups.retain_mut(|g| {
                if !group_has_ours(g) {
                    return true;
                }
                let hs = g.get_mut("hooks").and_then(Value::as_array_mut).unwrap();
                hs.retain(|h| !hook_is_ours(h));
                !hs.is_empty()
            });
            if groups.is_empty() {
                emptied.push(ev.clone());
            }
        }
        for ev in emptied {
            hooks.shift_remove(&ev);
        }
        if changed && hooks.is_empty() {
            root.as_object_mut().unwrap().shift_remove("hooks");
        }
        Ok(changed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn home_with(settings: &str) -> tempfile::TempDir {
        let h = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(h.path().join(".claude")).unwrap();
        std::fs::write(settings_path(h.path()), settings).unwrap();
        h
    }

    const EXISTING: &str = r#"{
  "model": "opus",
  "hooks": {
    "Stop": [ { "hooks": [ { "type": "command", "command": "other-tool done" } ] } ],
    "PreToolUse": [ { "matcher": "Bash", "hooks": [ { "type": "command", "command": "guard" } ] } ]
  },
  "zeta": 1
}"#;

    #[test]
    fn enable_merges_idempotently_and_preserves_existing() {
        let h = home_with(EXISTING);
        assert!(!status(h.path()).enabled);
        assert!(enable(h.path()).unwrap());
        let bak = std::fs::read_to_string(h.path().join(".claude/settings.json.bak-claude-deck"))
            .unwrap();
        assert_eq!(bak, EXISTING);
        let after1 = std::fs::read_to_string(settings_path(h.path())).unwrap();
        assert!(!enable(h.path()).unwrap(), "second enable is a no-op");
        assert_eq!(
            after1,
            std::fs::read_to_string(settings_path(h.path())).unwrap()
        );

        let v: Value = serde_json::from_str(&after1).unwrap();
        let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, vec!["model", "hooks", "zeta"], "top-level order kept");
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(
            stop[0]["hooks"][0]["command"], "other-tool done",
            "existing entry first"
        );
        assert!(stop[1]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains("claude-deck-hook"));
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "Bash");
        assert_eq!(v["hooks"]["PostToolUse"][0]["matcher"], "*");
        let st = status(h.path());
        assert!(st.enabled && !st.partial && st.script_installed);
        let mode = std::fs::metadata(script_path(h.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn disable_removes_only_ours() {
        let h = home_with(EXISTING);
        enable(h.path()).unwrap();
        assert!(disable(h.path()).unwrap());
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(settings_path(h.path())).unwrap())
                .unwrap();
        let orig: Value = serde_json::from_str(EXISTING).unwrap();
        assert_eq!(v, orig);
        assert!(!status(h.path()).enabled);
    }

    #[test]
    fn invalid_json_aborts_without_writing() {
        let bad = "{ \"hooks\": { oops ";
        let h = home_with(bad);
        assert!(enable(h.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(settings_path(h.path())).unwrap(),
            bad
        );
        assert!(!h
            .path()
            .join(".claude/settings.json.bak-claude-deck")
            .exists());
        assert!(status(h.path()).error.is_some());
        let h2 = home_with(r#"{"hooks": []}"#);
        assert!(enable(h2.path()).is_err());
    }

    #[test]
    fn enable_without_settings_file_creates_it() {
        let h = tempfile::tempdir().unwrap();
        assert!(enable(h.path()).unwrap());
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(settings_path(h.path())).unwrap())
                .unwrap();
        assert_eq!(v, snippet());
    }

    #[test]
    fn preserves_mode_numbers_and_symlink_and_keeps_first_backup() {
        let h = tempfile::tempdir().unwrap();
        let real_dir = h.path().join("dotfiles");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::create_dir_all(h.path().join(".claude")).unwrap();
        let real = real_dir.join("claude-settings.json");
        let original = r#"{"big": 12345678901234567890, "f": 1.10, "hooks": {}}"#;
        std::fs::write(&real, original).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, settings_path(h.path())).unwrap();

        assert!(enable(h.path()).unwrap());
        let link_md = std::fs::symlink_metadata(settings_path(h.path())).unwrap();
        assert!(link_md.file_type().is_symlink(), "symlink kept");
        let out = std::fs::read_to_string(&real).unwrap();
        assert!(
            out.contains("12345678901234567890"),
            "big int preserved: {out}"
        );
        assert!(out.contains("1.10"), "decimal text preserved: {out}");
        assert_eq!(
            std::fs::metadata(&real).unwrap().mode() & 0o777,
            0o600,
            "mode preserved"
        );
        let bak = h.path().join(".claude/settings.json.bak-claude-deck");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), original);
        assert_eq!(std::fs::metadata(&bak).unwrap().mode() & 0o777, 0o600);

        // A later change never overwrites the first backup.
        assert!(disable(h.path()).unwrap());
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), original);
        // No temp files left behind.
        let leftovers: Vec<_> = std::fs::read_dir(&real_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn disable_only_removes_exact_commands() {
        let user_cmd = "/opt/my-claude-deck-hook-wrapper running";
        let h = home_with(&format!(
            r#"{{"hooks":{{"Stop":[{{"hooks":[{{"type":"command","command":"{user_cmd}"}}]}}]}}}}"#
        ));
        enable(h.path()).unwrap();
        disable(h.path()).unwrap();
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(settings_path(h.path())).unwrap())
                .unwrap();
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], user_cmd);
        assert_eq!(v["hooks"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn concurrent_modification_retries_then_aborts() {
        let h = home_with(r#"{"a": 1}"#);
        let p = settings_path(h.path());
        // Changes the file during the first attempt only: second attempt succeeds.
        let calls = std::cell::Cell::new(0);
        let r = modify(h.path(), |v| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                std::fs::write(&p, r#"{"a": 2}"#).unwrap();
            }
            v.as_object_mut().unwrap().insert("x".into(), json!(true));
            Ok(true)
        });
        assert!(r.unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["a"], json!(2), "re-read the concurrent change");
        assert_eq!(v["x"], json!(true));
        // Changes it on every attempt: aborts, the other writer's content stays.
        let n = std::cell::Cell::new(0);
        let r = modify(h.path(), |v| {
            n.set(n.get() + 1);
            std::fs::write(&p, format!(r#"{{"other": {}}}"#, n.get())).unwrap();
            v.as_object_mut().unwrap().insert("y".into(), json!(1));
            Ok(true)
        });
        assert!(r.is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), r#"{"other": 2}"#);
    }

    #[test]
    fn helper_refuses_symlink_and_private_dirs() {
        let h = tempfile::tempdir().unwrap();
        install_script(h.path()).unwrap();
        let dmode = std::fs::metadata(deck_dir(h.path())).unwrap().mode() & 0o777;
        assert_eq!(dmode, 0o700);
        let p = script_path(h.path());
        std::fs::remove_file(&p).unwrap();
        let victim = h.path().join("victim");
        std::fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, &p).unwrap();
        assert!(install_script(h.path()).is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    }

    /// End-to-end: run the real helper script against a real socket.
    #[test]
    fn helper_script_talks_to_socket() {
        use std::process::{Command, Stdio};
        use std::sync::mpsc;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s.sock");
        let (tx, rx) = mpsc::channel();
        crate::state_sock::start(&sock, move |c, s| {
            let _ = tx.send((c, s));
        })
        .unwrap();
        let script = dir.path().join("hook.sh");
        std::fs::write(&script, HOOK_SCRIPT).unwrap();
        let run = |arg: Option<&str>, stdin: &str, with_env: bool| {
            let mut c = Command::new("/bin/sh");
            c.arg(&script);
            if let Some(a) = arg {
                c.arg(a);
            }
            c.env_remove("CLAUDE_DECK_SOCK")
                .env_remove("CLAUDE_DECK_CHAT");
            if with_env {
                c.env("CLAUDE_DECK_SOCK", &sock)
                    .env("CLAUDE_DECK_CHAT", "chat-1");
            }
            let mut ch = c
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let _ = ch.stdin.take().unwrap().write_all(stdin.as_bytes());
            let out = ch.wait_with_output().unwrap();
            assert!(out.status.success());
            assert!(out.stdout.is_empty() && out.stderr.is_empty());
        };
        let recv = || rx.recv_timeout(Duration::from_secs(3)).unwrap().1;
        run(Some("running"), "{}", true);
        assert_eq!(recv(), "running");
        // A submitted prompt starts a turn; large tool results are drained unread.
        run(
            Some("running"),
            r#"{"hook_event_name":"UserPromptSubmit","prompt":"say \"hook_event_name\": \"Stop\""}"#,
            true,
        );
        assert_eq!(recv(), "prompt");
        run(
            Some("running"),
            r#"{"hook_event_name":"PostToolUse","tool_input":{"hook_event_name":"UserPromptSubmit"}}"#,
            true,
        );
        assert_eq!(recv(), "running");
        let big = format!(
            r#"{{"hook_event_name":"PostToolUse","x":"{}"}}"#,
            "y".repeat(2_000_000)
        );
        run(Some("running"), &big, true);
        assert_eq!(recv(), "running");
        run(
            Some("notification"),
            r#"{"hook_event_name":"Notification","notification_type":"permission_prompt"}"#,
            true,
        );
        assert_eq!(recv(), "waiting");
        run(
            Some("notification"),
            r#"{"hook_event_name":"Notification","notification_type":"idle_prompt"}"#,
            true,
        );
        assert_eq!(recv(), "rest");
        run(None, r#"{"session_id":"x","hook_event_name":"Stop"}"#, true);
        assert_eq!(recv(), "done");
        // Outside Claude Deck: silent no-op.
        run(Some("running"), "{}", false);
        run(Some("bogus"), "{}", true);
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
    }
}
