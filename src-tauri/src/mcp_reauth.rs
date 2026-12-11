// MCP 服务器 OAuth 登录：短命 rpc-ui 里发 `/mcp reauth <name>`，把 omp 的授权地址经 mcpReauthUrl 推给界面，
// 等登录结束就关进程。取消 = 结束进程。
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::events;
use crate::state::AppState;

const READY_TIMEOUT: Duration = Duration::from_secs(20);
/// omp 等浏览器回调 5 分钟；多等一会儿，它超时会自己报错，这里只兜它不说话的情况。
const REAUTH_TIMEOUT: Duration = Duration::from_secs(6 * 60);

#[cfg(windows)]
type Job = crate::tsp::session::JobHandle;
#[cfg(not(windows))]
type Job = ();

fn assign_job(pid: u32) -> Option<Job> {
    crate::tsp::session::assign_to_own_job(pid)
}

pub struct McpReauth {
    child: Arc<Mutex<Child>>,
    cancelled: Arc<AtomicBool>,
    outcome: Mutex<Option<Sender<Value>>>,
    /// 登录进程的 Job 句柄：主进程被强杀时由系统回收。
    job: Mutex<Option<Job>>,
}

pub fn start(
    app: &AppHandle,
    state: &AppState,
    name: String,
    project_id: Option<&str>,
) -> Result<Value, String> {
    if !valid_name(&name) {
        return Err("that is not a manageable MCP server name".into());
    }
    cancel(state);
    let ready = crate::features::omp_config::wait_omp_ready(state)?;
    let cwd = match project_id {
        Some(id) => state
            .pool
            .get()
            .and_then(|pool| {
                pool.list_projects()
                    .into_iter()
                    .find(|project| project.id == id)
            })
            .map(|project| std::path::PathBuf::from(project.path))
            .ok_or_else(|| "unknown project".to_string())?,
        None => state.paths.user_data.join("service"),
    };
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
    // 和起进程同一个同步段：主进程被强杀时由 Job Object 回收整棵树。
    let job = assign_job(child.id());
    #[cfg(windows)]
    if job.is_none() {
        log::warn!("mcp reauth: could not assign omp to the job object");
    }
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "omp has no stdin".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "omp has no stdout".to_string())?;
    let (tx, rx) = mpsc::channel();
    let reauth = Arc::new(McpReauth {
        child: Arc::new(Mutex::new(child)),
        cancelled: Arc::new(AtomicBool::new(false)),
        outcome: Mutex::new(Some(tx)),
        job: Mutex::new(job),
    });
    *state.mcp_reauth.lock() = Some(Arc::clone(&reauth));
    watch_shutdown(app, state);
    let app = app.clone();
    let reauth_thread = Arc::clone(&reauth);
    thread::spawn(move || {
        let outcome = run(&app, stdout, stdin, &reauth_thread, &name);
        reauth_thread.finish(outcome);
    });
    let outcome = rx.recv_timeout(REAUTH_TIMEOUT).unwrap_or_else(|_| {
        let outcome = json!({ "kind": "failed", "message": "omp did not report a result in time" });
        reauth.finish(outcome.clone());
        outcome
    });
    {
        let mut slot = state.mcp_reauth.lock();
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &reauth))
        {
            *slot = None;
        }
    }
    Ok(outcome)
}

/// 退出时取消正在进行的登录（omp 进程不该活过应用）。只装一次。
fn watch_shutdown(app: &AppHandle, state: &AppState) {
    static WATCHER: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if WATCHER.set(()).is_err() {
        return;
    }
    let app = app.clone();
    let shutting_down = Arc::clone(&state.shutting_down);
    thread::spawn(move || {
        while !shutting_down.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(100));
        }
        if let Some(state) = app.try_state::<AppState>() {
            cancel(&state);
        }
    });
}

pub fn cancel(state: &AppState) {
    if let Some(reauth) = state.mcp_reauth.lock().clone() {
        reauth.cancelled.store(true, Ordering::SeqCst);
        crate::service::kill_tree_handle(&reauth.child);
        reauth.finish(json!({ "kind": "cancelled" }));
    }
}

fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 100
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn write_frame(stdin: &mut ChildStdin, frame: &Value) -> std::io::Result<()> {
    let line = serde_json::to_string(frame).unwrap_or_default();
    stdin.write_all(line.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()
}

fn run(
    app: &AppHandle,
    stdout: std::process::ChildStdout,
    mut stdin: ChildStdin,
    reauth: &Arc<McpReauth>,
    name: &str,
) -> Value {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return json!({ "kind": "failed", "message": "omp exited before the MCP login started" });
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("ready") {
            break;
        }
        if Instant::now() > deadline {
            return json!({ "kind": "failed", "message": "omp did not become ready" });
        }
    }
    if write_frame(
        &mut stdin,
        &json!({ "id": "reauth", "type": "prompt", "message": format!("/mcp reauth {name}") }),
    )
    .is_err()
    {
        return json!({ "kind": "failed", "message": "failed to send the MCP login to omp" });
    }
    let mut output = Vec::new();
    let mut failures = Vec::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return if reauth.cancelled.load(Ordering::SeqCst) {
                json!({ "kind": "cancelled" })
            } else {
                json!({ "kind": "failed", "message": "omp exited during the MCP login" })
            };
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "extension_ui_request" => {
                let id = value.get("id").and_then(Value::as_str).unwrap_or_default();
                match value
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                {
                    "open_url" => {
                        if let Some(url) = value.get("url").and_then(Value::as_str) {
                            if url.starts_with("http://") || url.starts_with("https://") {
                                events::emit(app, "mcpReauthUrl", json!(url));
                            }
                        }
                    }
                    _ => {
                        if !id.is_empty() {
                            let _ = write_frame(
                                &mut stdin,
                                &json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
                            );
                        }
                    }
                }
            }
            "command_output" => {
                let raw = value
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let text = crate::features::omp_config::config_service::strip_ansi(raw);
                match classify_reauth(&text) {
                    ReauthLine::Progress(Some(url)) => {
                        events::emit(app, "mcpReauthUrl", json!(url));
                    }
                    ReauthLine::Progress(None) => {}
                    ReauthLine::Done(message) => {
                        return json!({ "kind": "done", "message": message })
                    }
                    ReauthLine::Cancelled => return json!({ "kind": "cancelled" }),
                    ReauthLine::Failed(message) => {
                        return json!({ "kind": "failed", "message": message })
                    }
                }
                output.push(text);
            }
            "notice" => output.push(
                value
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            ),
            "extension_error" | "rpc_frame_error" => failures.push(
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("MCP login failed")
                    .to_string(),
            ),
            "response" => {
                if value.get("id").and_then(Value::as_str) != Some("reauth") {
                    continue;
                }
                if reauth.cancelled.load(Ordering::SeqCst) {
                    return json!({ "kind": "cancelled" });
                }
                if !value
                    .get("success")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    return json!({
                        "kind": "failed",
                        "message": value.get("error").and_then(Value::as_str).unwrap_or("MCP login failed"),
                    });
                }
                let invoked = value
                    .get("data")
                    .and_then(|data| data.get("agentInvoked"))
                    .and_then(Value::as_bool);
                // 只有明确 false 才说明 omp 把它当内建命令跑了；没带这个字段也算没跑。
                if invoked != Some(false) {
                    return json!({ "kind": "failed", "message": "omp did not run /mcp reauth as a builtin command" });
                }
            }
            _ => {}
        }
    }
}

impl McpReauth {
    fn finish(&self, outcome: Value) {
        // 先关进程再给结果：调用方拿到结果时没有残留的 omp。
        crate::service::kill_tree_handle(&self.child);
        // 进程树结束后再关 Job 句柄；没被 taskkill 结束的由 KILL_ON_JOB_CLOSE 回收。
        drop(self.job.lock().take());
        let sender = self.outcome.lock().take();
        if let Some(sender) = sender {
            let _ = sender.send(outcome);
        }
    }
}

enum ReauthLine {
    Progress(Option<String>),
    Done(String),
    Cancelled,
    Failed(String),
}

fn classify_reauth(text: &str) -> ReauthLine {
    let message = text.trim();
    if message.starts_with("✓ Reauthorized \"") {
        return ReauthLine::Done(message.to_string());
    }
    if message.starts_with("Reauthorization cancelled for \"") {
        return ReauthLine::Cancelled;
    }
    if message.contains("OAuth Authorization Required") {
        let url = message
            .lines()
            .find(|line| line.starts_with("http://") || line.starts_with("https://"))
            .map(|line| line.trim().to_string());
        return ReauthLine::Progress(url);
    }
    if message.starts_with("Reauthorizing \"") || message.ends_with('…') || message.ends_with("...")
    {
        return ReauthLine::Progress(None);
    }
    ReauthLine::Failed(message.to_string())
}
