//! Recent projects + small persisted app preferences (app data dir JSON).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT: usize = 20;
const MAX_CHAT_NAMES: usize = 2000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecentProject {
    pub path: String,
    pub name: String,
    pub last_opened: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Store {
    pub recent: Vec<RecentProject>,
    /// session id -> user-chosen chat name (used for history titles).
    pub chat_names: HashMap<String, String>,
    pub hooks_prompt_dismissed: bool,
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
        let store = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Store>(&b).ok())
            .unwrap_or_default();
        Projects {
            file,
            store: Mutex::new(store),
        }
    }

    fn save(&self, store: &Store) {
        if let Some(dir) = self.file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(bytes) = serde_json::to_vec_pretty(store) else {
            return;
        };
        let tmp = self.file.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &self.file);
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
}
