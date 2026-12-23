//! Recent projects + small persisted app preferences (app data dir JSON).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT: usize = 20;
const MAX_CHAT_NAMES: usize = 2000;
const MAX_DISMISSED: usize = 2000;
const MAX_OPEN_CHATS: usize = 50;
const MAX_QUEUE: usize = 20;
const MAX_TASK: usize = 4000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecentProject {
    pub path: String,
    pub name: String,
    pub last_opened: u64,
}

/// A chat that was open, to reopen it after a restart.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenChat {
    pub project: String,
    pub session_id: String,
    pub name: String,
    /// The selected chat of its project.
    pub active: bool,
    /// Tasks lined up for this chat.
    pub queue: Vec<String>,
    /// Only continue the queue when the proof check passes.
    pub gate: bool,
    /// It was running when Deck restarted for an update: start it again by itself.
    pub resume: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Store {
    pub recent: Vec<RecentProject>,
    /// session id -> user-chosen chat name (used for history titles).
    pub chat_names: HashMap<String, String>,
    pub hooks_prompt_dismissed: bool,
    pub open_chats: Vec<OpenChat>,
    /// "Not mentioned" items the user has dealt with and new features they
    /// checked, oldest first.
    pub dismissed: Vec<String>,
}

pub struct Projects {
    file: PathBuf,
    store: Mutex<Store>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn display_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string())
}

impl Projects {
    pub fn load(dir: &Path) -> Self {
        let file = dir.join("state.json");
        let store = match std::fs::read(&file) {
            Ok(b) => match serde_json::from_slice::<Store>(&b) {
                Ok(s) => s,
                Err(_) => {
                    // Keep the unreadable file for inspection instead of silently losing it.
                    let aside = dir.join(format!("state.json.corrupt-{}", now_ms()));
                    let _ = std::fs::rename(&file, aside);
                    Store::default()
                }
            },
            Err(_) => Store::default(),
        };
        Projects {
            file,
            store: Mutex::new(store),
        }
    }

    fn save(&self, store: &Store) {
        if let Some(dir) = self.file.parent() {
            let _ = crate::fsutil::ensure_private_dir(dir);
        }
        let Ok(bytes) = serde_json::to_vec_pretty(store) else {
            return;
        };
        if let Err(e) = crate::fsutil::atomic_write(&self.file, &bytes, 0o600, || Ok(())) {
            eprintln!("claude-deck: saving state failed: {e}");
        }
    }

    pub fn recent(&self) -> Vec<RecentProject> {
        self.store.lock().unwrap().recent.clone()
    }

    pub fn touch(&self, path: &str) -> Vec<RecentProject> {
        let mut s = self.store.lock().unwrap();
        s.recent.retain(|p| p.path != path);
        s.recent.insert(
            0,
            RecentProject {
                path: path.to_string(),
                name: display_name(path),
                last_opened: now_ms(),
            },
        );
        s.recent.truncate(MAX_RECENT);
        self.save(&s);
        s.recent.clone()
    }

    pub fn remove(&self, path: &str) -> Vec<RecentProject> {
        let mut s = self.store.lock().unwrap();
        s.recent.retain(|p| p.path != path);
        self.save(&s);
        s.recent.clone()
    }

    pub fn chat_names(&self) -> HashMap<String, String> {
        self.store.lock().unwrap().chat_names.clone()
    }

    pub fn set_chat_name(&self, session_id: &str, name: &str) {
        let mut s = self.store.lock().unwrap();
        if name.trim().is_empty() {
            s.chat_names.remove(session_id);
        } else {
            if s.chat_names.len() >= MAX_CHAT_NAMES {
                s.chat_names.clear(); // crude bound; names are a convenience only
            }
            s.chat_names
                .insert(session_id.to_string(), name.trim().to_string());
        }
        self.save(&s);
    }

    pub fn dismissed(&self) -> Vec<String> {
        self.store.lock().unwrap().dismissed.clone()
    }

    pub fn dismiss(&self, ids: Vec<String>) {
        let mut s = self.store.lock().unwrap();
        for id in ids {
            if id.len() <= 200 && !s.dismissed.contains(&id) {
                s.dismissed.push(id);
            }
        }
        let extra = s.dismissed.len().saturating_sub(MAX_DISMISSED);
        s.dismissed.drain(..extra);
        self.save(&s);
    }

    pub fn open_chats(&self) -> Vec<OpenChat> {
        self.store.lock().unwrap().open_chats.clone()
    }

    /// Remember the open chats of known projects (bounded, valid ids only).
    pub fn set_open_chats(&self, mut chats: Vec<OpenChat>) {
        let mut s = self.store.lock().unwrap();
        chats.retain(|c| {
            crate::validate::is_uuid(&c.session_id) && s.recent.iter().any(|p| p.path == c.project)
        });
        chats.truncate(MAX_OPEN_CHATS);
        for c in &mut chats {
            c.name = c.name.chars().take(200).collect();
            c.queue.truncate(MAX_QUEUE);
            for t in &mut c.queue {
                *t = t.chars().take(MAX_TASK).collect();
            }
        }
        if s.open_chats != chats {
            s.open_chats = chats;
            self.save(&s);
        }
    }

    pub fn hooks_prompt_dismissed(&self) -> bool {
        self.store.lock().unwrap().hooks_prompt_dismissed
    }

    pub fn set_hooks_prompt_dismissed(&self, v: bool) {
        let mut s = self.store.lock().unwrap();
        s.hooks_prompt_dismissed = v;
        self.save(&s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_projects_persist_dedupe_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let p = Projects::load(dir.path());
        p.touch("/a/one");
        p.touch("/b/two");
        let list = p.touch("/a/one");
        assert_eq!(
            list.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        p.set_chat_name("sid", "My chat");
        let p2 = Projects::load(dir.path());
        assert_eq!(p2.recent().len(), 2);
        assert_eq!(
            p2.chat_names().get("sid").map(String::as_str),
            Some("My chat")
        );
        assert_eq!(p2.remove("/b/two").len(), 1);
    }

    #[test]
    fn corrupt_state_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("state.json"), b"{ not json").unwrap();
        let p = Projects::load(dir.path());
        assert!(p.recent().is_empty());
        let aside: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("state.json.corrupt-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read(aside[0].path()).unwrap(), b"{ not json");
        p.touch("/x");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join("state.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn open_chats_are_validated_and_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let p = Projects::load(dir.path());
        p.touch("/p/a");
        let chat = |project: &str, id: &str| OpenChat {
            project: project.into(),
            session_id: id.into(),
            name: "x".into(),
            queue: vec!["t".repeat(MAX_TASK + 5); MAX_QUEUE + 3],
            ..Default::default()
        };
        let id = "123e4567-e89b-12d3-a456-426614174000";
        p.set_open_chats(vec![
            chat("/p/a", id),
            chat("/p/a", "--bad"),
            chat("/p/other", id),
        ]);
        let got = Projects::load(dir.path()).open_chats();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].session_id, id);
        assert_eq!(got[0].queue.len(), MAX_QUEUE);
        assert_eq!(got[0].queue[0].len(), MAX_TASK);
    }
}
