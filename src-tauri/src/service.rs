// omp 服务进程（`omp --mode rpc-ui --no-session`）：登录 provider、账号、斜杠命令这类不属于任何任务的请求。
// 两份按需启动、空闲后关闭的 rpc-ui：中性目录 userData/service 的服务进程（空闲 5 分钟关），
// 项目目录里的短命进程（每个目录一个，同时最多 2 个，空闲 60 秒关；项目范围的内置命令和斜杠菜单按任务目录取）。
// 连接层做协议 v2 协商（`negotiate_protocol`）与 `rpc_chunk` 重组；命令应答 `success: false` 只是命令失败，进程留着。
// 扩展 UI 请求里只有 select / confirm / input / editor / ask / form 需要答复（回 cancelled），呈现类只写日志。
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};

use crate::features::omp_config::{agent_dir, service_cwd};
use crate::state::AppState;

const READY_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(180);
const STDERR_TAIL: usize = 16 * 1024;
const PLACEHOLDER_MODEL: &str = "anthropic/claude-sonnet-4-5";
/// 服务进程空闲多久关掉。
const SERVICE_IDLE: Duration = Duration::from_secs(5 * 60);
/// 项目目录进程空闲多久关掉。
const PROJECT_IDLE: Duration = Duration::from_secs(60);
/// 同时最多留几个项目目录进程。
const MAX_PROJECTS: usize = 2;
/// 协议 v2 重组上限的默认值（`ready.maxReassembledFrameBytes` 没声明时）。
const DEFAULT_MAX_REASSEMBLED: usize = 64 * 1024 * 1024;
/// 斜杠命令列表最多记多少个目录。
const MAX_SLASH_DIRS: usize = 16;

pub type CommandsListener = Arc<dyn Fn(PathBuf, Value) + Send + Sync>;

pub struct ServiceClient {
    inner: Arc<ServiceInner>,
}

struct ServiceInner {
    /// 中性目录的服务进程（不算进项目进程上限）。
    service: Mutex<Option<Arc<PoolEntry>>>,
    /// 项目目录进程，按最近使用的顺序（末尾最新）。
    projects: Mutex<Vec<Arc<PoolEntry>>>,
    commands_listener: Mutex<Option<CommandsListener>>,
    slash: Arc<Mutex<SlashCache>>,
}

/// 一个按目录的 rpc-ui 连接；连接懒启动，请求可并发，空闲回收时整个条目从池里移除。
struct PoolEntry {
    cwd: PathBuf,
    key: String,
    service: bool,
    last_used: Mutex<Instant>,
    busy: AtomicUsize,
    connection: Mutex<Option<Arc<ServiceConnection>>>,
    /// 收集应答前帧的请求（内置命令）在连接上串行：`command_output` 帧没有请求 id，并发会串台。
    frames: Mutex<()>,
}

impl PoolEntry {
    fn has_placeholder_model(&self) -> bool {
        self.connection
            .lock()
            .as_ref()
            .is_some_and(|connection| connection.placeholder_model)
    }

    fn new(cwd: PathBuf, service: bool) -> Self {
        Self {
            key: crate::tasks::pool::path_key_of(&cwd.to_string_lossy()),
            cwd,
            service,
            last_used: Mutex::new(Instant::now()),
            busy: AtomicUsize::new(0),
            connection: Mutex::new(None),
            frames: Mutex::new(()),
        }
    }

    fn idle_for(&self) -> Duration {
        self.last_used.lock().elapsed()
    }

    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst) > 0
    }

    fn take_connection(&self) {
        // 池里摘掉不等于结束：进行中的请求还持有 Arc，必须主动关掉子进程并让等待方结算。
        let connection = self.connection.lock().take();
        if let Some(connection) = connection {
            connection.shutdown();
        }
    }

    fn use_connection(
        &self,
        state: &AppState,
        listener: Option<CommandsListener>,
        command: &str,
        params: Value,
        timeout: Duration,
        collect: bool,
    ) -> Result<(Value, Vec<Value>), String> {
        // busy 在 entry_for 返回前就加上，避免空闲回收在 entry_for 和 use_connection 之间把条目摘掉。
        let result = (|| {
            // 只锁建连：连接起来之后请求可以并发（参考版 OmpConnection 的 per-id pending）。
            let connection = {
                let mut guard = self.connection.lock();
                if guard.is_none() {
                    *guard = Some(Arc::new(
                        ServiceConnection::spawn_at(state, &self.cwd, listener, self.service)
                            .map_err(RequestFailure::Fatal)?,
                    ));
                }
                guard.as_ref().expect("service connection").clone()
            };
            let _frames = if collect {
                Some(self.frames.lock())
            } else {
                None
            };
            connection.request(command, params, timeout, collect)
        })();
        // 先记时间再降 busy：反过来的话，回收线程可能在这个窗口里看到
        // “不忙 + 旧时间” 把刚完成的连接摘掉。
        *self.last_used.lock() = Instant::now();
        self.busy.fetch_sub(1, Ordering::SeqCst);
        match result {
            Ok(frames) => Ok(frames),
            Err(RequestFailure::Command(message)) => Err(message),
            Err(RequestFailure::Fatal(message)) => {
                // 连接坏了（超时 / 进程退出 / 协议错误）：丢掉，下次请求重开；命令本身失败不丢。
                self.take_connection();
                Err(message)
            }
        }
    }
}

