// OAuth 登录：在专用的 rpc-ui 进程上发 `login`，把 omp 的 extension_ui_request 转成 onLogin 事件，
// 输入回答经 answerLoginInput 写回。取消时先取消未答的输入，没有输入就结束进程。
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::events;
use crate::features::omp_config::omp_ready;
use crate::state::AppState;

const READY_TIMEOUT: Duration = Duration::from_secs(20);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

pub struct LoginSession {
    provider_id: String,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Arc<Mutex<HashSet<String>>>,
    child: Arc<Mutex<Child>>,
    cancelled: Arc<AtomicBool>,
}

pub struct LoginOutcome {
    pub ok: bool,
    pub message: String,
}

pub fn start_login(
    app: &AppHandle,
    state: &AppState,
    provider_id: String,
) -> Result<LoginOutcome, String> {
    if state.login.lock().is_some() {
        return Err("a login is already in progress".into());
    }
    let ready = omp_ready(state)?;
    let cwd = state.paths.user_data.join("service");
    std::fs::create_dir_all(&cwd).map_err(|error| error.to_string())?;
    let mut child = Command::new(&ready.path)
        .args(["--mode", "rpc-ui", "--no-session"])
        .current_dir(&cwd)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let stdin = child.stdin.take().ok_or_else(|| "omp has no stdin".to_string())?;
    let stdout = child.stdout.take().ok_or_else(|| "omp has no stdout".to_string())?;
    let stdin = Arc::new(Mutex::new(stdin));
    let pending = Arc::new(Mutex::new(HashSet::new()));
    let child = Arc::new(Mutex::new(child));
    let cancelled = Arc::new(AtomicBool::new(false));
    let session = LoginSession {
        provider_id: provider_id.clone(),
        stdin: Arc::clone(&stdin),
        pending: Arc::clone(&pending),
        child: Arc::clone(&child),
        cancelled: Arc::clone(&cancelled),
    };
    let (tx, rx) = mpsc::channel();
    *state.login.lock() = Some(session);
    let app = app.clone();
    thread::spawn(move || {
        let outcome = run_login(&app, stdout, &stdin, &pending, &child, &cancelled, &provider_id);
        crate::service::kill_tree_handle(&child);
        let _ = tx.send(outcome);
    });
    let outcome = rx.recv_timeout(LOGIN_TIMEOUT).unwrap_or(LoginOutcome {
        ok: false,
        message: "cancelled".into(),
    });
    *state.login.lock() = None;
    Ok(outcome)
}

fn run_login(
    app: &AppHandle,
    stdout: std::process::ChildStdout,
    stdin: &Arc<Mutex<ChildStdin>>,
    pending: &Arc<Mutex<HashSet<String>>>,
    child: &Arc<Mutex<Child>>,
    cancelled: &Arc<AtomicBool>,
    provider_id: &str,
) -> LoginOutcome {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return LoginOutcome { ok: false, message: "omp exited before login started".into() };
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("ready") {
            break;
        }
        if Instant::now() > deadline {
            return LoginOutcome { ok: false, message: "omp did not become ready".into() };
        }
    }
    let request = json!({ "id": "login", "type": "login", "providerId": provider_id });
    if write_frame(stdin, &request).is_err() {
        return LoginOutcome { ok: false, message: "failed to send login to omp".into() };
    }
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return if cancelled.load(Ordering::SeqCst) {
                LoginOutcome { ok: false, message: "cancelled".into() }
            } else {
                LoginOutcome { ok: false, message: "omp exited during login".into() }
            };
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match value.get("type").and_then(Value::as_str).unwrap_or_default() {
            "extension_ui_request" => handle_ui(app, stdin, pending, &value),
            "response" => {
                if value.get("id").and_then(Value::as_str) != Some("login") {
                    continue;
                }
                if value.get("success").and_then(Value::as_bool).unwrap_or(false) {
                    return LoginOutcome { ok: true, message: String::new() };
                }
                let message = value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("login failed")
                    .to_string();
                return if cancelled.load(Ordering::SeqCst) {
                    LoginOutcome { ok: false, message: "cancelled".into() }
                } else {
                    LoginOutcome { ok: false, message }
                };
            }
            _ => {}
        }
    }
}

