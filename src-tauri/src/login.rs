// OAuth 登录：在专用的 rpc-ui 进程上发 `login`，把 omp 的 extension_ui_request 转成 onLogin 事件，
// 输入回答经 answerLoginInput 写回。先按普通方式起进程，只有 stderr 表明一个可用模型都没有时才带占位模型重试一次；
// 连接层协商协议 v2（rpc_chunk 由 service::FrameDecoder 重组）。取消时先取消未答的输入，没有输入就结束进程。
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::events;
use crate::features::omp_config::wait_omp_ready;
use crate::service::{kill_tree, FrameDecoder};
use crate::state::AppState;

const READY_TIMEOUT: Duration = Duration::from_secs(20);
const STDERR_TAIL: usize = 16 * 1024;
const PLACEHOLDER_MODEL: &str = "anthropic/claude-sonnet-4-5";

#[cfg(windows)]
type Job = crate::tsp::session::JobHandle;
#[cfg(not(windows))]
type Job = ();

fn assign_job(pid: u32) -> Option<Job> {
    crate::tsp::session::assign_to_own_job(pid)
}

pub struct LoginSession {
    provider: String,
    token: u64,
    stdin: Option<Arc<Mutex<ChildStdin>>>,
    pending: Arc<Mutex<HashSet<String>>>,
    child: Option<Arc<Mutex<Child>>>,
    cancelled: Arc<AtomicBool>,
}

pub struct LoginOutcome {
    pub ok: bool,
    pub message: String,
}

struct LoginProcess {
    stdin: Arc<Mutex<ChildStdin>>,
    frames: Receiver<Result<Value, String>>,
    stderr: Arc<Mutex<String>>,
    child: Arc<Mutex<Child>>,
    /// 登录进程的 Job 句柄：studio 被强杀时由系统回收整棵树。
    #[allow(dead_code)] // 只为持有句柄，Drop 关闭 Job。
    job: Option<Job>,
}

enum StartError {
    /// omp 一个可用模型都没有就退出了：带占位模型重试。
    NoModel,
    Cancelled,
    Failed(String),
}

pub fn start_login(
    app: &AppHandle,
    state: &AppState,
    provider_id: String,
) -> Result<LoginOutcome, String> {
    // 先占槽（TOCTOU）：两次 startLogin 不会都通过 is_some 检查；拿到进程句柄之前也不阻塞 cancel。
    static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let token = NEXT_TOKEN.fetch_add(1, Ordering::SeqCst);
    {
        let mut slot = state.login.lock();
        if let Some(active) = slot.as_ref() {
            return Err(format!(
                "a login for {} is already in progress",
                active.provider
            ));
        }
        *slot = Some(LoginSession {
            provider: provider_id.clone(),
            token,
            stdin: None,
            pending: Arc::new(Mutex::new(HashSet::new())),
            child: None,
            cancelled: Arc::new(AtomicBool::new(false)),
        });
    }
    let cancelled = {
        let slot = state.login.lock();
        Arc::clone(&slot.as_ref().expect("login session").cancelled)
    };
    let clear_slot = |state: &AppState| {
        let mut slot = state.login.lock();
        if slot.as_ref().is_some_and(|active| active.token == token) {
            *slot = None;
        }
    };
    let finish_err = |state: &AppState, message: String| {
        clear_slot(state);
        Err(message)
    };
    let cwd = state.paths.user_data.join("service");
    if let Err(error) = std::fs::create_dir_all(&cwd) {
        return finish_err(state, error.to_string());
    }
    let ready = match wait_omp_ready(state) {
        Ok(ready) => ready,
        Err(error) => return finish_err(state, error),
    };
    // 等 omp 就绪期间用户可能已经取消；不能等完再拉起进程和登录窗。
    let cancelled_outcome = |state: &AppState| {
        clear_slot(state);
        Ok(LoginOutcome {
            ok: false,
            message: "cancelled".into(),
        })
    };
    if cancelled.load(Ordering::SeqCst) {
        return cancelled_outcome(state);
    }
    let process = match open_login_process(app, &ready.path, &cwd, None, &cancelled) {
        Ok(process) => process,
        Err(StartError::Cancelled) => return cancelled_outcome(state),
        Err(StartError::NoModel) => {
            match open_login_process(app, &ready.path, &cwd, Some(PLACEHOLDER_MODEL), &cancelled) {
                Ok(process) => process,
                Err(StartError::Cancelled) => return cancelled_outcome(state),
                Err(error) => return finish_err(state, start_error_message(error)),
            }
        }
        Err(error) => return finish_err(state, start_error_message(error)),
    };
    let request = json!({ "id": "login", "type": "login", "providerId": provider_id });
    if write_frame(&process.stdin, &request).is_err() {
        kill_tree(&mut process.child.lock());
        return finish_err(state, "failed to send login to omp".into());
    }
    {
        let mut slot = state.login.lock();
        let Some(session) = slot.as_mut() else {
            kill_tree(&mut process.child.lock());
            return Err("the login was cancelled".into());
        };
        if session.token != token {
            kill_tree(&mut process.child.lock());
            return Err("the login was replaced by another".into());
        }
        session.stdin = Some(Arc::clone(&process.stdin));
        session.child = Some(Arc::clone(&process.child));
        if session.cancelled.load(Ordering::SeqCst) {
            kill_tree(&mut process.child.lock());
            *slot = None;
            return Ok(LoginOutcome {
                ok: false,
                message: "cancelled".into(),
            });
        }
    }
    let stdin = Arc::clone(&process.stdin);
    let pending = {
        let slot = state.login.lock();
        Arc::clone(&slot.as_ref().expect("login session").pending)
    };
    let cancelled = {
        let slot = state.login.lock();
        Arc::clone(&slot.as_ref().expect("login session").cancelled)
    };
    let child = Arc::clone(&process.child);
    let thread_child = Arc::clone(&child);
    let app_for_thread = app.clone();
    let (tx, rx) = mpsc::channel();
    let cancelled_for_thread = Arc::clone(&cancelled);
    thread::spawn(move || {
        let outcome = run_login(
            &app_for_thread,
            &process.frames,
            &stdin,
            &pending,
            &cancelled_for_thread,
            &provider_id,
        );
        kill_tree(&mut thread_child.lock());
        let _ = tx.send(outcome);
    });
    let outcome = rx.recv().unwrap_or(LoginOutcome {
        ok: false,
        message: "cancelled".into(),
    });
    clear_slot(state);
    Ok(outcome)
}