impl ServiceClient {
    pub fn new() -> Self {
        let inner = Arc::new(ServiceInner {
            service: Mutex::new(None),
            projects: Mutex::new(Vec::new()),
            commands_listener: Mutex::new(None),
            slash: Arc::new(Mutex::new(SlashCache::default())),
        });
        // 空闲回收：每秒看一眼，两种连接按各自的空闲时长关掉；正在做事的跳过。
        let weak: Weak<ServiceInner> = Arc::downgrade(&inner);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(1));
            let Some(inner) = weak.upgrade() else { return };
            // 必须一次持锁完成“判忙闲 + 摘除”。写成
            // `if let Some(entry) = inner.service.lock().as_ref()` 会把 guard 延长到整个
            // 分支体，分支里再锁同一把 std::Mutex 就是自锁：空闲回收线程永久挂起，
            // 而且它手里的 guard 会让之后每个请求都卡死。
            let expired_service = {
                let mut service = inner.service.lock();
                if service
                    .as_ref()
                    .is_some_and(|entry| !entry.is_busy() && entry.idle_for() >= SERVICE_IDLE)
                {
                    service.take()
                } else {
                    None
                }
            };
            // 锁外关连接：关闭要等子进程，不能挡住新请求建连。
            if let Some(entry) = expired_service {
                entry.take_connection();
            }
            let mut projects = inner.projects.lock();
            let expired: Vec<String> = projects
                .iter()
                .filter(|entry| !entry.is_busy() && entry.idle_for() >= PROJECT_IDLE)
                .map(|entry| entry.key.clone())
                .collect();
            if expired.is_empty() {
                continue;
            }
            projects.retain(|entry| !expired.contains(&entry.key));
        });
        Self { inner }
    }

    /// 当前服务连接是否用占位模型起的；没有连接时为 false（下次请求会重新起进程）。
    pub fn has_placeholder_model(&self) -> bool {
        self.inner
            .service
            .lock()
            .as_ref()
            .is_some_and(|entry| entry.has_placeholder_model())
    }

    /// 项目 rpc-ui 主动推来 `available_commands_update` 时调用；cwd 是这条连接的项目目录。
    pub fn set_commands_listener(&self, listener: CommandsListener) {
        *self.inner.commands_listener.lock() = Some(listener);
    }

    pub fn request_at(&self, state: &AppState, cwd: &Path, command: &str) -> Result<Value, String> {
        self.request_in_dir_inner(state, cwd, command, Value::Null, REQUEST_TIMEOUT, false)
            .map(|(data, _)| data)
    }

    pub fn request(&self, state: &AppState, command: &str, params: Value) -> Result<Value, String> {
        let cwd = service_cwd(state)?;
        // 普通请求只要自己的应答：其它帧由连接层处理，不塞进这里（可以用并发请求）。
        self.request_in_dir_inner(state, &cwd, command, params, REQUEST_TIMEOUT, false)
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
        let cwd = service_cwd(state)?;
        self.request_in_dir_inner(state, &cwd, command, params, timeout, true)
    }

    /// 在指定目录的服务进程里发请求（项目斜杠命令按任务目录收集）。
    pub fn request_in_dir(
        &self,
        state: &AppState,
        cwd: &Path,
        command: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<(Value, Vec<Value>), String> {
        // 内置命令在应答前收集 command_output；这种请求在同一连接上串行（帧没有请求 id）。
        self.request_in_dir_inner(state, cwd, command, params, timeout, true)
    }

    fn request_in_dir_inner(
        &self,
        state: &AppState,
        cwd: &Path,
        command: &str,
        params: Value,
        timeout: Duration,
        collect: bool,
    ) -> Result<(Value, Vec<Value>), String> {
        let entry = self.entry_for(state, cwd)?;
        let listener = self.command_listener(state, cwd);
        entry.use_connection(state, listener, command, params, timeout, collect)
    }

    /// 斜杠菜单的命令列表：按目录缓存，输入指纹没变时不起 omp。`cwd` 为 None = 草稿页（服务进程）。
    pub fn list_slash_commands(
        &self,
        state: &AppState,
        cwd: Option<&Path>,
    ) -> Result<Value, String> {
        let dir = match cwd {
            Some(dir) => dir.to_path_buf(),
            None => service_cwd(state)?,
        };
        let context = cache_context(state);
        let key = crate::tasks::pool::path_key_of(&dir.to_string_lossy());
        let stamp = slash_command_stamp(&context, &dir);
        if let Some(cached) = crate::startup_cache::slash_commands(&key, &stamp) {
            self.inner
                .slash
                .lock()
                .set(key.clone(), stamp.clone(), cached.clone());
            return Ok(cached);
        }
        if let Some(cached) = self.inner.slash.lock().get(&key, &stamp) {
            return Ok(cached);
        }
        let (data, _) = self.request_in_dir(
            state,
            &dir,
            "get_available_commands",
            Value::Null,
            REQUEST_TIMEOUT,
        )?;
        let commands = data.get("commands").cloned().unwrap_or_else(|| json!([]));
        self.remember_slash_commands(&context, &dir, &commands);
        Ok(commands)
    }

    /// 项目进程主动推来的列表记进缓存（和推给界面的是同一份）。
    fn remember_slash_commands(&self, context: &CacheContext, dir: &Path, commands: &Value) {
        if commands.as_array().is_none_or(|items| items.is_empty()) {
            return;
        }
        let stamp = slash_command_stamp(context, dir);
        let key = crate::tasks::pool::path_key_of(&dir.to_string_lossy());
        self.inner
            .slash
            .lock()
            .set(key.clone(), stamp.clone(), commands.clone());
        crate::startup_cache::set_slash_commands(&key, &stamp, commands);
    }

    fn entry_for(&self, state: &AppState, cwd: &Path) -> Result<Arc<PoolEntry>, String> {
        let dir = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        let service_dir = service_cwd(state)?;
        let service_key = crate::tasks::pool::path_key_of(&service_dir.to_string_lossy());
        let key = crate::tasks::pool::path_key_of(&dir.to_string_lossy());
        if key == service_key {
            let mut service = self.inner.service.lock();
            if let Some(entry) = service.as_ref().cloned() {
                entry.busy.fetch_add(1, Ordering::SeqCst);
                return Ok(entry);
            }
            let entry = Arc::new(PoolEntry::new(service_dir, true));
            entry.busy.fetch_add(1, Ordering::SeqCst);
            *service = Some(Arc::clone(&entry));
            return Ok(entry);
        }
        let mut projects = self.inner.projects.lock();
        if let Some(index) = projects.iter().position(|entry| entry.key == key) {
            let entry = projects.remove(index);
            entry.busy.fetch_add(1, Ordering::SeqCst);
            projects.push(Arc::clone(&entry));
            return Ok(entry);
        }
        let entry = Arc::new(PoolEntry::new(dir, false));
        entry.busy.fetch_add(1, Ordering::SeqCst);
        projects.push(Arc::clone(&entry));
        // 超出上限：从最久没用的关起，正在做事的跳过（做完会按空闲计时自己关）。
        while projects.len() > MAX_PROJECTS {
            let Some(index) = projects.iter().position(|entry| !entry.is_busy()) else {
                break;
            };
            drop(projects.remove(index));
        }
        Ok(entry)
    }

    fn command_listener(&self, state: &AppState, _cwd: &Path) -> Option<CommandsListener> {
        let user = self.inner.commands_listener.lock().clone()?;
        let context = cache_context(state);
        let omp_status = std::sync::Arc::clone(&state.omp);
        let slash = Arc::clone(&self.inner.slash);
        let listener: CommandsListener = Arc::new(move |pushed: PathBuf, commands: Value| {
            if commands.as_array().is_some_and(|items| !items.is_empty()) {
                // 握手期间推来的列表要按就绪后的 omp 版本记账；spawn 时状态可能还在 discovering。
                let mut context = context.clone();
                if let Some(version) = omp_status
                    .read()
                    .get("version")
                    .and_then(Value::as_str)
                    .filter(|version| !version.is_empty())
                {
                    context.omp_version = version.to_string();
                }
                let stamp = slash_command_stamp(&context, &pushed);
                let key = crate::tasks::pool::path_key_of(&pushed.to_string_lossy());
                slash.lock().set(key, stamp, commands.clone());
            }
            user(pushed, commands);
        });
        Some(listener)
    }

    /// 关掉中性目录的服务进程（登录、改 key 后 omp 的注册表要重读）；项目目录进程留着。
    pub fn close_service(&self) {
        let entry = self.inner.service.lock().take();
        if let Some(entry) = entry {
            entry.take_connection();
        }
    }

    pub fn close(&self) {
        let service = self.inner.service.lock().take();
        if let Some(service) = service {
            service.take_connection();
        }
        let projects: Vec<_> = self.inner.projects.lock().drain(..).collect();
        for entry in projects {
            entry.take_connection();
        }
    }

    /// 关掉 `root` 及其子目录里的项目进程：删 worktree 之前调用（Windows 上进程的 cwd 占着目录删不掉）。
    pub fn close_under(&self, root: &Path) {
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let root_key = crate::tasks::pool::path_key_of(&root.to_string_lossy());
        let mut projects = self.inner.projects.lock();
        let mut closed = Vec::new();
        projects.retain(|entry| {
            let under = entry.key == root_key
                || entry
                    .key
                    .starts_with(&format!("{root_key}{}", std::path::MAIN_SEPARATOR));
            if under {
                closed.push(Arc::clone(entry));
            }
            !under
        });
        drop(projects);
        // 锁外关连接：关进程要等子进程，不能挡住其它请求建连。
        for entry in closed {
            entry.take_connection();
        }
    }
}

