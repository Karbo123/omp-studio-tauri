// omp 服务进程（`omp --mode rpc-ui --no-session`）：登录 provider、账号、斜杠命令这类不属于任何任务的请求。
// 一个连接按需启动，请求串行；进程退出后下次请求重开。扩展 UI 请求统一回 cancelled（登录 UI 还没接）。
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{Map, Value};

use crate::features::omp_config::omp_ready;
use crate::state::AppState;

const READY_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(180);
const STDERR_TAIL: usize = 16 * 1024;
const PLACEHOLDER_MODEL: &str = "anthropic/claude-sonnet-4-5";

pub type CommandsListener = Arc<dyn Fn(PathBuf, Value) + Send + Sync>;

pub struct ServiceClient {
    connection: Mutex<Option<ServiceConnection>>,
    commands_listener: Mutex<Option<CommandsListener>>,
}

impl ServiceClient {
    pub fn new() -> Self {
        Self {
            connection: Mutex::new(None),
            commands_listener: Mutex::new(None),
        }
    }

    /// 项目 rpc-ui 主动推来 `available_commands_update` 时调用；cwd 是这条连接的项目目录。
    pub fn set_commands_listener(&self, listener: CommandsListener) {
        *self.commands_listener.lock() = Some(listener);
    }

    pub fn request_at(&self, state: &AppState, cwd: &std::path::Path, command: &str) -> Result<Value, String> {
        self.request_in_dir(state, cwd, command, Value::Null, REQUEST_TIMEOUT)
            .map(|(data, _)| data)
    }

    pub fn request(&self, state: &AppState, command: &str, params: Value) -> Result<Value, String> {
        self.request_with_frames(state, command, params, REQUEST_TIMEOUT)
            .map(|(data, _)| data)
    }