fn start_error_message(error: StartError) -> String {
    match error {
        StartError::NoModel => "omp started without a model".into(),
        StartError::Cancelled => "cancelled".into(),
        StartError::Failed(message) => message,
    }
}

/// 起进程并做完握手（等 `ready`、协商协议 v2）；失败时进程已经结束。
fn open_login_process(
    app: &AppHandle,
    path: &str,
    cwd: &Path,
    model: Option<&str>,
    cancelled: &AtomicBool,
) -> Result<LoginProcess, StartError> {
    crate::startup_gate::spawns_ready();
    let mut command = Command::new(path);
    command
        .args(["--mode", "rpc-ui", "--no-session"])
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(model) = model {
        command.args(["--model", model]);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| StartError::Failed(error.to_string()))?;
    // 和起进程同一个同步段：主进程被强杀时由 Job Object 回收整棵树。
    let job = assign_job(child.id());
    #[cfg(windows)]
    if job.is_none() {
        log::warn!("login: could not assign omp to the job object");
    }
    if cancelled.load(Ordering::SeqCst) {
        kill_tree(&mut child);
        return Err(StartError::Cancelled);
    }
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| StartError::Failed("omp has no stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| StartError::Failed("omp has no stdout".into()))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| StartError::Failed("omp has no stderr".into()))?;
    let stderr = Arc::new(Mutex::new(String::new()));
    {
        let stderr = Arc::clone(&stderr);
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr_pipe);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let mut tail = stderr.lock();
                tail.push_str(&line);
                if tail.len() > STDERR_TAIL {
                    let cut = tail.len() - STDERR_TAIL;
                    let boundary = tail[cut..]
                        .char_indices()
                        .next()
                        .map(|(index, _)| cut + index)
                        .unwrap_or(cut);
                    tail.drain(..boundary);
                }
                line.clear();
            }
        });
    }
    let stdin = Arc::new(Mutex::new(stdin));
    let (tx, frames) = mpsc::channel();
    {
        let stdin = Arc::clone(&stdin);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut decoder = FrameDecoder::new(64 * 1024 * 1024);
            let mut line = String::new();
            loop {
                line.clear();
                match crate::service::read_line_bounded(&mut reader, &mut line, 64 * 1024 * 1024) {
                    Ok((0, _)) => {
                        let _ = tx.send(Err("omp exited".into()));
                        break;
                    }
                    Ok((_, false)) => {
                        let _ = tx.send(Err("omp stdout ended inside a frame".into()));
                        break;
                    }
                    Ok((_, true)) => {
                        let text = line.trim_end_matches(['\r', '\n']);
                        match decoder.push_line(text) {
                            Err(error) => {
                                let _ = tx.send(Err(error));
                                break;
                            }
                            Ok(None) => continue,
                            Ok(Some(frame)) => {
                                // 连接层只记录呈现类请求；交互类由登录循环自己答复（input 要交给界面）。
                                if frame.get("type").and_then(Value::as_str)
                                    == Some("extension_ui_request")
                                {
                                    let method =
                                        frame.get("method").and_then(Value::as_str).unwrap_or("");
                                    if !matches!(method, "open_url" | "notify" | "input" | "cancel")
                                        && !matches!(
                                            method,
                                            "select" | "confirm" | "editor" | "ask" | "form"
                                        )
                                    {
                                        log_presentation(&frame);
                                    }
                                }
                                if tx.send(Ok(frame)).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error.to_string()));
                        break;
                    }
                }
            }
            let _ = stdin;
        });
    }
    let child = Arc::new(Mutex::new(child));
    let mut process = LoginProcess {
        stdin,
        frames,
        stderr,
        child,
        job,
    };
    match handshake(app, &mut process) {
        Ok(()) if cancelled.load(Ordering::SeqCst) => {
            // 握手期间被取消：进程还没登记进会话，必须在这里收掉，不能再发 login。
            kill_tree(&mut process.child.lock());
            Err(StartError::Cancelled)
        }
        Ok(()) => Ok(process),
        Err(error) => {
            kill_tree(&mut process.child.lock());
            if error == "omp exited before login started" {
                // stderr 线程可能还没读完 omp 退出前写的那行；等一小会儿再判断是不是没有可用模型。
                let deadline = Instant::now() + Duration::from_secs(1);
                loop {
                    if no_model_exit(&process.stderr.lock()) {
                        return Err(StartError::NoModel);
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            Err(StartError::Failed(error))
        }
    }
}

fn handshake(app: &AppHandle, process: &mut LoginProcess) -> Result<(), String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let pending = Arc::new(Mutex::new(HashSet::new()));
    let ready = loop {
        let value = next_frame(&process.frames, &deadline)?;
        if value.get("type").and_then(Value::as_str) == Some("ready") {
            break value;
        }
        if value.get("type").and_then(Value::as_str) == Some("extension_ui_request") {
            handle_ui(app, &process.stdin, &pending, &value);
        }
    };
    let supports_v2 = ready
        .get("supportedProtocolVersions")
        .and_then(Value::as_array)
        .is_some_and(|versions| versions.iter().any(|version| version.as_u64() == Some(2)));
    if !supports_v2 {
        return Ok(());
    }
    let request = json!({
        "id": "negotiate",
        "type": "negotiate_protocol",
        "protocolVersion": 2,
    });
    write_frame(&process.stdin, &request).map_err(|error| error.to_string())?;
    loop {
        let value = next_frame(&process.frames, &deadline)?;
        match value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "response" if value.get("id").and_then(Value::as_str) == Some("negotiate") => {
                return if value
                    .get("success")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    Ok(())
                } else {
                    Err(value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("omp rejected the protocol negotiation")
                        .to_string())
                };
            }
            "extension_ui_request" => handle_ui(app, &process.stdin, &pending, &value),
            _ => {}
        }
    }
}