impl Drop for ServiceClient {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(windows)]
type Job = crate::tsp::session::JobHandle;
#[cfg(not(windows))]
type Job = ();

fn assign_job(pid: u32) -> Option<Job> {
    crate::tsp::session::assign_to_own_job(pid)
}

struct PendingRequest {
    tx: Sender<Result<Value, String>>,
    /// 把应答之前的其它帧也发给这个请求（内置命令收集 command_output / notice）。
    collect: bool,
}

struct ServiceConnection {
    /// `Child` 里的原生句柄不是 Sync，而并发请求要 `Arc<ServiceConnection>`；只在 Drop 里用。
    child: Mutex<Child>,
    /// 正常关闭用 TerminateJobObject 收本服务及其 Job 内子进程；studio 被强杀时句柄关闭由系统回收。
    job: Mutex<Option<Job>>,
    stdin: Arc<Mutex<ChildStdin>>,
    /// 请求 id → 应答通道；读线程按 id 分发，不同请求互不阻塞。
    pending: Arc<Mutex<HashMap<String, PendingRequest>>>,
    /// 握手期间的非应答帧（ready 等）；握手完成后由一个排水线程读掉，避免无界增长。
    backlog: Mutex<Option<Receiver<Result<Value, String>>>>,
    stderr: Arc<Mutex<String>>,
    next_id: AtomicU64,
    max_frame_bytes: Mutex<Option<usize>>,
    decoder_limit: Arc<AtomicUsize>,
    /// 这条连接是用占位模型起的（没有任何可用模型）：它回答的 `get_state` 不是用户的默认模型。
    placeholder_model: bool,
}