    /// 发送命令并收集应答之前的其它帧（`command_output` / `notice` 等，runBuiltin 用）。
    pub fn request_with_frames(
        &self,
        state: &AppState,
        command: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<(Value, Vec<Value>), String> {
        let cwd = service_dir(state)?;
        self.request_in_dir(state, &cwd, command, params, timeout)
    }

    /// 在指定目录的服务进程里发请求（项目斜杠命令按任务目录收集）。目录不同就重开连接。
    pub fn request_in_dir(
        &self,
        state: &AppState,
        cwd: &std::path::Path,
        command: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<(Value, Vec<Value>), String> {
        let mut guard = self.connection.lock();
        let wrong_dir = guard.as_ref().is_some_and(|connection| connection.cwd != cwd);
        if wrong_dir {
            *guard = None;
        }
        if guard.is_none() {
            let listener = self.commands_listener.lock().clone();
            *guard = Some(ServiceConnection::spawn_at(state, cwd, listener)?);
        }
        let result = guard
            .as_mut()
            .expect("service connection")
            .request(command, params, timeout);
        if result.is_err() {
            // 连接坏了（超时 / 进程退出）：丢掉，下次请求重开。
            *guard = None;
        }
        result
    }

    pub fn close(&self) {
        *self.connection.lock() = None;
    }
}

struct ServiceConnection {
    cwd: PathBuf,
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Result<String, String>>,
    stderr: Arc<Mutex<String>>,
    next_id: u64,
}

impl Drop for ServiceConnection {
    fn drop(&mut self) {
        kill_tree(&mut self.child);
    }
}

fn service_dir(state: &AppState) -> Result<PathBuf, String> {
    let dir = state.paths.user_data.join("service");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    Ok(dir)
}

impl ServiceConnection {
    fn spawn(state: &AppState) -> Result<Self, String> {
        let cwd = service_dir(state)?;
        Self::spawn_at(state, &cwd, None)
    }

    fn spawn_at(state: &AppState, cwd: &std::path::Path, listener: Option<CommandsListener>) -> Result<Self, String> {
        let ready = omp_ready(state)?;
        std::fs::create_dir_all(cwd).map_err(|error| error.to_string())?;
        match Self::try_spawn(&ready.path, cwd, None, listener.clone()) {
            Ok(connection) => Ok(connection),
            Err((error, stderr)) => {
                let no_model = stderr.contains("No default model selected") || stderr.contains("No models available");
                if no_model {
                    Self::try_spawn(&ready.path, cwd, Some(PLACEHOLDER_MODEL), listener)
                        .map_err(|(error, _)| error)
                } else {
                    Err(error)
                }
            }
        }
    }

    fn try_spawn(path: &str, cwd: &std::path::Path, model: Option<&str>, listener: Option<CommandsListener>) -> Result<Self, (String, String)> {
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
        let mut child = command.spawn().map_err(|error| (error.to_string(), String::new()))?;
        let stdin = child.stdin.take().ok_or_else(|| ("omp has no stdin".to_string(), String::new()))?;
        let stdout = child.stdout.take().ok_or_else(|| ("omp has no stdout".to_string(), String::new()))?;
        let stderr_pipe = child.stderr.take().ok_or_else(|| ("omp has no stderr".to_string(), String::new()))?;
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
                        let boundary = tail[cut..].char_indices().next().map(|(index, _)| cut + index).unwrap_or(cut);
                        tail.drain(..boundary);
                    }
                    line.clear();
                }
            });
        }
        let (tx, lines) = mpsc::channel();
        let listener_cwd = cwd.to_path_buf();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(Err("omp exited".into()));
                        break;
                    }
                    Ok(_) => {
                        let text = line.trim_end().to_string();
                        if let Some(listener) = listener.as_ref() {
                            if let Ok(frame) = serde_json::from_str::<Value>(&text) {
                                match frame.get("type").and_then(Value::as_str) {
                                    Some("available_commands_update") => {
                                        if let Some(commands) = frame.get("commands").cloned() {
                                            listener(listener_cwd.clone(), commands);
                                        }
                                    }
                                    Some("extension_ui_request") => {
                                        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
                                        if matches!(method, "notify" | "setStatus" | "setWidget") {
                                            log::info!("omp extension {method}: {}", frame.get("message").or_else(|| frame.get("statusText")).or_else(|| frame.get("widgetKey")).and_then(Value::as_str).unwrap_or(""));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        if tx.send(Ok(text)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error.to_string()));
                        break;
                    }
                }
            }
        });
        let mut connection = Self {
            cwd: cwd.to_path_buf(),
            child,
            stdin,
            lines,
            stderr,
            next_id: 1,
        };
        connection.wait_ready().map_err(|error| (error, connection.stderr_text()))?;
        Ok(connection)
    }

    fn stderr_text(&self) -> String {
        self.stderr.lock().clone()
    }

    fn wait_ready(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("omp did not become ready".into());
            }
            match self.lines.recv_timeout(remaining) {
                Ok(Ok(line)) => {
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if value.get("type").and_then(Value::as_str) == Some("ready") {
                        return Ok(());
                    }
                }
                Ok(Err(error)) => return Err(error),
                Err(RecvTimeoutError::Timeout) => return Err("omp did not become ready".into()),
                Err(RecvTimeoutError::Disconnected) => return Err("omp exited before it was ready".into()),
            }
        }
    }

    fn request(&mut self, command: &str, params: Value, timeout: Duration) -> Result<(Value, Vec<Value>), String> {
        let id = format!("req-{}", self.next_id);
        self.next_id += 1;
        let mut frame = match params {
            Value::Null => Map::new(),
            Value::Object(map) => map,
            _ => return Err("RPC params must be an object".into()),
        };
        frame.insert("id".into(), Value::String(id.clone()));
        frame.insert("type".into(), Value::String(command.to_string()));
        let line = serde_json::to_string(&Value::Object(frame)).map_err(|error| error.to_string())?;
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|_| self.stdin.write_all(b"\n"))
            .and_then(|_| self.stdin.flush())
            .map_err(|error| error.to_string())?;
        let deadline = Instant::now() + timeout;
        let mut frames = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!("omp did not answer {command} in time"));
            }
            let line = match self.lines.recv_timeout(remaining) {
                Ok(Ok(line)) => line,
                Ok(Err(error)) => return Err(format!("{error}: {}", self.stderr_text())),
                Err(RecvTimeoutError::Timeout) => return Err(format!("omp did not answer {command} in time")),
                Err(RecvTimeoutError::Disconnected) => return Err("omp exited".into()),
            };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match value.get("type").and_then(Value::as_str).unwrap_or_default() {
                "response" => {
                    let response_id = value.get("id").and_then(Value::as_str).unwrap_or_default();
                    if response_id != id {
                        frames.push(value);
                        continue;
                    }
                    if value.get("success").and_then(Value::as_bool).unwrap_or(false) {
                        return Ok((value.get("data").cloned().unwrap_or(Value::Null), frames));
                    }
                    return Err(value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("omp command failed")
                        .to_string());
                }
                "extension_ui_request" => {
                    let input_id = value.get("id").and_then(Value::as_str).unwrap_or_default();
                    if !input_id.is_empty() {
                        let reply = serde_json::json!({
                            "type": "extension_ui_response",
                            "id": input_id,
                            "cancelled": true,
                        });
                        let _ = self
                            .stdin
                            .write_all(serde_json::to_string(&reply).unwrap_or_default().as_bytes())
                            .and_then(|_| self.stdin.write_all(b"\n"))
                            .and_then(|_| self.stdin.flush());
                    }
                    frames.push(value);
                }
                _ => frames.push(value),
            }
        }
    }
}

pub(crate) fn kill_tree_handle(child: &Arc<Mutex<Child>>) {
    kill_tree(&mut child.lock());
}

pub(crate) fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let pid = child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .creation_flags(0x0800_0000)
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn prompt_timeout() -> Duration {
    PROMPT_TIMEOUT
}