fn next_frame(
    frames: &Receiver<Result<Value, String>>,
    deadline: &Instant,
) -> Result<Value, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("omp did not become ready".into());
    }
    match frames.recv_timeout(remaining) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(if error == "omp exited" {
            "omp exited before login started".into()
        } else {
            error
        }),
        Err(RecvTimeoutError::Timeout) => Err("omp did not become ready".into()),
        Err(RecvTimeoutError::Disconnected) => Err("omp exited before login started".into()),
    }
}

fn run_login(
    app: &AppHandle,
    frames: &Receiver<Result<Value, String>>,
    stdin: &Arc<Mutex<ChildStdin>>,
    pending: &Arc<Mutex<HashSet<String>>>,
    cancelled: &Arc<AtomicBool>,
    _provider_id: &str,
) -> LoginOutcome {
    loop {
        let value = match frames.recv() {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                return if cancelled.load(Ordering::SeqCst) {
                    LoginOutcome {
                        ok: false,
                        message: "cancelled".into(),
                    }
                } else if error == "omp exited" {
                    LoginOutcome {
                        ok: false,
                        message: "omp exited during login".into(),
                    }
                } else {
                    LoginOutcome {
                        ok: false,
                        message: error,
                    }
                };
            }
            Err(_) => {
                return if cancelled.load(Ordering::SeqCst) {
                    LoginOutcome {
                        ok: false,
                        message: "cancelled".into(),
                    }
                } else {
                    LoginOutcome {
                        ok: false,
                        message: "omp exited during login".into(),
                    }
                };
            }
        };
        match value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "extension_ui_request" => handle_ui(app, stdin, pending, &value),
            "response" => {
                if value.get("id").and_then(Value::as_str) != Some("login") {
                    continue;
                }
                if value
                    .get("success")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    return LoginOutcome {
                        ok: true,
                        message: String::new(),
                    };
                }
                return if cancelled.load(Ordering::SeqCst) {
                    LoginOutcome {
                        ok: false,
                        message: "cancelled".into(),
                    }
                } else {
                    LoginOutcome {
                        ok: false,
                        message: value
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("login failed")
                            .to_string(),
                    }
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
    match frame
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "open_url" => {
            let Some(url) = frame.get("url").and_then(Value::as_str) else {
                return;
            };
            // 参考版 parseExternalUrl：≤8192 个 UTF-16 码元、只放行 http/https，并用解析后的规范写法打开、推给界面。
            if crate::commands::arg::utf16_len(url) > 8192 {
                return;
            }
            let Ok(parsed) = url::Url::parse(url) else {
                return;
            };
            if !matches!(parsed.scheme(), "http" | "https") {
                return;
            }
            let normalized = parsed.to_string();
            let _ = open::that(&normalized);
            let mut payload = json!({ "type": "open_url", "url": normalized });
            if let Some(launch) = frame.get("launchUrl").and_then(Value::as_str) {
                payload["launchUrl"] = json!(launch);
            }
            if let Some(instructions) = frame.get("instructions").and_then(Value::as_str) {
                payload["instructions"] = json!(instructions);
            }
            events::emit(app, "login", payload);
        }
        "notify" => {
            let level = frame
                .get("notifyType")
                .and_then(Value::as_str)
                .unwrap_or("info");
            let message = frame
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            events::emit(
                app,
                "login",
                json!({ "type": "progress", "level": level, "message": message }),
            );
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
                // 参考版只在 pending 集合里确有这个 input 时才推 input_closed（过期的 cancel 不打扰界面）。
                if pending.lock().remove(target) {
                    events::emit(
                        app,
                        "login",
                        json!({ "type": "input_closed", "inputId": target }),
                    );
                }
            }
        }
        // 登录窗用不到的交互：立刻回 cancelled，免得 omp 一直等。
        "select" | "confirm" | "editor" | "ask" | "form" => {
            if !id.is_empty() {
                let _ = write_frame(
                    stdin,
                    &json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
                );
            }
        }
        _ => log_presentation(frame),
    }
}