fn kill_connection(child: &mut Child, job: &Mutex<Option<Job>>) {
    #[cfg(windows)]
    if job.lock().as_ref().is_some_and(|job| job.terminate()) {
        // Job 里已包含子进程（如继承的包装进程）；TerminateJobObject 已杀掉它们，这里只回收根 child。
        let _ = child.kill();
        let _ = child.wait();
        return;
    }
    #[cfg(not(windows))]
    let _ = job;
    kill_tree(child);
}

impl Drop for ServiceConnection {
    fn drop(&mut self) {
        kill_connection(self.child.get_mut(), &self.job);
    }
}

impl ServiceConnection {
    /// 主动结束连接：先让所有等待中的请求结算，再收进程树。
    fn shutdown(&self) {
        {
            let mut pending = self.pending.lock();
            for (_, entry) in pending.drain() {
                let _ = entry
                    .tx
                    .send(Err("the service connection was closed".into()));
            }
        }
        let mut child = self.child.lock();
        kill_connection(&mut child, &self.job);
    }

    fn spawn_at(
        state: &AppState,
        cwd: &Path,
        listener: Option<CommandsListener>,
        service: bool,
    ) -> Result<Self, String> {
        let ready = crate::features::omp_config::wait_omp_ready(state)?;
        if !service {
            return Self::try_spawn(state, &ready.path, cwd, None, listener)
                .map_err(|(error, _)| error);
        }
        match Self::try_spawn(state, &ready.path, cwd, None, listener.clone()) {
            Ok(connection) => Ok(connection),
            Err((error, stderr)) => {
                if !no_model_exit(&stderr) {
                    return Err(error);
                }
                // 一个可用模型都没有时 rpc-ui 握手前就退出；带占位模型再起一次。
                let mut connection =
                    Self::try_spawn(state, &ready.path, cwd, Some(PLACEHOLDER_MODEL), listener)
                        .map_err(|(error, _)| error)?;
                connection.placeholder_model = true;
                Ok(connection)
            }
        }
    }

