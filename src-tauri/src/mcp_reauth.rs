// MCP 服务器 OAuth 登录：短命 rpc-ui 里发 `/mcp reauth <name>`，把 omp 的授权地址经 mcpReauthUrl 推给界面，
// 等登录结束就关进程。取消 = 结束进程。
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::events;
use crate::service::FrameDecoder;
use crate::state::AppState;

const READY_TIMEOUT: Duration = Duration::from_secs(20);
/// omp 等浏览器回调 5 分钟；多等一会儿，它超时会自己报错，这里只兜它不说话的情况。
const REAUTH_TIMEOUT: Duration = Duration::from_secs(6 * 60);
/// 协议 v2 重组上限的默认值（`ready.maxReassembledFrameBytes` 没声明时）。
const DEFAULT_MAX_REASSEMBLED: usize = 64 * 1024 * 1024;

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
    crate::startup_gate::spawns_ready();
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

/// 读下一条逻辑帧（`rpc_chunk` 序列由解码器重组）；EOF 返回哨兵 "omp exited"。
fn next_frame<R: BufRead>(
    reader: &mut R,
    decoder: &mut FrameDecoder,
    line: &mut String,
) -> Result<Value, String> {
    loop {
        line.clear();
        if reader.read_line(line).unwrap_or(0) == 0 {
            return Err("omp exited".into());
        }
        let text = line.trim_end_matches(['\r', '\n']);
        match decoder.push_line(text)? {
            Some(value) => return Ok(value),
            None => continue,
        }
    }
}

/// 连接层对不该由调用方处理的交互请求一律回 cancelled（和 service 连接、参考版一致）。
fn reply_cancelled(stdin: &mut ChildStdin, value: &Value) {
    if value.get("type").and_then(Value::as_str) != Some("extension_ui_request") {
        return;
    }
    let id = value.get("id").and_then(Value::as_str).unwrap_or_default();
    if id.is_empty() {
        return;
    }
    let _ = write_frame(
        stdin,
        &json!({ "type": "extension_ui_response", "id": id, "cancelled": true }),
    );
}