fn log_presentation(frame: &Value) {
    match frame.get("method").and_then(Value::as_str).unwrap_or("") {
        "setStatus" => {
            let key = frame.get("statusKey").and_then(Value::as_str).unwrap_or("");
            let text = frame
                .get("statusText")
                .and_then(Value::as_str)
                .unwrap_or("");
            log::info!("omp extension setStatus {key}: {text}");
        }
        "setWidget" => {
            let key = frame.get("widgetKey").and_then(Value::as_str).unwrap_or("");
            log::info!("omp extension setWidget {key}");
        }
        _ => {}
    }
}

fn no_model_exit(stderr: &str) -> bool {
    stderr.contains("No default model selected") || stderr.contains("No models available")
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
    let session = guard
        .as_ref()
        .ok_or_else(|| "no login is in progress".to_string())?;
    let stdin = session
        .stdin
        .as_ref()
        .ok_or_else(|| "the login has not started yet".to_string())?;
    if !session.pending.lock().remove(&input_id) {
        return Err("no login input is waiting for that answer".into());
    }
    let frame = match value {
        Some(value) => json!({ "type": "extension_ui_response", "id": input_id, "value": value }),
        None => json!({ "type": "extension_ui_response", "id": input_id, "cancelled": true }),
    };
    write_frame(stdin, &frame).map_err(|error| error.to_string())
}

pub fn cancel(state: &AppState) {
    let guard = state.login.lock();
    let Some(session) = guard.as_ref() else {
        return;
    };
    session.cancelled.store(true, Ordering::SeqCst);
    let pending: Vec<String> = session.pending.lock().drain().collect();
    let Some(stdin) = session.stdin.as_ref() else {
        // 进程还在启动：start_login 拿到句柄后会看到 cancelled 并结束它。
        return;
    };
    if pending.is_empty() {
        if let Some(child) = session.child.as_ref() {
            kill_tree(&mut child.lock());
        }
    } else {
        for id in pending {
            let _ = write_frame(
                stdin,
                &json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
            );
        }
    }
}