    fn try_spawn(
        _state: &AppState,
        path: &str,
        cwd: &Path,
        model: Option<&str>,
        listener: Option<CommandsListener>,
    ) -> Result<Self, (String, String)> {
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
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // 自己的进程组：看门狗按组收尾，不会连带 studio 自己。
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|error| (error.to_string(), String::new()))?;
        let job = assign_job(child.id());
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ("omp has no stdin".to_string(), String::new()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ("omp has no stdout".to_string(), String::new()))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| ("omp has no stderr".to_string(), String::new()))?;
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
        let (backlog_tx, backlog_rx) = mpsc::channel();
        let pending: Arc<Mutex<HashMap<String, PendingRequest>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let limit = Arc::new(AtomicUsize::new(DEFAULT_MAX_REASSEMBLED));
        {
            let stdin = Arc::clone(&stdin);
            let limit = Arc::clone(&limit);
            let listener_cwd = cwd.to_path_buf();
            let pending = Arc::clone(&pending);
            thread::spawn(move || {
                let report_fatal = |error: String| {
                    for (_, entry) in pending.lock().drain() {
                        let _ = entry.tx.send(Err(error.clone()));
                    }
                    let _ = backlog_tx.send(Err(error));
                };
                let mut reader = BufReader::new(stdout);
                let mut decoder = FrameDecoder::with_limit(Arc::clone(&limit));
                let mut line = String::new();
                loop {
                    // 有界读行：read_line 会在换行前无限扩容，一个坏帧就能把内存吃光。
                    let max_line = limit.load(Ordering::SeqCst).saturating_add(64 * 1024);
                    match read_line_bounded(&mut reader, &mut line, max_line) {
                        Ok((0, _)) => {
                            report_fatal(if decoder.unfinished_chunk() {
                                "omp stdout ended inside an rpc_chunk sequence".into()
                            } else {
                                "omp exited".into()
                            });
                            break;
                        }
                        Ok((_, false)) => {
                            // EOF 时没有换行：半帧不是帧，不能当完整消息处理。
                            report_fatal("omp stdout ended inside a frame".into());
                            break;
                        }
                        Ok((_, true)) => {
                            let text = line.trim_end_matches(['\r', '\n']);
                            match decoder.push_line(text) {
                                Err(error) => {
                                    report_fatal(error);
                                    break;
                                }
                                Ok(None) => continue,
                                Ok(Some(frame)) => {
                                    handle_connection_frame(
                                        &stdin,
                                        listener.as_ref(),
                                        &listener_cwd,
                                        &frame,
                                    );
                                    if frame.get("type").and_then(Value::as_str) == Some("response")
                                    {
                                        let id = frame
                                            .get("id")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default();
                                        if let Some(entry) = pending.lock().remove(id) {
                                            let _ = entry.tx.send(Ok(frame));
                                        } else if backlog_tx.send(Ok(frame)).is_err() {
                                            break;
                                        }
                                    } else {
                                        // 通知帧：正在收集帧的请求各来一份（内置命令按连接串行）。
                                        for entry in pending.lock().values() {
                                            if entry.collect {
                                                let _ = entry.tx.send(Ok(frame.clone()));
                                            }
                                        }
                                        if backlog_tx.send(Ok(frame)).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            report_fatal(error.to_string());
                            break;
                        }
                    }
                }
            });
        }
        let connection = Self {
            child: Mutex::new(child),
            job: Mutex::new(job),
            stdin,
            pending,
            backlog: Mutex::new(Some(backlog_rx)),
            stderr,
            next_id: AtomicU64::new(1),
            max_frame_bytes: Mutex::new(None),
            decoder_limit: Arc::clone(&limit),
            placeholder_model: false,
        };
        if let Err(error) = connection.wait_ready() {
            // omp 因一个可用模型都没有退出时，错误文字在 stderr 里；等一小会儿让 stderr 线程读完再判断。
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                let text = connection.stderr_text();
                if no_model_exit(&text) || Instant::now() >= deadline {
                    return Err((error, text));
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
        Ok(connection)
    }

    fn stderr_text(&self) -> String {
        self.stderr.lock().clone()
    }

    fn handshake_deadline(&self) -> Instant {
        Instant::now() + READY_TIMEOUT
    }

    fn wait_ready(&self) -> Result<(), String> {
        let deadline = self.handshake_deadline();
        let ready = loop {
            let value = self.next_frame(&deadline)?;
            if value.get("type").and_then(Value::as_str) == Some("ready") {
                break value;
            }
        };
        if let Some(limit) = ready.get("maxFrameBytes").and_then(Value::as_u64) {
            *self.max_frame_bytes.lock() = Some(limit as usize);
        }
        if let Some(limit) = ready
            .get("maxReassembledFrameBytes")
            .and_then(Value::as_u64)
        {
            self.decoder_limit.store(limit as usize, Ordering::SeqCst);
        }
        let supports_v2 = ready
            .get("supportedProtocolVersions")
            .and_then(Value::as_array)
            .is_some_and(|versions| versions.iter().any(|version| version.as_u64() == Some(2)));
        let result = if supports_v2 {
            self.request(
                "negotiate_protocol",
                json!({ "protocolVersion": 2 }),
                READY_TIMEOUT,
                false,
            )
            .map(|_| ())
            .map_err(|error| error.into_message())
        } else {
            Ok(())
        };
        // 握手完的其它帧没人再读：交给一个排水线程，避免 backlog 无界增长。
        if let Some(backlog) = self.backlog.lock().take() {
            thread::spawn(move || while backlog.recv().is_ok() {});
        }
        result
    }

    fn next_frame(&self, deadline: &Instant) -> Result<Value, String> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("omp did not become ready".into());
        }
        // 握手里的帧都进 backlog（此时还没有 pending 请求）。
        let guard = self.backlog.lock();
        let Some(receiver) = guard.as_ref() else {
            return Err("service connection is already handshaken".into());
        };
        match receiver.recv_timeout(remaining) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(error),
            Err(RecvTimeoutError::Timeout) => Err("omp did not become ready".into()),
            Err(RecvTimeoutError::Disconnected) => Err("omp exited before it was ready".into()),
        }
    }

    fn request(
        &self,
        command: &str,
        params: Value,
        timeout: Duration,
        collect: bool,
    ) -> Result<(Value, Vec<Value>), RequestFailure> {
        let id = format!("req-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let mut frame = match params {
            Value::Null => Map::new(),
            Value::Object(map) => map,
            _ => {
                return Err(RequestFailure::Command(
                    "RPC params must be an object".into(),
                ))
            }
        };
        frame.insert("id".into(), Value::String(id.clone()));
        frame.insert("type".into(), Value::String(command.to_string()));
        let line = serde_json::to_string(&Value::Object(frame))
            .map_err(|error| RequestFailure::Command(error.to_string()))?;
        if let Some(limit) = *self.max_frame_bytes.lock() {
            if line.len() + 1 > limit {
                return Err(RequestFailure::Command(format!(
                    "frame is {} bytes, larger than the {limit}-byte frame limit",
                    line.len() + 1
                )));
            }
        }
        let (tx, rx) = mpsc::channel();
        self.pending
            .lock()
            .insert(id.clone(), PendingRequest { tx, collect });
        {
            let mut stdin = self.stdin.lock();
            if let Err(error) = stdin
                .write_all(line.as_bytes())
                .and_then(|_| stdin.write_all(b"\n"))
                .and_then(|_| stdin.flush())
            {
                self.pending.lock().remove(&id);
                return Err(RequestFailure::Fatal(error.to_string()));
            }
        }
        let deadline = Instant::now() + timeout;
        let mut frames = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.pending.lock().remove(&id);
                return Err(RequestFailure::Fatal(format!(
                    "omp did not answer {command} in time"
                )));
            }
            let value = match rx.recv_timeout(remaining) {
                Ok(Ok(value)) => value,
                Ok(Err(error)) => {
                    return Err(RequestFailure::Fatal(format!(
                        "{error}: {}",
                        self.stderr_text()
                    )))
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.pending.lock().remove(&id);
                    return Err(RequestFailure::Fatal(format!(
                        "omp did not answer {command} in time"
                    )));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.pending.lock().remove(&id);
                    return Err(RequestFailure::Fatal("omp exited".into()));
                }
            };
            match value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
            {
                "response" => {
                    let response_id = value.get("id").and_then(Value::as_str).unwrap_or_default();
                    if response_id != id {
                        frames.push(value);
                        continue;
                    }
                    if value
                        .get("success")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        return Ok((value.get("data").cloned().unwrap_or(Value::Null), frames));
                    }
                    return Err(RequestFailure::Command(
                        value
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("omp command failed")
                            .to_string(),
                    ));
                }
                _ => frames.push(value),
            }
        }
    }
}

