//! Opt-in installation of Claude Code hooks that power the status icons.
//!
//! `enable` installs `~/.claude-deck/bin/claude-deck-hook` and MERGES one hook
//! entry per event into `~/.claude/settings.json` (backup first, idempotent,
//! never removes or reorders existing entries, aborts on invalid JSON).
//! `disable` removes only entries whose command references `claude-deck-hook`.

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const HOOK_SCRIPT: &str = include_str!("../resources/claude-deck-hook.sh");
const MARKER: &str = "claude-deck-hook";
const BACKUP_SUFFIX: &str = "bak-claude-deck";

/// (event, matcher, state argument)
pub const EVENTS: &[(&str, Option<&str>, &str)] = &[
    ("SessionStart", None, "idle"),
    ("UserPromptSubmit", None, "running"),
    ("PostToolUse", Some("*"), "running"),
    ("Notification", None, "notification"),
    ("Stop", None, "done"),
    ("SessionEnd", None, "clear"),
];

pub fn settings_path(home: &Path) -> PathBuf {
    home.join(".claude").join("settings.json")
}

pub fn script_path(home: &Path) -> PathBuf {
    home.join(".claude-deck").join("bin").join(MARKER)
}

fn command_for(state: &str) -> String {
    format!("\"$HOME/.claude-deck/bin/{MARKER}\" {state}")
}

fn group_for(matcher: Option<&str>, state: &str) -> Value {
    let mut g = Map::new();
    if let Some(m) = matcher {
        g.insert("matcher".into(), json!(m));
    }
    g.insert(
        "hooks".into(),
        json!([{ "type": "command", "command": command_for(state), "timeout": 5 }]),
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

fn group_has_ours(g: &Value) -> bool {
    g.get("hooks").and_then(Value::as_array).is_some_and(|hs| {
        hs.iter().any(|h| {
            h.get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| c.contains(MARKER))
        })
    })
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

fn read_settings(home: &Path) -> Result<Option<Value>, String> {
    let p = settings_path(home);
    match std::fs::read_to_string(&p) {
        Ok(s) if s.trim().is_empty() => Ok(Some(json!({}))),
        Ok(s) => serde_json::from_str::<Value>(&s).map(Some).map_err(|e| {
            format!(
                "{} is not valid JSON ({e}); nothing was changed",
                p.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", p.display())),
    }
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
    match read_settings(home) {
        Ok(Some(v)) => {
            if let Some(h) = v.get("hooks").and_then(Value::as_object) {
                let n = EVENTS
                    .iter()
                    .filter(|(ev, _, _)| event_has_ours(h, ev))
                    .count();
                st.enabled = n == EVENTS.len();
                st.partial = n > 0 && n < EVENTS.len();
            }
        }
        Ok(None) => {}
        Err(e) => st.error = Some(e),
    }
    st
}

pub fn install_script(home: &Path) -> Result<(), String> {
    let p = script_path(home);
    let dir = p.parent().unwrap();
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    if std::fs::read_to_string(&p).ok().as_deref() != Some(HOOK_SCRIPT) {
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, HOOK_SCRIPT).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn write_settings(home: &Path, v: &Value, had_file: bool) -> Result<(), String> {
    let p = settings_path(home);
    std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
    if had_file {
        let bak = p.with_extension(format!("json.{BACKUP_SUFFIX}"));
        std::fs::copy(&p, &bak).map_err(|e| format!("backup to {} failed: {e}", bak.display()))?;
    }
    let mut out = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    out.push('\n');
    // Validate what we are about to write.
    serde_json::from_str::<Value>(&out).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.claude-deck-tmp");
    std::fs::write(&tmp, out).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("replace {}: {e}", p.display()))?;
    Ok(())
}

/// Install the helper and merge our hook entries. Returns true if settings changed.
pub fn enable(home: &Path) -> Result<bool, String> {
    let existing = read_settings(home)?;
    let had_file = existing.is_some();
    let mut root = existing.unwrap_or_else(|| json!({}));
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
    install_script(home)?;
    if changed {
        write_settings(home, &root, had_file)?;
    }
    Ok(changed)
}

/// Remove only our entries. Returns true if settings changed.
pub fn disable(home: &Path) -> Result<bool, String> {
    let Some(mut root) = read_settings(home)? else {
        return Ok(false);
    };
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
            hs.retain(|h| {
                !h.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains(MARKER))
            });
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
    if !changed {
        return Ok(false);
    }
    write_settings(home, &root, true)?;
    Ok(true)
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
            .contains(MARKER));
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "Bash");
        assert_eq!(v["hooks"]["PostToolUse"][0]["matcher"], "*");
        let st = status(h.path());
        assert!(st.enabled && !st.partial && st.script_installed);
        let mode = std::fs::metadata(script_path(h.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111);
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
        assert_eq!(recv(), "done");
        run(None, r#"{"session_id":"x","hook_event_name":"Stop"}"#, true);
        assert_eq!(recv(), "done");
        // Outside Claude Deck: silent no-op.
        run(Some("running"), "{}", false);
        run(Some("bogus"), "{}", true);
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
    }
}