fn handle_ui(
    app: &AppHandle,
    stdin: &Arc<Mutex<ChildStdin>>,
    pending: &Arc<Mutex<HashSet<String>>>,
    frame: &Value,
) {
    let id = frame.get("id").and_then(Value::as_str).unwrap_or_default();
    match frame.get("method").and_then(Value::as_str).unwrap_or_default() {
        "open_url" => {
            let Some(url) = frame.get("url").and_then(Value::as_str) else {
                return;
            };
            let Ok(parsed) = url::Url::parse(url) else {
                return;
            };
            if !matches!(parsed.scheme(), "http" | "https") {
                return;
            }
            let _ = open::that(url);
            let mut payload = json!({ "type": "open_url", "url": url });
            if let Some(launch) = frame.get("launchUrl").and_then(Value::as_str) {
                payload["launchUrl"] = json!(launch);
            }
            if let Some(instructions) = frame.get("instructions").and_then(Value::as_str) {
                payload["instructions"] = json!(instructions);
            }
            events::emit(app, "login", payload);
        }
        "notify" => {
            let level = frame.get("notifyType").and_then(Value::as_str).unwrap_or("info");
            let message = frame.get("message").and_then(Value::as_str).unwrap_or_default();
            events::emit(app, "login", json!({ "type": "progress", "level": level, "message": message }));
        }
        "input" => {
            if id.is_empty() {
                return;
            }
            pending.lock().insert(id.to_string());
            let mut payload = json!({
                "type": "input",
                "inputId": id,
                "title": frame.get("title").and_then(Value::as_str).unwrap_or_default(),
            });
            if let Some(placeholder) = frame.get("placeholder").and_then(Value::as_str) {
                payload["placeholder"] = json!(placeholder);
            }
            events::emit(app, "login", payload);
        }
        "cancel" => {
            if let Some(target) = frame.get("targetId").and_then(Value::as_str) {
                pending.lock().remove(target);
                events::emit(app, "login", json!({ "type": "input_closed", "inputId": target }));
            }
        }
        _ => {
            if !id.is_empty() {
                let _ = write_frame(
                    stdin,
                    &json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
                );
            }
        }
    }
}

fn write_frame(stdin: &Arc<Mutex<ChildStdin>>, frame: &Value) -> std::io::Result<()> {
    let line = serde_json::to_string(frame).unwrap_or_default();
    let mut stdin = stdin.lock();
    stdin.write_all(line.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()
}

pub fn answer(state: &AppState, input_id: String, value: Option<String>) -> Result<(), String> {
    let guard = state.login.lock();
    let session = guard.as_ref().ok_or_else(|| "no login is in progress".to_string())?;
    if !session.pending.lock().remove(&input_id) {
        return Err("no login input is waiting for that answer".into());
    }
    let frame = match value {
        Some(value) => json!({ "type": "extension_ui_response", "id": input_id, "value": value }),
        None => json!({ "type": "extension_ui_response", "id": input_id, "cancelled": true }),
    };
    write_frame(&session.stdin, &frame).map_err(|error| error.to_string())
}

pub fn cancel(state: &AppState) {
    let guard = state.login.lock();
    let Some(session) = guard.as_ref() else {
        return;
    };
    session.cancelled.store(true, Ordering::SeqCst);
    let pending: Vec<String> = session.pending.lock().drain().collect();
    if pending.is_empty() {
        crate::service::kill_tree_handle(&session.child);
    } else {
        for id in pending {
            let _ = write_frame(
                &session.stdin,
                &json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
            );
        }
    }
}

impl LoginSession {
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }
}