enum RequestFailure {
    /// 命令失败（`success: false`）：连接还能用。
    Command(String),
    /// 连接坏了：丢掉重开。
    Fatal(String),
}

impl RequestFailure {
    fn into_message(self) -> String {
        match self {
            RequestFailure::Command(message) | RequestFailure::Fatal(message) => message,
        }
    }
}

/// 连接层对不需要应答的扩展 UI 请求的处理：交互类回 cancelled，呈现类写日志。
fn handle_connection_frame(
    stdin: &Arc<Mutex<ChildStdin>>,
    listener: Option<&CommandsListener>,
    listener_cwd: &Path,
    frame: &Value,
) {
    match frame.get("type").and_then(Value::as_str) {
        Some("available_commands_update") => {
            if let (Some(listener), Some(commands)) = (listener, frame.get("commands").cloned()) {
                listener(listener_cwd.to_path_buf(), commands);
            }
        }
        Some("extension_ui_request") => {
            let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
            if matches!(
                method,
                "select" | "confirm" | "input" | "editor" | "ask" | "form"
            ) {
                if let Some(id) = frame.get("id").and_then(Value::as_str) {
                    let reply =
                        json!({ "type": "extension_ui_response", "id": id, "cancelled": true });
                    if let Ok(line) = serde_json::to_string(&reply) {
                        let mut stdin = stdin.lock();
                        let _ = stdin
                            .write_all(line.as_bytes())
                            .and_then(|_| stdin.write_all(b"\n"))
                            .and_then(|_| stdin.flush());
                    }
                }
            } else {
                log_presentation(frame);
            }
        }
        _ => {}
    }
}

fn log_presentation(frame: &Value) {
    let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
    match method {
        "notify" => {
            let level = frame
                .get("notifyType")
                .and_then(Value::as_str)
                .unwrap_or("info");
            let message = frame.get("message").and_then(Value::as_str).unwrap_or("");
            log::info!("omp extension notify ({level}): {}", clip(message));
        }
        "setStatus" => {
            let key = frame.get("statusKey").and_then(Value::as_str).unwrap_or("");
            let text = frame
                .get("statusText")
                .and_then(Value::as_str)
                .unwrap_or("");
            log::info!("omp extension setStatus {key}: {}", clip(text));
        }
        "setWidget" => {
            let key = frame.get("widgetKey").and_then(Value::as_str).unwrap_or("");
            let lines = frame
                .get("widgetLines")
                .and_then(Value::as_array)
                .map(|lines| {
                    lines
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" | ")
                })
                .unwrap_or_default();
            log::info!("omp extension setWidget {key}: {}", clip(&lines));
        }
        _ => {}
    }
}

fn clip(text: &str) -> String {
    const MAX: usize = 200;
    if text.chars().count() > MAX {
        format!("{}…", text.chars().take(MAX).collect::<String>())
    } else {
        text.to_string()
    }
}

fn no_model_exit(stderr: &str) -> bool {
    stderr.contains("No default model selected") || stderr.contains("No models available")
}

pub(crate) fn kill_tree_handle(child: &Arc<Mutex<Child>>) {
    kill_tree(&mut child.lock());
}

pub(crate) fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    crate::process::kill_tree_bounded(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

pub fn prompt_timeout() -> Duration {
    PROMPT_TIMEOUT
}

// ---------- 帧解码：协议 v2 的 rpc_chunk 重组 ----------

struct PendingChunk {
    chunk_id: String,
    count: usize,
    byte_length: usize,
    parts: Vec<Vec<u8>>,
    received: usize,
}

/// 一行一个逻辑帧；`rpc_chunk` 序列在收齐前返回 None。
/// 读一行，最多 max 字节；返回 (读了几个字节, 是否以换行结束)。
/// EOF 时没有换行会返回 false，让调用方把半帧当错误，而不是当完整消息。
pub(crate) fn read_line_bounded(
    reader: &mut impl std::io::BufRead,
    line: &mut String,
    max: usize,
) -> std::io::Result<(usize, bool)> {
    line.clear();
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            *line = String::from_utf8_lossy(&bytes).into_owned();
            return Ok((bytes.len(), false));
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            bytes.extend_from_slice(&available[..=position]);
            reader.consume(position + 1);
            *line = String::from_utf8_lossy(&bytes).into_owned();
            return Ok((bytes.len(), true));
        }
        bytes.extend_from_slice(available);
        let taken = available.len();
        reader.consume(taken);
        if bytes.len() > max {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "frame line exceeds the limit",
            ));
        }
    }
}