fn supports_protocol_v2(ready: &Value) -> bool {
    ready
        .get("supportedProtocolVersions")
        .and_then(Value::as_array)
        .is_some_and(|versions| versions.iter().any(|version| version.as_u64() == Some(2)))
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
    let decoder_limit = Arc::new(AtomicUsize::new(DEFAULT_MAX_REASSEMBLED));
    let mut decoder = FrameDecoder::with_limit(Arc::clone(&decoder_limit));
    let ready = loop {
        if Instant::now() > deadline {
            return json!({ "kind": "failed", "message": "omp did not become ready" });
        }
        let value = match next_frame(&mut reader, &mut decoder, &mut line) {
            Ok(value) => value,
            Err(error) if error == "omp exited" => {
                return json!({ "kind": "failed", "message": "omp exited before the MCP login started" })
            }
            Err(error) => return json!({ "kind": "failed", "message": error }),
        };
        if value.get("type").and_then(Value::as_str) == Some("ready") {
            break value;
        }
        // 连接层替调用方回绝不用的交互请求；登录窗只看 open_url，其余一律 cancelled。
        reply_cancelled(&mut stdin, &value);
    };
    // 和支持 v2 的 omp 协商协议（rpc_chunk 由 FrameDecoder 重组），和 service 连接一致。
    if supports_protocol_v2(&ready) {
        if write_frame(
            &mut stdin,
            &json!({
                "id": "negotiate",
                "type": "negotiate_protocol",
                "protocolVersion": 2,
            }),
        )
        .is_err()
        {
            return json!({ "kind": "failed", "message": "failed to negotiate the protocol with omp" });
        }
        loop {
            if Instant::now() > deadline {
                return json!({ "kind": "failed", "message": "omp did not become ready" });
            }
            let value = match next_frame(&mut reader, &mut decoder, &mut line) {
                Ok(value) => value,
                Err(error) if error == "omp exited" => {
                    return json!({ "kind": "failed", "message": "omp exited before the MCP login started" })
                }
                Err(error) => return json!({ "kind": "failed", "message": error }),
            };
            if value.get("type").and_then(Value::as_str) == Some("response")
                && value.get("id").and_then(Value::as_str) == Some("negotiate")
            {
                if value
                    .get("success")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    break;
                }
                return json!({
                    "kind": "failed",
                    "message": value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("omp rejected the protocol negotiation"),
                });
            }
            reply_cancelled(&mut stdin, &value);
        }
        if let Some(limit) = ready
            .get("maxReassembledFrameBytes")
            .and_then(Value::as_u64)
        {
            decoder_limit.store(limit as usize, Ordering::SeqCst);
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
        let value = match next_frame(&mut reader, &mut decoder, &mut line) {
            Ok(value) => value,
            Err(error) if error == "omp exited" => {
                return if reauth.cancelled.load(Ordering::SeqCst) {
                    json!({ "kind": "cancelled" })
                } else {
                    json!({ "kind": "failed", "message": "omp exited during the MCP login" })
                };
            }
            Err(error) => return json!({ "kind": "failed", "message": error }),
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
        #[cfg(windows)]
        let job_terminated = self.job.lock().as_ref().is_some_and(|job| job.terminate());
        #[cfg(not(windows))]
        let job_terminated = false;
        if job_terminated {
            let mut child = self.child.lock();
            let _ = child.kill();
            let _ = child.wait();
        } else {
            crate::service::kill_tree_handle(&self.child);
        }
        // 进程结束后再关 Job 句柄；没被结束的由 KILL_ON_JOB_CLOSE 回收。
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

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use std::io::Cursor;

    fn frame_lines(frames: &[Value]) -> String {
        frames
            .iter()
            .map(|frame| format!("{}\n", serde_json::to_string(frame).unwrap()))
            .collect()
    }

    fn chunked(payload: &str, parts: usize) -> Vec<Value> {
        let bytes = payload.as_bytes();
        let mut frames = Vec::new();
        for index in 0..parts {
            let start = bytes.len() * index / parts;
            let end = bytes.len() * (index + 1) / parts;
            frames.push(json!({
                "type": "rpc_chunk",
                "chunkId": "c1",
                "index": index,
                "count": parts,
                "byteLength": bytes.len(),
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes[start..end]),
            }));
        }
        frames
    }

    #[test]
    fn reassembles_rpc_chunk_frames() {
        let payload = json!({ "type": "command_output", "text": "/mcp reauth 成功" }).to_string();
        let mut frames = vec![json!({
            "type": "ready",
            "supportedProtocolVersions": [1, 2],
            "maxReassembledFrameBytes": 1024,
        })];
        frames.extend(chunked(&payload, 3));
        let text = frame_lines(&frames);
        let mut reader = Cursor::new(text.into_bytes());
        let mut decoder = FrameDecoder::new(DEFAULT_MAX_REASSEMBLED);
        let mut line = String::new();
        let ready = next_frame(&mut reader, &mut decoder, &mut line).unwrap();
        assert_eq!(ready["type"], json!("ready"));
        assert!(supports_protocol_v2(&ready));
        let reassembled = next_frame(&mut reader, &mut decoder, &mut line).unwrap();
        assert_eq!(reassembled["type"], json!("command_output"));
        assert_eq!(reassembled["text"], json!("/mcp reauth 成功"));
        assert_eq!(
            next_frame(&mut reader, &mut decoder, &mut line).unwrap_err(),
            "omp exited"
        );
    }

    #[test]
    fn v2_is_only_supported_when_declared() {
        assert!(!supports_protocol_v2(&json!({ "type": "ready" })));
        assert!(!supports_protocol_v2(
            &json!({ "supportedProtocolVersions": [1] })
        ));
        assert!(supports_protocol_v2(
            &json!({ "supportedProtocolVersions": [1, 2] })
        ));
    }
}
