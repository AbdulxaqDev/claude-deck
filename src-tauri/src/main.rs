// Prevents an additional console window on Windows in release; harmless on macOS.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod approvals;
mod commands;
mod external;
mod fsutil;
mod history;
mod hooks;
mod insight;
#[cfg(test)]
mod menu_keys;
mod projects;
mod proof;
mod pty;
mod state_sock;
mod sysmon;
mod transcript;
mod unsaid;
mod validate;
mod voice;
mod words;

use history::{HistoryCache, SessionInfo};
use notify::{RecursiveMode, Watcher};
use projects::{Projects, RecentProject};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::menu::{MenuBuilder, MenuItem, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};

const HISTORY_CAP: usize = 30;
const STATUS_TAIL: u64 = 64 * 1024;

/// Open live views. The map lock is only held to look tails up; file IO
/// happens with just the individual tail locked, on the `live-tail` thread.
type LiveViews = Arc<Mutex<HashMap<String, Arc<Mutex<transcript::LiveTail>>>>>;

/// The canonical project path, if `project` is in the recent-projects list.
fn allowed_project(st: &AppState, project: &str) -> Result<PathBuf, String> {
    let recent = st.projects.recent();
    validate::allowed_project(project, recent.iter().map(|p| p.path.as_str()))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExternalSession {
    session_id: String,
    pid: i32,
    /// Process start time (unix seconds); re-checked before "Take over".
    start: u64,
    terminal: String,
    exact: bool,
    title: String,
    mtime_ms: u64,
    status: String,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Claude Code processes of `project` that were not started by this app.
fn external_procs(st: &AppState, canon: &Path) -> Vec<external::ProcInfo> {
    let own: HashSet<i32> = st.pty.pids().into_iter().collect();
    let sock = st.sock_path.display().to_string();
    external::claude_processes()
        .into_iter()
        .filter(|p| p.cwd.as_deref() == Some(canon))
        .filter(|p| !own.contains(&p.pgid) && p.env_var("CLAUDE_DECK_SOCK") != Some(sock.as_str()))
        .collect()
}

#[tauri::command]
async fn external_scan(
    app: AppHandle,
    project: String,
    exclude: Vec<String>,
) -> Vec<ExternalSession> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let Ok(canon) = allowed_project(&st, &project) else {
            return vec![];
        };
        let procs = external_procs(&st, &canon);
        if procs.is_empty() {
            return vec![];
        }
        let exclude: HashSet<String> = exclude.into_iter().collect();
        let dir = history::project_sessions_dir(&st.claude_projects, &project);
        let mut files = Vec::new();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|x| x.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if !validate::is_uuid(&id) || exclude.contains(&id) {
                continue;
            }
            let Some(mtime) = e.metadata().ok().and_then(|m| m.modified().ok()) else {
                continue;
            };
            let secs = mtime
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            files.push(external::SessionFile { id, mtime: secs });
        }
        let now = unix_now();
        let names = st.projects.chat_names();
        external::attribute(&procs, &files, &exclude, now)
            .into_iter()
            .map(|a| {
                let path = dir.join(format!("{}.jsonl", a.session_id));
                let mtime = files
                    .iter()
                    .find(|f| f.id == a.session_id)
                    .map(|f| f.mtime)
                    .unwrap_or(now);
                let lines = transcript::tail_lines(&path, STATUS_TAIL);
                let title = names
                    .get(&a.session_id)
                    .cloned()
                    .or_else(|| st.history.title_for(&path))
                    .unwrap_or_else(|| "Untitled session".into());
                ExternalSession {
                    status: transcript::derive_status(&lines, now.saturating_sub(mtime)).into(),
                    session_id: a.session_id,
                    pid: a.pid,
                    start: procs
                        .iter()
                        .find(|p| p.pid == a.pid)
                        .map(|p| p.start)
                        .unwrap_or(0),
                    terminal: a.terminal,
                    exact: a.exact,
                    title,
                    mtime_ms: mtime * 1000,
                }
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn live_open(
    app: AppHandle,
    view_id: String,
    project: String,
    session_id: String,
    on_update: Channel<transcript::LiveUpdate>,
) -> Result<(), String> {
    validate::require_uuid(&session_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let path = history::project_sessions_dir(&st.claude_projects, &project)
            .join(format!("{session_id}.jsonl"));
        let tail = transcript::LiveTail::open(
            path,
            Box::new(move |u| {
                let _ = on_update.send(u);
            }),
        )
        .map_err(|e| format!("cannot open transcript: {e}"))?;
        st.live
            .lock()
            .unwrap()
            .insert(view_id, Arc::new(Mutex::new(tail)));
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn live_close(st: State<AppState>, view_id: String) {
    st.live.lock().unwrap().remove(&view_id);
}

/// Stop an external Claude Code process (after the user confirmed), so the
/// session can be resumed here. Re-verifies, right before signalling, that the
/// pid is still a claude process of this project with the start time the user saw.
#[tauri::command]
async fn external_terminate(
    app: AppHandle,
    pid: i32,
    start: u64,
    project: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let canon = allowed_project(&st, &project)?;
        let current = external_procs(&st, &canon).into_iter().find(|p| p.pid == pid);
        let any = external::proc_info(pid);
        if !external::takeover_decision(current.as_ref(), any.as_ref(), start)? {
            return Ok(()); // already gone
        }
        if external::terminate(pid, Duration::from_secs(3)) {
            Ok(())
        } else {
            Err(format!(
                "process {pid} did not exit within 3 seconds; close it in its terminal and try again"
            ))
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

struct AppState {
    home: PathBuf,
    claude_projects: PathBuf,
    sock_path: PathBuf,
    sock_ok: bool,
    sock_error: Option<String>,
    perm_sock: Option<PathBuf>,
    approvals: approvals::Approvals,
    pty: Arc<pty::PtyManager>,
    projects: Projects,
    history: HistoryCache,
    /// Encoded dir name of the project whose history the UI shows.
    watched: Arc<Mutex<Option<String>>>,
    /// Open read-only live views, keyed by view id.
    live: LiveViews,
    /// Transcript summaries keyed by path, valid while (size, mtime) match.
    summaries: Mutex<HashMap<PathBuf, (u64, std::time::SystemTime, insight::ChatSummary)>>,
    _watcher: Mutex<Option<notify::RecommendedWatcher>>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ChatStateEvent {
    chat_id: String,
    state: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ChatUsageEvent {
    chat_id: String,
    usage: state_sock::Usage,
}

/// The usage limits Claude Code last saw, from its own cache in ~/.claude.json
/// (undocumented; only a fallback until a chat's status line reports). Only the
/// numbers are read and returned.
#[tauri::command]
async fn usage_cached(st: State<'_, AppState>) -> Result<state_sock::Usage, String> {
    let path = st.home.join(".claude.json");
    tauri::async_runtime::spawn_blocking(move || {
        let f = fsutil::open_file(&path).map_err(|e| e.to_string())?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::Read::take(f, 32 << 20), &mut text)
            .map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let u = v
            .get("cachedUsageUtilization")
            .and_then(|c| c.get("utilization"));
        let limit = |key: &str| {
            let w = u?.get(key)?;
            let used = w
                .get("utilization_precise")
                .or_else(|| w.get("utilization"))?
                .as_f64()?;
            let resets_at = w
                .get("resets_at")
                .and_then(|r| r.as_str())
                .and_then(chrono_secs)
                .unwrap_or(0);
            (used.is_finite() && (0.0..=100.0).contains(&used))
                .then_some(state_sock::Limit { used, resets_at })
        };
        Ok(state_sock::Usage {
            five_hour: limit("five_hour"),
            seven_day: limit("seven_day"),
            effort: None,
            model: None,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// "2026-12-30T14:00:00+00:00" (or with Z, fractions) → Unix seconds.
fn chrono_secs(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[10] != b'T' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    // Offset: Z or ±HH:MM after optional fractions.
    let rest = &s[19..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let off = match rest.as_bytes().first() {
        None | Some(b'Z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let hh = rest.get(1..3)?.parse::<i64>().ok()?;
            let mm = rest.get(4..6)?.parse::<i64>().ok()?;
            let o = hh * 3600 + mm * 60;
            if *sign == b'+' {
                o
            } else {
                -o
            }
        }
        _ => return None,
    };
    // Days from civil (Howard Hinnant).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(days * 86400 + h * 3600 + mi * 60 + se - off).ok()
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PtyExitEvent {
    chat_id: String,
    code: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    home: String,
    version: String,
    status_socket: bool,
    status_socket_error: Option<String>,
    hooks_prompt_dismissed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeCheck {
    found: bool,
    path: Option<String>,
}

#[tauri::command]
fn app_info(st: State<AppState>) -> AppInfo {
    AppInfo {
        home: st.home.display().to_string(),
        version: env!("CARGO_PKG_VERSION").into(),
        status_socket: st.sock_ok,
        status_socket_error: st.sock_error.clone(),
        hooks_prompt_dismissed: st.projects.hooks_prompt_dismissed(),
    }
}

/// True when macOS privacy protection (TCC) blocks Deck from reading `path`,
/// e.g. a project in Documents after Deck lost its "Files and Folders" grant.
#[tauri::command]
async fn folder_blocked(path: String) -> bool {
    tauri::async_runtime::spawn_blocking(move || match std::fs::read_dir(&path) {
        Ok(_) => false,
        Err(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
    })
    .await
    .unwrap_or(false)
}

/// Open a fixed System Settings privacy page (no URL comes from the web view).
#[tauri::command]
fn open_privacy_settings(page: String) -> Result<(), String> {
    let url = match page.as_str() {
        "full_disk" => "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
        "files" => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
        }
        "microphone" => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        }
        _ => return Err("unknown settings page".into()),
    };
    std::process::Command::new("/usr/bin/open")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn check_claude() -> ClaudeCheck {
    tauri::async_runtime::spawn_blocking(|| {
        let (_, launcher) = pty::shells();
        let out = std::process::Command::new(launcher)
            .args(["-l", "-c", pty::CHECK_SCRIPT])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let p = String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .last()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                ClaudeCheck {
                    found: !p.is_empty(),
                    path: (!p.is_empty()).then_some(p),
                }
            }
            _ => ClaudeCheck {
                found: false,
                path: None,
            },
        }
    })
    .await
    .unwrap_or(ClaudeCheck {
        found: false,
        path: None,
    })
}

#[tauri::command]
fn projects_list(st: State<AppState>) -> Vec<RecentProject> {
    st.projects.recent()
}

#[tauri::command]
fn project_touch(st: State<AppState>, path: String) -> Result<Vec<RecentProject>, String> {
    // Only folders already in the list (reorders it); new folders come from
    // the native picker in `project_pick`, never from a path the webview names.
    allowed_project(&st, &path)?;
    Ok(st.projects.touch(&path))
}

/// Show the native folder picker and add the chosen folder to recent projects.
#[tauri::command]
async fn project_pick(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || {
            app.dialog()
                .file()
                .set_title("Open project folder")
                .blocking_pick_folder()
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(fp) = picked else { return Ok(None) };
    let path = fp.into_path().map_err(|e| e.to_string())?;
    if !path.is_dir() {
        return Err(format!("{} is not a folder", path.display()));
    }
    let path = path.to_string_lossy().into_owned();
    app.state::<AppState>().projects.touch(&path);
    Ok(Some(path))
}

#[tauri::command]
fn project_remove(st: State<AppState>, path: String) -> Vec<RecentProject> {
    st.projects.remove(&path)
}

#[tauri::command]
fn chat_names(st: State<AppState>) -> HashMap<String, String> {
    st.projects.chat_names()
}

#[tauri::command]
fn dismissed(st: State<AppState>) -> Vec<String> {
    st.projects.dismissed()
}

#[tauri::command]
fn dismiss(st: State<AppState>, ids: Vec<String>) {
    st.projects.dismiss(ids);
}

/// Chats to reopen after a restart (those with a saved conversation or queued tasks).
#[tauri::command]
fn open_chats(st: State<AppState>) -> Vec<projects::OpenChat> {
    let mut v = st.projects.open_chats();
    v.retain(|c| {
        !c.queue.is_empty()
            || history::session_exists(&st.claude_projects, &c.project, &c.session_id)
    });
    v
}

#[tauri::command]
fn set_open_chats(st: State<AppState>, chats: Vec<projects::OpenChat>) {
    st.projects.set_open_chats(chats);
}

#[tauri::command]
fn set_chat_name(st: State<AppState>, session_id: String, name: String) -> Result<(), String> {
    validate::require_uuid(&session_id)?;
    let name: String = name.chars().filter(|c| !c.is_control()).take(200).collect();
    st.projects.set_chat_name(&session_id, &name);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
fn pty_spawn(
    app: AppHandle,
    st: State<AppState>,
    chat_id: String,
    cwd: String,
    launch: pty::Launch,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<(), String> {
    validate::require_chat_id(&chat_id)?;
    let mut args = launch.claude_args()?;
    let cwd = allowed_project(&st, &cwd)?;
    let mut env = vec![("CLAUDE_DECK_CHAT".to_string(), chat_id.clone())];
    if st.sock_ok {
        // Model, effort and usage limits through Claude Code's status line.
        if let Some((json, user_cmd)) = hooks::statusline_settings(&st.home) {
            args.push("--settings".into());
            args.push(json);
            if let Some(c) = user_cmd {
                env.push(("CLAUDE_DECK_USER_STATUSLINE".into(), c));
            }
        }
        env.push((
            "CLAUDE_DECK_SOCK".into(),
            st.sock_path.display().to_string(),
        ));
        if let (Some(p), Ok(exe)) = (&st.perm_sock, std::env::current_exe()) {
            env.push((approvals::ENV_SOCK.into(), p.display().to_string()));
            env.push((approvals::ENV_APP.into(), exe.display().to_string()));
        }
    }
    let cmd = pty::build_command(&pty::SpawnOpts {
        cwd: &cwd,
        claude_args: &args,
        env: &env,
    });
    let exit_chat = chat_id.clone();
    st.pty.spawn(
        &chat_id,
        cmd,
        cols,
        rows,
        move |bytes| {
            let _ = on_data.send(InvokeResponseBody::Raw(bytes));
        },
        move |code| {
            let _ = app.emit(
                "pty-exit",
                PtyExitEvent {
                    chat_id: exit_chat,
                    code,
                },
            );
        },
    )
}

#[tauri::command]
fn pty_write(
    st: State<AppState>,
    chat_id: String,
    data: String,
    binary: Option<bool>,
) -> Result<(), String> {
    if binary == Some(true) {
        // xterm's onBinary: each char is one byte (latin-1).
        let bytes: Vec<u8> = data.chars().map(|c| c as u32 as u8).collect();
        return st.pty.write(&chat_id, &bytes);
    }
    st.pty.write(&chat_id, data.as_bytes())
}

/// Type text into Claude's prompt (refused unless Claude is running there).
#[tauri::command]
async fn claude_paste(app: AppHandle, chat_id: String, text: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>().pty.paste_to_claude(&chat_id, &text)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Press Enter in Claude's prompt.
#[tauri::command]
async fn claude_submit(app: AppHandle, chat_id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>().pty.submit_to_claude(&chat_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn pty_resize(st: State<AppState>, chat_id: String, cols: u16, rows: u16) -> Result<(), String> {
    st.pty.resize(&chat_id, cols, rows)
}

#[tauri::command]
fn pty_kill_all(st: State<AppState>) {
    st.pty.kill_all();
}

#[tauri::command]
fn pty_kill(st: State<AppState>, chat_id: String) {
    st.approvals.release_chat(Some(&chat_id));
    st.pty.kill(&chat_id);
}

/// Transcript path of a session of an allowed project.
fn session_transcript(
    st: &AppState,
    project: &str,
    session_id: &str,
) -> Result<(PathBuf, PathBuf), String> {
    validate::require_uuid(session_id)?;
    let canon = allowed_project(st, project)?;
    let path = history::project_sessions_dir(&st.claude_projects, project)
        .join(format!("{session_id}.jsonl"));
    Ok((canon, path))
}

fn cached_summary(
    st: &AppState,
    canon: &Path,
    path: &Path,
) -> Result<insight::ChatSummary, String> {
    let md = std::fs::metadata(path).map_err(|e| format!("no transcript yet: {e}"))?;
    let mut key = (md.len(), md.modified().unwrap_or(std::time::UNIX_EPOCH));
    for m in insight::subagent_transcripts(path)
        .iter()
        .filter_map(|p| p.metadata().ok())
    {
        key.0 += m.len();
        key.1 = key.1.max(m.modified().unwrap_or(std::time::UNIX_EPOCH));
    }
    if let Some((len, mt, s)) = st.summaries.lock().unwrap().get(path) {
        if (*len, *mt) == key {
            return Ok(s.clone());
        }
    }
    let s = insight::summarize(path, canon).map_err(|e| e.to_string())?;
    let mut cache = st.summaries.lock().unwrap();
    if cache.len() > 200 {
        cache.clear();
    }
    cache.insert(path.to_path_buf(), (key.0, key.1, s.clone()));
    Ok(s)
}

#[tauri::command]
async fn chat_summary(
    app: AppHandle,
    project: String,
    session_id: String,
) -> Result<insight::ChatSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let (canon, path) = session_transcript(&st, &project, &session_id)?;
        cached_summary(&st, &canon, &path)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn chat_changes(
    app: AppHandle,
    project: String,
    session_id: String,
) -> Result<insight::Changes, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let (canon, path) = session_transcript(&st, &project, &session_id)?;
        let s = cached_summary(&st, &canon, &path)?;
        Ok(insight::changes(&canon, &s.files, &path))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn day_recap(app: AppHandle, since_ms: u64) -> Vec<insight::RecapProject> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let projects: Vec<String> = st.projects.recent().into_iter().map(|p| p.path).collect();
        let names = st.projects.chat_names();
        insight::recap(&st.claude_projects, &projects, since_ms, |p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .and_then(|id| names.get(id).cloned())
                .or_else(|| st.history.title_for(p))
        })
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
fn approvals_pending(st: State<AppState>) -> Vec<approvals::PermRequest> {
    st.approvals.list()
}

#[tauri::command]
fn approval_decide(
    st: State<AppState>,
    id: String,
    choice: approvals::Choice,
    message: Option<String>,
) -> Result<(), String> {
    let message = message.map(|m| {
        m.chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .take(2000)
            .collect()
    });
    st.approvals.decide(&id, choice, message)
}

#[tauri::command]
async fn history_list(app: AppHandle, project: String, exclude: Vec<String>) -> Vec<SessionInfo> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let exclude: HashSet<String> = exclude.into_iter().collect();
        let names = st.projects.chat_names();
        let mut list = st
            .history
            .list(&st.claude_projects, &project, &exclude, HISTORY_CAP);
        for s in &mut list {
            if let Some(n) = names.get(&s.session_id) {
                s.title = n.clone();
            }
        }
        list
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
fn history_watch(st: State<AppState>, project: Option<String>) {
    *st.watched.lock().unwrap() = project.map(|p| history::encode_project_path(&p));
}

#[tauri::command]
fn session_exists(st: State<AppState>, project: String, session_id: String) -> bool {
    validate::is_uuid(&session_id)
        && history::session_exists(&st.claude_projects, &project, &session_id)
}

#[tauri::command]
fn set_badge(app: AppHandle, count: u32) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_badge_count(if count == 0 { None } else { Some(count as i64) });
    }
}

#[tauri::command]
fn hooks_status(st: State<AppState>) -> hooks::HooksStatus {
    hooks::status(&st.home)
}

#[tauri::command]
fn hooks_enable(st: State<AppState>) -> Result<hooks::HooksStatus, String> {
    hooks::enable(&st.home)?;
    Ok(hooks::status(&st.home))
}

#[tauri::command]
fn hooks_disable(st: State<AppState>) -> Result<hooks::HooksStatus, String> {
    hooks::disable(&st.home)?;
    Ok(hooks::status(&st.home))
}

#[tauri::command]
fn set_hooks_prompt_dismissed(st: State<AppState>, dismissed: bool) {
    st.projects.set_hooks_prompt_dismissed(dismissed);
}

/// Watch ~/.claude/projects (FSEvents, recursive) and emit a throttled
/// "history-changed" when files of the currently shown project change.
fn start_history_watcher(
    app: &AppHandle,
    root: &Path,
    watched: Arc<Mutex<Option<String>>>,
    live: LiveViews,
) -> Option<notify::RecommendedWatcher> {
    if !root.is_dir() {
        return None;
    }
    let (tx, rx) = mpsc::channel::<()>();
    let (tail_tx, tail_rx) = mpsc::channel::<Vec<PathBuf>>();
    std::thread::Builder::new()
        .name("live-tail".into())
        .spawn(move || {
            while let Ok(mut paths) = tail_rx.recv() {
                // Coalesce bursts of events.
                while let Ok(more) = tail_rx.try_recv() {
                    paths.extend(more);
                }
                let tails: Vec<_> = live
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|t| t.lock().map(|t| paths.contains(&t.path)).unwrap_or(false))
                    .cloned()
                    .collect();
                for t in tails {
                    if let Ok(mut t) = t.lock() {
                        t.poll();
                    }
                }
            }
        })
        .ok()?;
    let root_owned = root.to_path_buf();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        // Live views: hand the paths to the tail thread (no IO on this thread).
        let _ = tail_tx.send(ev.paths.clone());
        let Some(dir) = watched.lock().unwrap().clone() else {
            return;
        };
        let prefix = root_owned.join(&dir);
        if ev.paths.iter().any(|p| p.starts_with(&prefix)) {
            let _ = tx.send(());
        }
    })
    .ok()?;
    watcher.watch(root, RecursiveMode::Recursive).ok()?;
    let app = app.clone();
    std::thread::Builder::new()
        .name("history-watch".into())
        .spawn(move || {
            let mut last_emit = Instant::now() - Duration::from_secs(10);
            while rx.recv().is_ok() {
                // Settle 300 ms, and emit at most once every 2 s.
                let until = (Instant::now() + Duration::from_millis(300))
                    .max(last_emit + Duration::from_secs(2));
                loop {
                    let now = Instant::now();
                    if now >= until {
                        break;
                    }
                    match rx.recv_timeout(until - now) {
                        Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                let _ = app.emit("history-changed", ());
                last_emit = Instant::now();
            }
        })
        .ok()?;
    Some(watcher)
}

fn build_menu(app: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let item =
        |id: &str, label: &str, accel: &str| MenuItem::with_id(app, id, label, true, Some(accel));
    let app_menu = SubmenuBuilder::new(app, "Claude Deck")
        .about(None)
        .separator()
        .item(&item("appearance", "Themes…", "CmdOrCtrl+,")?)
        .item(&MenuItem::with_id(
            app,
            "whats_new",
            "What's New",
            true,
            None::<&str>,
        )?)
        .item(&MenuItem::with_id(
            app,
            "check_updates",
            "Check for Updates…",
            true,
            None::<&str>,
        )?)
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .quit()
        .build()?;
    let file = SubmenuBuilder::new(app, "File")
        .item(&item("new_chat", "New Chat", "CmdOrCtrl+T")?)
        .item(&item("rename_chat", "Rename Chat…", "CmdOrCtrl+R")?)
        .item(&item("open_project", "Open Project…", "CmdOrCtrl+O")?)
        .separator()
        .item(&item("close_chat", "Close Chat", "CmdOrCtrl+W")?)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Edit")
        .copy()
        .paste()
        .separator()
        .item(&item("select_all", "Select All", "CmdOrCtrl+A")?)
        .separator()
        .item(&item("voice_input", "Voice Input", "CmdOrCtrl+Shift+D")?)
        .item(&item(
            "command",
            "Tell Deck What to Do…",
            "CmdOrCtrl+Shift+Space",
        )?)
        .build()?;
    let mut chats = SubmenuBuilder::new(app, "Chats")
        .item(&item("prev_chat", "Previous Chat", "CmdOrCtrl+Shift+[")?)
        .item(&item("next_chat", "Next Chat", "CmdOrCtrl+Shift+]")?)
        .item(&item(
            "next_attention",
            "Next Chat That Needs You",
            "CmdOrCtrl+J",
        )?)
        .item(&item("find_chat", "Search Chats…", "CmdOrCtrl+K")?)
        .item(&item("focus_terminal", "Type in Chat", "CmdOrCtrl+L")?)
        .separator();
    for i in 1..=9 {
        chats = chats.item(&item(
            &format!("chat_{i}"),
            &format!("Chat {i}"),
            &format!("CmdOrCtrl+{i}"),
        )?);
    }
    let chats = chats.build()?;
    let view = SubmenuBuilder::new(app, "View")
        .item(&item("show_inbox", "Inbox", "CmdOrCtrl+I")?)
        .item(&item("show_today", "Today", "CmdOrCtrl+D")?)
        .item(&item("toggle_review", "Review Changes", "CmdOrCtrl+E")?)
        .separator()
        .item(&item("show_system", "System Monitor", "CmdOrCtrl+Shift+M")?)
        .item(&item("toggle_sidebar", "Show/Hide Sidebar", "CmdOrCtrl+B")?)
        .item(&item(
            "toggle_light_dark",
            "Switch Light/Dark",
            "CmdOrCtrl+Shift+L",
        )?)
        .build()?;
    let window = SubmenuBuilder::new(app, "Window")
        .minimize()
        .maximize()
        .fullscreen()
        .build()?;
    let help = SubmenuBuilder::new(app, "Help")
        .item(&item(
            "show_shortcuts",
            "Keyboard Shortcuts",
            "CmdOrCtrl+/",
        )?)
        .build()?;
    MenuBuilder::new(app)
        .items(&[&app_menu, &file, &edit, &view, &chats, &window, &help])
        .build()
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some(approvals::HOOK_ARG) {
        std::process::exit(approvals::run_hook_client());
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .manage(sysmon::Monitor::default())
        .manage(voice::Voice::default())
        .setup(|app| {
            let handle = app.handle().clone();
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"));
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| home.join(".claude-deck"));
            let claude_projects = home.join(".claude").join("projects");
            let sock_path = state_sock::socket_path(&home);
            let emit_handle = handle.clone();
            let sock_result = fsutil::ensure_private_dir(&hooks::deck_dir(&home)).and_then(|()| {
                let usage_handle = emit_handle.clone();
                state_sock::start_with(
                    &sock_path,
                    move |chat_id, state| {
                        let _ = emit_handle.emit("chat-state", ChatStateEvent { chat_id, state });
                    },
                    move |chat_id, usage| {
                        let _ = usage_handle.emit("chat-usage", ChatUsageEvent { chat_id, usage });
                    },
                )
            });
            let sock_error = sock_result.err().map(|e| e.to_string());
            if let Some(e) = &sock_error {
                eprintln!("claude-deck: status socket unavailable: {e}");
            }
            let sock_ok = sock_error.is_none();
            let approvals = approvals::Approvals::default();
            let perm_path = approvals::socket_path(&home);
            let (h1, h2) = (handle.clone(), handle.clone());
            let perm_sock = approvals
                .start(
                    &perm_path,
                    move |r| {
                        let _ = h1.emit("perm-request", r);
                    },
                    move |id| {
                        let _ = h2.emit("perm-gone", id);
                    },
                )
                .map_err(|e| eprintln!("claude-deck: approvals socket unavailable: {e}"))
                .ok()
                .map(|()| perm_path);
            // Keep an already-installed hook helper up to date with this app version.
            if hooks::script_path(&home).is_file() {
                let _ = hooks::install_script(&home);
            }
            let watched = Arc::new(Mutex::new(None));
            let live: LiveViews = Arc::default();
            let watcher =
                start_history_watcher(&handle, &claude_projects, watched.clone(), live.clone());
            app.manage(AppState {
                home,
                claude_projects,
                sock_path,
                sock_ok,
                sock_error,
                perm_sock,
                approvals,
                pty: Arc::new(pty::PtyManager::default()),
                projects: Projects::load(&data_dir),
                history: HistoryCache::default(),
                watched,
                live,
                summaries: Mutex::default(),
                _watcher: Mutex::new(watcher),
            });
            let menu = build_menu(&handle)?;
            app.set_menu(menu)?;
            app.on_menu_event(|app, ev| {
                let _ = app.emit("menu", ev.id().0.clone());
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            check_claude,
            usage_cached,
            folder_blocked,
            open_privacy_settings,
            projects_list,
            project_touch,
            project_pick,
            project_remove,
            chat_names,
            open_chats,
            dismissed,
            dismiss,
            set_open_chats,
            set_chat_name,
            pty_spawn,
            pty_write,
            claude_paste,
            claude_submit,
            pty_resize,
            pty_kill,
            pty_kill_all,
            history_list,
            history_watch,
            session_exists,
            set_badge,
            hooks_status,
            hooks_enable,
            hooks_disable,
            set_hooks_prompt_dismissed,
            external_scan,
            live_open,
            live_close,
            external_terminate,
            approvals_pending,
            approval_decide,
            chat_summary,
            chat_changes,
            day_recap,
            // Running shells/agents (activity.rs)
            activity::chat_activity,
            activity::activity_output,
            sysmon::sysmon_sample,
            voice::voice_supported,
            voice::voice_start,
            voice::voice_install,
            voice::voice_stop,
            voice::voice_cancel,
            voice::voice_command,
            voice::voice_understand,
            commands::command_match,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Claude Deck");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            app.state::<voice::Voice>().cancel(u64::MAX);
            if let Some(st) = app.try_state::<AppState>() {
                st.approvals.release_chat(None);
                st.pty.kill_all();
                let _ = std::fs::remove_file(&st.sock_path);
                if let Some(p) = &st.perm_sock {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    });
}

#[cfg(test)]
mod usage_tests {
    #[test]
    fn reads_iso_times() {
        assert_eq!(super::chrono_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            super::chrono_secs("2026-12-30T14:00:00+00:00"),
            Some(1798639200)
        );
        assert_eq!(
            super::chrono_secs("2026-12-30T16:00:00.123+02:00"),
            Some(1798639200)
        );
        assert_eq!(super::chrono_secs("nonsense"), None);
    }
}