pub(crate) struct FrameDecoder {
    chunk: Option<PendingChunk>,
    limit: Arc<AtomicUsize>,
    fixed_limit: Option<usize>,
}

impl FrameDecoder {
    pub fn new(max_reassembled: usize) -> Self {
        Self {
            chunk: None,
            limit: Arc::new(AtomicUsize::new(max_reassembled)),
            fixed_limit: Some(max_reassembled),
        }
    }

    pub fn with_limit(limit: Arc<AtomicUsize>) -> Self {
        Self {
            chunk: None,
            limit,
            fixed_limit: None,
        }
    }

    fn limit(&self) -> usize {
        match self.fixed_limit {
            Some(limit) => limit,
            None => self.limit.load(Ordering::SeqCst),
        }
    }

    pub fn unfinished_chunk(&self) -> bool {
        self.chunk.is_some()
    }

    pub fn push_line(&mut self, line: &str) -> Result<Option<Value>, String> {
        if line.trim().is_empty() {
            return Ok(None);
        }
        if line.len() > self.limit() {
            return Err(format!(
                "frame line exceeds the {}-byte limit",
                self.limit()
            ));
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|_| format!("frame is not valid JSON: {}", clip(line)))?;
        if value.get("type").and_then(Value::as_str) == Some("rpc_chunk") {
            return self.accept_chunk(&value);
        }
        if self.chunk.is_some() {
            return Err("an rpc_chunk sequence was interrupted by another frame".into());
        }
        if !value.is_object() {
            return Err("frame is not a JSON object".into());
        }
        if value.get("type").and_then(Value::as_str).is_none() {
            return Err("frame has no string type".into());
        }
        Ok(Some(value))
    }

    fn accept_chunk(&mut self, frame: &Value) -> Result<Option<Value>, String> {
        let chunk_id = frame
            .get("chunkId")
            .and_then(Value::as_str)
            .ok_or_else(|| "malformed rpc_chunk frame".to_string())?
            .to_string();
        let index = frame
            .get("index")
            .and_then(Value::as_u64)
            .ok_or_else(|| "malformed rpc_chunk frame".to_string())? as usize;
        let count = frame
            .get("count")
            .and_then(Value::as_u64)
            .ok_or_else(|| "malformed rpc_chunk frame".to_string())? as usize;
        let byte_length = frame
            .get("byteLength")
            .and_then(Value::as_u64)
            .ok_or_else(|| "malformed rpc_chunk frame".to_string())?
            as usize;
        let data = frame
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "malformed rpc_chunk frame".to_string())?;
        if count == 0 {
            return Err("malformed rpc_chunk frame".into());
        }
        if index == 0 {
            if self.chunk.is_some() {
                return Err(format!(
                    "rpc_chunk sequence {chunk_id} is interleaved with another"
                ));
            }
            if byte_length > self.limit() {
                return Err(format!(
                    "rpc_chunk {chunk_id} declares {byte_length} bytes, above the {}-byte limit",
                    self.limit()
                ));
            }
            self.chunk = Some(PendingChunk {
                chunk_id: chunk_id.clone(),
                count,
                byte_length,
                parts: Vec::new(),
                received: 0,
            });
        }
        {
            let pending = self
                .chunk
                .as_mut()
                .ok_or_else(|| format!("rpc_chunk {chunk_id} index {index} is out of sequence"))?;
            if pending.chunk_id != chunk_id
                || pending.count != count
                || pending.byte_length != byte_length
                || pending.parts.len() != index
            {
                return Err(format!(
                    "rpc_chunk {chunk_id} index {index} is out of sequence"
                ));
            }
            if data.len() % 4 != 0
                || !data.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/' || byte == b'='
                })
            {
                return Err(format!(
                    "rpc_chunk {chunk_id} index {index} data is not base64"
                ));
            }
            let part = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| format!("rpc_chunk {chunk_id} index {index} data is not base64"))?;
            pending.received += part.len();
            if pending.received > pending.byte_length {
                return Err(format!(
                    "rpc_chunk {chunk_id} exceeds its declared byteLength"
                ));
            }
            pending.parts.push(part);
            if pending.parts.len() < pending.count {
                return Ok(None);
            }
        }
        let pending = self.chunk.take().expect("chunk");
        if pending.received != pending.byte_length {
            return Err(format!(
                "rpc_chunk {chunk_id} is shorter than its declared byteLength"
            ));
        }
        let bytes: Vec<u8> = pending.parts.concat();
        let text = String::from_utf8(bytes)
            .map_err(|_| format!("rpc_chunk {chunk_id} is not valid UTF-8"))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|_| format!("rpc_chunk {chunk_id} is not valid JSON"))?;
        if value.get("type").and_then(Value::as_str) == Some("rpc_chunk") {
            return Err(format!("rpc_chunk {chunk_id} contains another rpc_chunk"));
        }
        Ok(Some(value))
    }
}

// ---------- 斜杠命令缓存 ----------

#[derive(Clone)]
struct CacheContext {
    app_version: String,
    omp_version: String,
    home: PathBuf,
    agent_dir: PathBuf,
    config_root: PathBuf,
}

fn cache_context(state: &AppState) -> CacheContext {
    let status = state.omp.read().clone();
    let config_dir = std::env::var("PI_CONFIG_DIR")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ".omp".into());
    CacheContext {
        app_version: state.app_version.clone(),
        omp_version: status
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        home: state.paths.home.clone(),
        agent_dir: agent_dir(state),
        config_root: state.paths.home.join(config_dir),
    }
}

fn path_entry(root: &Path, entry: &str) -> PathBuf {
    root.join(entry)
}

fn file_stamp(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis())
                .unwrap_or(0);
            format!("{modified}:{}", meta.len())
        }
        Err(_) => "-".into(),
    }
}

/// omp 为 `dir` 收集命令时读的位置（同 Electron 的 slashCommandInputs）。
fn slash_command_inputs(context: &CacheContext, dir: &Path) -> Vec<PathBuf> {
    let project = [
        ".omp",
        ".omp/config.yml",
        ".omp/settings.json",
        ".omp/commands",
        ".omp/skills",
        ".omp/extensions",
        ".omp/plugins/installed_plugins.json",
        ".omp/plugins/omp-plugins.lock.json",
        ".claude/commands",
        ".claude/skills",
        ".codex/commands",
        ".codex/skills",
        ".opencode/commands",
        ".agent/commands",
        ".agent/skills",
        ".agents/commands",
        ".agents/skills",
        ".github/skills",
        ".omp/mcp.json",
        ".omp/.mcp.json",
        "mcp.json",
        ".mcp.json",
        ".claude/mcp.json",
        ".claude/.mcp.json",
        ".cursor/mcp.json",
        ".vscode/mcp.json",
        ".gemini/settings.json",
    ]
    .iter()
    .map(|entry| path_entry(dir, entry))
    .collect::<Vec<_>>();
    let agent = [
        "config.yml",
        "config.yaml",
        "settings.json",
        "commands",
        "skills",
        "managed-skills",
        "extensions",
        "mcp.json",
        ".mcp.json",
    ]
    .iter()
    .map(|entry| path_entry(&context.agent_dir, entry))
    .collect::<Vec<_>>();
    let plugins = ["installed_plugins.json", "omp-plugins.lock.json"]
        .iter()
        .map(|entry| context.config_root.join("plugins").join(entry))
        .collect::<Vec<_>>();
    let user = [
        ".claude/commands",
        ".claude/skills",
        ".agent/commands",
        ".agent/skills",
        ".agents/commands",
        ".agents/skills",
        ".claude/mcp.json",
        ".cursor/mcp.json",
        ".gemini/settings.json",
    ]
    .iter()
    .map(|entry| path_entry(&context.home, entry))
    .collect::<Vec<_>>();
    let mut all = project;
    all.extend(agent);
    all.extend(plugins);
    all.extend(user);
    for root in [dir, context.home.as_path()] {
        if let Ok(entries) = std::fs::read_dir(root.join(".claude").join("commands")) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
                .map(|entry| entry.path())
                .take(32)
                .collect();
            dirs.sort();
            all.extend(dirs);
        }
    }
    all
}

fn slash_command_stamp(context: &CacheContext, dir: &Path) -> String {
    let mut stamp = format!("{}+{}", context.app_version, context.omp_version);
    for path in slash_command_inputs(context, dir) {
        stamp.push('|');
        stamp.push_str(&file_stamp(&path));
    }
    stamp
}

#[derive(Default)]
struct SlashCache {
    entries: HashMap<String, (String, Value)>,
    order: VecDeque<String>,
}

impl SlashCache {
    fn get(&self, key: &str, stamp: &str) -> Option<Value> {
        self.entries
            .get(key)
            .filter(|(cached, _)| cached == stamp)
            .map(|(_, commands)| commands.clone())
    }

    fn set(&mut self, key: String, stamp: String, commands: Value) {
        if self
            .entries
            .get(&key)
            .is_some_and(|(cached_stamp, cached)| cached_stamp == &stamp && cached == &commands)
        {
            return;
        }
        self.entries.insert(key.clone(), (stamp, commands));
        self.order.retain(|entry| entry != &key);
        self.order.push_back(key);
        while self.order.len() > MAX_SLASH_DIRS {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
    }
}

#[cfg(test)]
mod framing_tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_only_newline_terminated_lines_within_the_limit() {
        let mut line = String::new();
        let mut reader = Cursor::new(b"{\"type\":\"ready\"}\nnext".to_vec());
        assert_eq!(
            read_line_bounded(&mut reader, &mut line, 1024).unwrap(),
            (17, true)
        );
        assert_eq!(line, "{\"type\":\"ready\"}\n");

        let mut partial = String::new();
        let mut eof = Cursor::new(b"{\"type\":\"ready\"}".to_vec());
        assert_eq!(
            read_line_bounded(&mut eof, &mut partial, 1024).unwrap(),
            (16, false)
        );

        let mut long = String::new();
        let mut huge = Cursor::new(vec![b'x'; 64]);
        assert!(read_line_bounded(&mut huge, &mut long, 16).is_err());
    }

    #[test]
    fn rejects_frames_that_are_not_objects_with_a_string_type() {
        let mut decoder = FrameDecoder::new(4096);
        assert!(decoder.push_line("[]").is_err());
        assert!(decoder.push_line("{\"id\":\"1\"}").is_err());
        assert!(decoder
            .push_line("{\"type\":\"event\",\"event\":\"x\"}")
            .unwrap()
            .is_some());
    }
}
