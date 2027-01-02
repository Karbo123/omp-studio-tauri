// TSP 会话：伪终端里的一个交互式 omp，我们扮演 Tern 终端。
// 职责：起 pty、回 hello 和 DA1、把 o/f/t/x/b 应用到自己的文档（权威副本）、按规范回 ack 和 error 事件、
// 把应用过的消息合批推给任务层、解析 OSC（会话文件、标题、当前目录、程序状态），以及关进程树。
// 和 Electron 版 src/main/tsp/tsp-session.ts 对齐。
use std::any::Any;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, unbounded, Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex as PMutex;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};

use super::document::{ApplyResult, DocBlob, DocMessage, DocumentSnapshot, TspDocument};
use super::osc7::cwd_from_file_uri;
use super::parser::{TspStreamEvent, TspStreamParser};
use super::run_status::RunStatusMessage;

pub const TERM_NAME: &str = "omp-studio";
const DA1_REPLY: &str = "\x1b[?62;22c";
/// 光标位置报告（DSR 6n 的应答）：回左上角足够让 ConPTY 和 omp 的 `queryCursor()` 继续。
const CPR_REPLY: &str = "\x1b[1;1R";
const DEFAULT_ROWS: u16 = 40;
const BATCH_INTERVAL_MS: u64 = 16;
const HELLO_TIMEOUT_MS: u64 = 30_000;
const CLOSE_TIMEOUT_MS: u64 = 5_000;
const KILL_GRACE_MS: u64 = 2_000;
/// 子进程退出后最多再等读线程这么久把 pty 里的尾字节读完（读线程正常时几十毫秒内就 EOF）。
const EXIT_DRAIN_MS: u64 = 1_000;
const TEXT_TAIL_CHARS: usize = 4_000;
const MAX_BLOB_BYTES: usize = 16 * 1024 * 1024;

const TSP_VERSION: u64 = 1;
const TSP_DEFAULT_APC_LIMIT: u64 = 65_536;
const TSP_DEFAULT_CREDITS: u64 = 2;

const TSP_DECLARED_KINDS: [&str; 49] = [
    "col",
    "row",
    "card",
    "section",
    "rule",
    "spacer",
    "text",
    "md",
    "code",
    "diff",
    "ansi",
    "math",
    "image",
    "media",
    "web",
    "kv",
    "table",
    "tree",
    "badge",
    "kbd",
    "icon",
    "spinner",
    "shimmer",
    "elapsed",
    "progress",
    "rate",
    "list",
    "item",
    "tabs",
    "editor",
    "input",
    "button",
    "buttons",
    "menu",
    "doc",
    "status",
    "seg",
    "overlay",
    "toast",
    "rows",
    "picker",
    "prefs",
    "tool",
    "checklist",
    "agent",
    "chart",
    "meter",
    "effort",
    "shell",
];

// `jobs`（omp 19.8）：omp 在 dock 里给每个后台作业发一行 `omp.hud.job`（`ref` 是作业 id）。19.8 的作业胶囊标题只剩数量，
// 不声明时药丸和 `/jobs` 都不知道有哪些作业（shared/tsp/jobs.ts）；行本身 studio 不画（node-blank.ts）。
const TSP_TERMINAL_FEATURES: [&str; 7] = [
    "blobs",
    "settle",
    "adopt",
    "dock",
    "reduce-motion",
    "scroll",
    "jobs",
];

#[derive(Clone, Debug)]
pub struct LaunchSpec {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: HashMap<String, String>,
}

#[derive(Clone, Debug, Default)]
pub struct Appearance {
    pub dark: bool,
    pub reduce_motion: bool,
}

#[derive(Clone, Debug)]
pub struct TspSessionBatch {
    pub first_seq: u64,
    pub messages: Vec<Value>,
}

#[derive(Clone, Debug)]
pub struct TspSessionExit {
    pub exit_code: Option<i32>,
    pub closing: bool,
    pub text_tail: String,
}

pub struct TspSessionCallbacks {
    pub on_batch: Box<dyn Fn(TspSessionBatch) + Send>,
    pub on_exit: Box<dyn Fn(TspSessionExit) + Send>,
    pub on_change: Box<dyn Fn(&TspDocument, &DocMessage, &ApplyResult) + Send>,
    pub on_session_file: Box<dyn Fn(Option<String>) + Send>,
    pub on_title: Box<dyn Fn(String) + Send>,
    pub on_cwd: Box<dyn Fn(String) + Send>,
    pub on_run_status: Box<dyn Fn(RunStatusMessage) + Send>,
}

pub struct TspSessionOptions {
    pub launch: LaunchSpec,
    pub cols: u16,
    pub rows: u16,
    pub app_version: String,
    pub appearance: Appearance,
    pub callbacks: TspSessionCallbacks,
}

/// 在会话线程里读活文档：不复制整篇文档，只带回检查函数算出的值。
type ProbeFn = Box<dyn FnOnce(&TspDocument) -> Box<dyn Any + Send> + Send>;

enum Command {
    Data(Vec<u8>),
    /** 读线程读到 pty EOF：omp 的输出已经全部进来了。 */
    ReaderEof,
    /** 监视线程看到子进程退出。此时 pty 里可能还有没读完的尾字节，不能立刻收尾。 */
    ReaderClosed,
    SendEvent(Value),
    SendKeys(String),
    Resize(u16),
    SetAppearance(Appearance),
    Snapshot(Sender<(u64, DocumentSnapshot)>),
    Probe(ProbeFn, Sender<Box<dyn Any + Send>>),
    Blob(String, Sender<Option<Value>>),
    Flush(Sender<u64>),
    Close(Sender<()>),
}

pub struct TspSession {
    tx: Sender<Command>,
    pub pid: u32,
    ready: PMutex<Option<Receiver<Result<(), String>>>>,
    exited: Arc<AtomicBool>,
    exit_info: Arc<Mutex<Option<TspSessionExit>>>,
    closing: Arc<AtomicBool>,
    /// 会话线程在退出边界一次交付的最后一帧（不再走命令通道：那时会话线程已经不在收命令）。
    final_delivery: Mutex<Option<FinalDelivery>>,
}

/// 退出边界交付的最后一帧：序号、文档和它引用的 blob 字节。
#[derive(Clone)]
pub struct FinalDelivery {
    pub seq: u64,
    pub document: DocumentSnapshot,
    pub blobs: HashMap<String, DocBlob>,
}

impl TspSession {
    pub fn start(options: TspSessionOptions) -> Result<Arc<Self>, String> {
        let rows = if options.rows == 0 {
            DEFAULT_ROWS
        } else {
            options.rows
        };
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols: options.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| format!("openpty failed: {error}"))?;

        crate::startup_gate::spawns_ready();
        let mut command = CommandBuilder::new(&options.launch.command);
        command.args(&options.launch.args);
        command.cwd(&options.launch.cwd);
        for (key, value) in &options.launch.env {
            command.env(key, value);
        }
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| format!("spawn omp failed: {error}"))?;
        let pid = child.process_id().unwrap_or_default();
        let job = assign_to_own_job(pid);
        drop(pair.slave);
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| format!("pty reader failed: {error}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| format!("pty writer failed: {error}"))?;

        let (tx, rx) = unbounded::<Command>();
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        let exited = Arc::new(AtomicBool::new(false));
        let exit_info = Arc::new(Mutex::new(None));
        let closing = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(child));

        // 读线程：pty 字节 → 会话线程；EOF 后告诉会话线程。
        let reader_tx = tx.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(length) => {
                        if reader_tx
                            .send(Command::Data(buffer[..length].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(error) => {
                        log::debug!("tsp reader stopped: {error}");
                        break;
                    }
                }
            }
            let _ = reader_tx.send(Command::ReaderEof);
        });

        // 监视线程：轮询子进程退出，通知会话线程。
        let monitor_tx = tx.clone();
        let monitor_child = Arc::clone(&child);
        let monitor_exited = Arc::clone(&exited);
        let monitor_info = Arc::clone(&exit_info);
        let monitor_closing = Arc::clone(&closing);
        std::thread::spawn(move || {
            let code = loop {
                std::thread::sleep(Duration::from_millis(50));
                let mut guard = monitor_child
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                match guard.try_wait() {
                    Ok(Some(status)) => break Some(status.exit_code() as i32),
                    Ok(None) => continue,
                    Err(error) => {
                        log::warn!("tsp child try_wait failed: {error}");
                        break None;
                    }
                }
            };
            let info = TspSessionExit {
                exit_code: code,
                closing: monitor_closing.load(Ordering::SeqCst),
                text_tail: String::new(),
            };
            if let Ok(mut slot) = monitor_info.lock() {
                *slot = Some(info);
            }
            monitor_exited.store(true, Ordering::SeqCst);
            let _ = monitor_tx.send(Command::ReaderClosed);
        });

        let session = Arc::new(Self {
            tx: tx.clone(),
            pid,
            ready: PMutex::new(Some(ready_rx)),
            exited: Arc::clone(&exited),
            exit_info: Arc::clone(&exit_info),
            closing: Arc::clone(&closing),
            final_delivery: Mutex::new(None),
        });

        let session_thread = Arc::clone(&session);
        std::thread::spawn(move || {
            let mut inner = SessionInner::new(
                options,
                rx,
                ready_tx,
                writer,
                pair.master,
                child,
                session_thread,
                job,
            );
            inner.run();
        });

        Ok(session)
    }

    /// hello 已回复；进程在此之前退出或握手超时时 Err。
    pub fn ready(&self) -> Result<(), String> {
        let receiver = self.ready.lock().take();
        match receiver {
            Some(receiver) => receiver
                .recv_timeout(Duration::from_millis(HELLO_TIMEOUT_MS + 1_000))
                .map_err(|_| {
                    "omp did not start the TSP handshake (no hello query was received)".to_string()
                })?,
            None => Ok(()),
        }
    }

    pub fn send_event(&self, event: Value) {
        let _ = self.tx.send(Command::SendEvent(event));
    }

    pub fn send_keys(&self, data: String) {
        let _ = self.tx.send(Command::SendKeys(data));
    }

    pub fn resize(&self, cols: u16) {
        let _ = self.tx.send(Command::Resize(cols));
    }

    pub fn set_appearance(&self, appearance: Appearance) {
        let _ = self.tx.send(Command::SetAppearance(appearance));
    }

    pub fn snapshot(&self) -> Result<(u64, DocumentSnapshot), String> {
        let (tx, rx) = bounded(1);
        self.tx
            .send(Command::Snapshot(tx))
            .map_err(|_| "the omp process has exited".to_string())?;
        // 命令和 pty 数据走同一条队列：重放 / 大输出期间队列里全是 Data，Snapshot 排在后面，
        // 5 秒的旧上限会让快照在忙的时候超时。渲染进程重拉快照失败后会丢掉拉取期间攒的批次，
        // 于是下一批又是空档、再拉、再超时——画面会一直停在旧文档（参考版是同步快照，不会失败）。
        rx.recv_timeout(Duration::from_secs(30)).map_err(|_| {
            log::warn!("tsp snapshot timed out: the session thread is still draining its input");
            "tsp snapshot timed out".to_string()
        })
    }

    /// 在会话线程里对活文档跑一次检查（不复制整篇文档）。
    pub fn probe<T: Send + 'static>(
        &self,
        check: impl FnOnce(&TspDocument) -> T + Send + 'static,
    ) -> Result<T, String> {
        let (tx, rx) = bounded(1);
        self.tx
            .send(Command::Probe(
                Box::new(move |doc| Box::new(check(doc))),
                tx,
            ))
            .map_err(|_| "the omp process has exited".to_string())?;
        // 同 snapshot：探针也排在 pty 数据后面，忙的时候 5 秒不够（见 snapshot 的注释）。
        let value = rx
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| "tsp document probe timed out".to_string())?;
        value
            .downcast::<T>()
            .map(|value| *value)
            .map_err(|_| "tsp document probe returned an unexpected type".to_string())
    }

    /// 每 25ms 对活文档跑一次检查，直到它给出值；超时返回 `timeout_message`。
    pub fn wait_for<T: Send + 'static>(
        &self,
        check: impl Fn(&TspDocument) -> Option<T> + Send + Sync + 'static,
        timeout: Duration,
        timeout_message: &str,
    ) -> Result<T, String> {
        let check = Arc::new(check);
        let deadline = Instant::now() + timeout;
        loop {
            let probe = Arc::clone(&check);
            if let Some(value) = self.probe(move |doc| probe(doc))? {
                return Ok(value);
            }
            if Instant::now() >= deadline {
                return Err(timeout_message.to_string());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    pub fn blob(&self, id: String) -> Option<Value> {
        let (tx, rx) = bounded(1);
        if self.tx.send(Command::Blob(id, tx)).is_err() {
            return None;
        }
        // 同 snapshot：blob 命令和 pty 数据走同一条队列，历史会话重放 / 大输出时排在后面，
        // 2 秒的旧上限会超时返回 None，渲染进程把图片永久停在占位卡片。
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(value) => value,
            Err(_) => {
                log::warn!("tsp blob timed out: the session thread is still draining its input");
                None
            }
        }
    }

    /// 先推掉攒着的批次，再返回最后一条的序号。
    pub fn flushed_seq(&self) -> u64 {
        let (tx, rx) = bounded(1);
        if self.tx.send(Command::Flush(tx)).is_err() {
            return 0;
        }
        rx.recv_timeout(Duration::from_secs(2)).unwrap_or(0)
    }

    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    pub fn exit_info(&self) -> Option<TspSessionExit> {
        self.exit_info.lock().ok().and_then(|info| info.clone())
    }

    /// 会话线程在退出边界交付的最后一帧；还没退出（或已经取过）时为 None。
    pub fn take_final(&self) -> Option<FinalDelivery> {
        self.final_delivery
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// 结束进程树并等它退出。可重复调用。
    pub fn close(&self, timeout: Duration) {
        if self.exited.load(Ordering::SeqCst) {
            return;
        }
        self.closing.store(true, Ordering::SeqCst);
        let (tx, rx) = bounded(1);
        if self.tx.send(Command::Close(tx)).is_err() {
            return;
        }
        let _ = rx.recv_timeout(timeout + Duration::from_secs(1));
    }
}

/// 退出收尾：监视线程看到进程退出后，还要等读线程读到 pty EOF（或超过 `EXIT_DRAIN_MS`）。
/// 进程退出不等于输出结束：pty 缓冲和命令通道里可能还有没处理完的尾帧，提前 `finish_exit` 会把它们丢掉。
#[derive(Default)]
struct ExitDrain {
    seen_at: Option<Instant>,
    eof: bool,
}

impl ExitDrain {
    fn process_exited(&mut self, at: Instant) {
        self.seen_at.get_or_insert(at);
    }

    fn reader_eof(&mut self) {
        self.eof = true;
    }

    fn ready(&self, now: Instant) -> bool {
        self.seen_at.is_some_and(|at| {
            self.eof || now.saturating_duration_since(at) >= Duration::from_millis(EXIT_DRAIN_MS)
        })
    }
}

#[cfg(windows)]
type JobGuard = JobHandle;
#[cfg(not(windows))]
type JobGuard = ();

struct SessionInner {
    options: TspSessionOptions,
    rx: Receiver<Command>,
    ready_tx: Option<Sender<Result<(), String>>>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    session: Arc<TspSession>,
    parser: TspStreamParser,
    doc: TspDocument,
    seq: u64,
    pending: Vec<DocMessage>,
    acks: HashMap<String, i64>,
    hello_timer: Instant,
    hello_seen: bool,
    closing: bool,
    has_exited: bool,
    cols: u16,
    appearance: Appearance,
    text_tail: String,
    last_flush: Instant,
    exit_reported: bool,
    /// 退出收尾：进程退出后等读线程 EOF（有上限）再交付最后一帧。
    exit_drain: ExitDrain,
    events: std::sync::Arc<std::sync::Mutex<Vec<TspStreamEvent>>>,
    job: Option<JobGuard>,
}

impl SessionInner {
    fn new(
        options: TspSessionOptions,
        rx: Receiver<Command>,
        ready_tx: Sender<Result<(), String>>,
        writer: Box<dyn Write + Send>,
        master: Box<dyn MasterPty + Send>,
        child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
        session: Arc<TspSession>,
        job: Option<JobGuard>,
    ) -> Self {
        let cols = options.cols;
        let appearance = options.appearance.clone();
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<TspStreamEvent>::new()));
        let sink = std::sync::Arc::clone(&events);
        let parser = TspStreamParser::new(move |event| {
            sink.lock().unwrap().push(event);
        });
        Self {
            options,
            rx,
            ready_tx: Some(ready_tx),
            writer,
            master,
            child,
            session,
            parser,
            doc: TspDocument::new(),
            seq: 0,
            pending: Vec::new(),
            acks: HashMap::new(),
            hello_timer: Instant::now(),
            hello_seen: false,
            closing: false,
            has_exited: false,
            cols,
            appearance,
            text_tail: String::new(),
            last_flush: Instant::now(),
            exit_reported: false,
            exit_drain: ExitDrain::default(),
            events,
            job,
        }
    }

    fn run(&mut self) {
        loop {
            let timeout = if self.pending.is_empty() {
                Duration::from_millis(250)
            } else {
                let elapsed = self.last_flush.elapsed().as_millis() as u64;
                Duration::from_millis(BATCH_INTERVAL_MS.saturating_sub(elapsed).max(1))
            };
            match self.rx.recv_timeout(timeout) {
                Ok(command) => {
                    if self.handle(command) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.finish_exit();
                    return;
                }
            }
            if !self.pending.is_empty()
                && self.last_flush.elapsed().as_millis() as u64 >= BATCH_INTERVAL_MS
            {
                self.flush();
            }
            if !self.hello_seen
                && self.hello_timer.elapsed() > Duration::from_millis(HELLO_TIMEOUT_MS)
            {
                self.ready_error(
                    "omp did not start the TSP handshake (no hello query was received)",
                );
            }
            if self.exit_drain.ready(Instant::now()) {
                if !self.exit_drain.eof {
                    log::debug!(
                        "tsp session: pty reader did not reach EOF within {EXIT_DRAIN_MS}ms after the process exited"
                    );
                }
                self.finish_exit();
                return;
            }
            if self.has_exited {
                self.finish_exit();
                return;
            }
        }
    }

    fn handle(&mut self, command: Command) -> bool {
        match command {
            Command::Data(bytes) => {
                self.on_data(&bytes);
                false
            }
            Command::ReaderEof => {
                self.exit_drain.reader_eof();
                false
            }
            Command::ReaderClosed => {
                // 监视线程看到子进程退出。pty 里可能还有没读完的尾帧和 text_tail：
                // 先记下时刻，由 run() 的收尾检查等读线程 EOF（最多 EXIT_DRAIN_MS）。
                if self.session.has_exited() {
                    self.exit_drain.process_exited(Instant::now());
                }
                false
            }
            Command::SendEvent(event) => {
                self.safe_event(&event);
                false
            }
            Command::SendKeys(keys) => {
                self.safe_send(&keys);
                false
            }
            Command::Resize(cols) => {
                if cols != self.cols && !self.has_exited {
                    self.cols = cols;
                    let _ = self.master.resize(PtySize {
                        rows: DEFAULT_ROWS,
                        cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    });
                    if self.hello_seen {
                        self.safe_event(&json!({ "ev": "resize", "cols": cols }));
                    }
                }
                false
            }
            Command::SetAppearance(next) => {
                let previous = self.appearance.clone();
                self.appearance = next.clone();
                if !self.has_exited && self.hello_seen {
                    if next.dark != previous.dark {
                        self.safe_event(&json!({ "ev": "theme", "dark": next.dark }));
                    }
                    if next.reduce_motion != previous.reduce_motion {
                        self.safe_event(&json!({ "ev": "motion", "reduce": next.reduce_motion }));
                    }
                }
                false
            }
            Command::Snapshot(reply) => {
                self.flush();
                let _ = reply.send((self.seq, self.doc.snapshot()));
                false
            }
            Command::Probe(check, reply) => {
                let _ = reply.send(check(&self.doc));
                false
            }
            Command::Blob(id, reply) => {
                let value = self.doc.blob(&id).map(|blob| {
                    json!({
                        "id": id.to_lowercase(),
                        "mime": blob.mime,
                        "data": blob.data,
                    })
                });
                let _ = reply.send(value);
                false
            }
            Command::Flush(reply) => {
                self.flush();
                let _ = reply.send(self.seq);
                false
            }
            Command::Close(reply) => {
                self.close_process();
                let _ = reply.send(());
                false
            }
        }
    }

    fn on_data(&mut self, bytes: &[u8]) {
        self.parser.write(bytes);
        self.drain_events();
        let acks: Vec<(String, i64)> = self.acks.drain().collect();
        for (sf, s) in acks {
            self.safe_event(&json!({ "ev": "ack", "sf": sf, "s": s }));
        }
    }

    fn drain_events(&mut self) {
        let events: Vec<TspStreamEvent> = self
            .events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .drain(..)
            .collect();
        for event in events {
            self.on_stream(event);
        }
    }

    fn on_stream(&mut self, event: TspStreamEvent) {
        match event {
            TspStreamEvent::Tsp { verb, params, body } => self.on_tsp(&verb, params, &body),
            TspStreamEvent::ChunkDropped {
                verb,
                chunk,
                reason,
            } => {
                self.safe_event(&json!({
                    "ev": "error",
                    "msg": format!(
                        "chunked {verb} message c={chunk} dropped: {}",
                        if reason == "over-limit" { "over 25165824 bytes" } else { "interrupted" }
                    ),
                }));
            }
            TspStreamEvent::Da1 => self.safe_send(DA1_REPLY),
            TspStreamEvent::CursorPositionQuery => self.safe_send(CPR_REPLY),
            TspStreamEvent::UserVar { name, value } => {
                if name == "omp_session_file" {
                    (self.options.callbacks.on_session_file)(if value.is_empty() {
                        None
                    } else {
                        Some(value)
                    });
                }
            }
            TspStreamEvent::Title { title } => (self.options.callbacks.on_title)(title),
            TspStreamEvent::Cwd { uri } => match cwd_from_file_uri(&uri, cfg!(windows)) {
                Some(cwd) => (self.options.callbacks.on_cwd)(cwd),
                None => log::warn!("tsp session: unrecognised OSC 7 uri"),
            },
            TspStreamEvent::RunStatus(status) => (self.options.callbacks.on_run_status)(status),
            TspStreamEvent::Text(text) => {
                self.text_tail.push_str(&text);
                if self.text_tail.chars().count() > TEXT_TAIL_CHARS {
                    let keep: String = self
                        .text_tail
                        .chars()
                        .rev()
                        .take(TEXT_TAIL_CHARS)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    self.text_tail = keep;
                }
            }
        }
    }

    fn on_tsp(&mut self, verb: &str, params: HashMap<String, String>, body: &str) {
        if verb == "b" {
            self.blob(&params, body);
            return;
        }
        if !matches!(verb, "q" | "o" | "f" | "x") {
            return;
        }
        let json: Value = match serde_json::from_str(body) {
            Ok(value) => value,
            Err(error) => {
                self.safe_event(
                    &json!({ "ev": "error", "msg": format!("malformed {verb} body: {error}") }),
                );
                return;
            }
        };
        let Some(object) = json.as_object() else {
            self.safe_event(
                &json!({ "ev": "error", "msg": format!("malformed {verb} body: not an object") }),
            );
            return;
        };
        match verb {
            "q" => self.query(object),
            "o" => {
                let id = object.get("id").and_then(Value::as_str).unwrap_or_default();
                let mode = object
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if id.is_empty() {
                    return self.reject("o", "an o message needs an id");
                }
                if mode != "inline" && mode != "screen" {
                    return self.reject("o", &format!("unknown mode {mode}"));
                }
                self.apply(DocMessage::Open(json));
            }
            "f" => self.apply(DocMessage::Frame(json)),
            "x" => {
                if object
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .is_empty()
                {
                    return self.reject("x", "an x message needs an id");
                }
                self.apply(DocMessage::Close(json));
            }
            _ => {}
        }
    }

    fn blob(&mut self, params: &HashMap<String, String>, body: &str) {
        let id = params.get("id").cloned().unwrap_or_default();
        if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return self.reject("b", "a blob needs a sha256 hex id");
        }
        if body.len() % 4 != 0
            || !body.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/' || byte == b'='
            })
        {
            return self.reject("b", "blob is not valid base64");
        }
        use base64::Engine;
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(body) else {
            return self.reject("b", "blob is not valid base64");
        };
        if bytes.len() > MAX_BLOB_BYTES {
            return self.reject("b", "blob is larger than 16 MiB");
        }
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(&bytes);
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        if hex != id.to_lowercase() {
            return self.reject("b", "blob bytes do not match its id");
        }
        let mime = params.get("mime").cloned();
        self.apply(DocMessage::Blob {
            id: id.to_lowercase(),
            mime,
            data: body.to_string(),
        });
    }

    fn reject(&mut self, verb: &str, msg: &str) {
        log::warn!("tsp session: message rejected: {verb} {msg}");
        self.safe_event(&json!({ "ev": "error", "msg": msg }));
    }

    fn apply(&mut self, message: DocMessage) {
        let result = self.doc.apply(&message);
        self.seq += 1;
        if let DocMessage::Frame(body) = &message {
            let sf = body.get("sf").and_then(Value::as_str).map(str::to_owned);
            let s = body.get("s").and_then(Value::as_i64);
            if let (Some(sf), Some(s)) = (&sf, s) {
                let entry = self.acks.entry(sf.clone()).or_insert(0);
                *entry = (*entry).max(s);
            }
            for error in &result.errors {
                let mut payload = json!({ "ev": "error", "msg": error.msg });
                if let Some(sf) = &sf {
                    payload["sf"] = json!(sf);
                }
                if let Some(s) = s {
                    payload["s"] = json!(s);
                }
                if error.op >= 0 {
                    payload["op"] = json!(error.op);
                }
                self.safe_event(&payload);
            }
        } else {
            for error in &result.errors {
                self.safe_event(&json!({ "ev": "error", "msg": error.msg }));
            }
        }
        (self.options.callbacks.on_change)(&self.doc, &message, &result);
        self.pending.push(message);
        if self.pending.len() == 1 {
            self.last_flush = Instant::now();
        }
    }

    fn query(&mut self, query: &serde_json::Map<String, Value>) {
        match query.get("q").and_then(Value::as_str) {
            Some("hello") => {
                let versions = query.get("v").and_then(Value::as_array);
                let has_version = versions
                    .map(|list| list.iter().any(|value| value.as_u64() == Some(TSP_VERSION)))
                    .unwrap_or(false);
                if !has_version {
                    log::warn!("tsp session: hello does not list protocol version 1");
                    return;
                }
                let reply = json!({
                    "r": "hello",
                    "v": TSP_VERSION,
                    "term": TERM_NAME,
                    "ver": self.options.app_version,
                    "kinds": TSP_DECLARED_KINDS.as_slice(),
                    "features": TSP_TERMINAL_FEATURES.as_slice(),
                    "apc": TSP_DEFAULT_APC_LIMIT,
                    "credits": TSP_DEFAULT_CREDITS,
                    "cols": self.cols,
                    "dark": self.appearance.dark,
                    "reduceMotion": self.appearance.reduce_motion,
                    "hour12": hour12(),
                });
                self.send_reply(reply);
                if !self.hello_seen {
                    self.hello_seen = true;
                    if let Some(tx) = self.ready_tx.take() {
                        let _ = tx.send(Ok(()));
                    }
                }
            }
            Some("blobs") => {
                let ids = query
                    .get("ids")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let have: Vec<String> = ids
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| self.doc.blob(id).is_some())
                    .map(str::to_owned)
                    .collect();
                self.send_reply(json!({ "r": "blobs", "have": have }));
            }
            _ => {}
        }
    }

    fn send_reply(&mut self, reply: Value) {
        let json = escape_c1(&serde_json::to_string(&reply).unwrap_or_default());
        self.safe_send(&format!("\x1b_tsp;r;{json}\x1b\\"));
    }

    fn safe_event(&mut self, event: &Value) {
        let json = escape_c1(&serde_json::to_string(event).unwrap_or_default());
        self.safe_send(&format!("\x1b_tsp;e;{json}\x1b\\"));
    }

    fn safe_send(&mut self, data: &str) {
        if self.has_exited {
            return;
        }
        if let Err(error) = self.writer.write_all(data.as_bytes()) {
            log::warn!("tsp session: write to pty failed: {error}");
        }
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let messages = std::mem::take(&mut self.pending);
        let first_seq = self.seq + 1 - messages.len() as u64;
        let values: Vec<Value> = messages.iter().map(DocMessage::to_json).collect();
        (self.options.callbacks.on_batch)(TspSessionBatch {
            first_seq,
            messages: values,
        });
        self.last_flush = Instant::now();
    }

    fn close_process(&mut self) {
        if self.has_exited {
            return;
        }
        self.closing = true;
        // Windows: omp 的共享 __omp_worker_daemon 用 CREATE_BREAKAWAY_FROM_JOB 脱离本 Job；
        // 用 TerminateJobObject 收本会话及其 Job 内子进程，避免 taskkill /T 按 PPID 连带杀掉共享 daemon。
        #[cfg(windows)]
        let job_terminated = self.job.as_ref().is_some_and(JobHandle::terminate);
        #[cfg(not(windows))]
        let job_terminated = false;
        if !job_terminated {
            kill_tree(self.session.pid);
        }
        let deadline = Instant::now() + Duration::from_millis(CLOSE_TIMEOUT_MS);
        while Instant::now() < deadline && !self.session.has_exited() {
            std::thread::sleep(Duration::from_millis(20));
        }
        if !self.session.has_exited() {
            // 只在 kill 的那一刻握住 child：监视线程要靠它 try_wait 才能算出进程已退出。
            {
                let mut child = self
                    .child
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                let _ = child.kill();
            }
            let grace = Instant::now() + Duration::from_millis(KILL_GRACE_MS);
            while Instant::now() < grace && !self.session.has_exited() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        if !self.session.has_exited() {
            log::warn!(
                "tsp session: omp did not report exit after being killed: pid {}",
                self.session.pid
            );
            self.finish_exit();
            return;
        }
        // 进程已经没了，但 kill 之后 pty 缓冲里可能还有收尾消息：在会话线程上把通道里剩下的
        // 数据和读线程的 EOF 收完再交付最后一帧，最多等 EXIT_DRAIN_MS。
        let deadline = Instant::now() + Duration::from_millis(EXIT_DRAIN_MS);
        while !self.exit_drain.eof {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.rx.recv_timeout(remaining) {
                Ok(Command::Data(bytes)) => self.on_data(&bytes),
                Ok(Command::ReaderEof) => self.exit_drain.reader_eof(),
                // close 期间不再处理其它命令；等它们的调用方会超时或断开。
                Ok(_) => {}
                Err(_) => break,
            }
        }
        self.finish_exit();
    }

    fn finish_exit(&mut self) {
        if self.exit_reported {
            return;
        }
        self.exit_reported = true;
        self.has_exited = true;
        self.flush();
        // 先把最后一帧交给 runner，再走退出回调：回调里再向这个会话发命令只会超时（会话线程就是自己）。
        let document = self.doc.snapshot();
        let blobs: HashMap<String, DocBlob> = document
            .blob_ids
            .iter()
            .filter_map(|id| self.doc.blob(id).cloned().map(|blob| (id.clone(), blob)))
            .collect();
        if let Ok(mut slot) = self.session.final_delivery.lock() {
            *slot = Some(FinalDelivery {
                seq: self.seq,
                document,
                blobs,
            });
        }
        let mut exit = self.session.exit_info().unwrap_or(TspSessionExit {
            exit_code: None,
            closing: self.closing,
            text_tail: String::new(),
        });
        exit.closing = self.closing;
        exit.text_tail = self.text_tail.clone();
        if !self.hello_seen {
            if let Some(tx) = self.ready_tx.take() {
                let _ = tx.send(Err(format!(
                    "omp exited with {} before the TSP handshake",
                    exit.exit_code
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "unknown status".into())
                )));
            }
        }
        (self.options.callbacks.on_exit)(exit);
    }

    fn ready_error(&mut self, message: &str) {
        if let Some(tx) = self.ready_tx.take() {
            let _ = tx.send(Err(message.to_string()));
        }
        // 握手前 omp 在自家终端里打印的提示（模型未配置、启动向导、启动报错）是这类超时唯一的线索。
        let tail = self.text_tail.trim();
        if tail.is_empty() {
            log::warn!("tsp session: {message}");
        } else {
            let tail: String = tail
                .chars()
                .rev()
                .take(400)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            log::warn!("tsp session: {message}; pty tail: {tail}");
        }
    }
}

fn escape_c1(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for character in json.chars() {
        let code = character as u32;
        if (0x80..=0x9f).contains(&code) {
            out.push_str(&format!("\\u{code:04x}"));
        } else {
            out.push(character);
        }
    }
    out
}

fn hour12() -> bool {
    // en-US 等使用 12 小时制的系统；omp 只用它决定状态行时间怎么写。
    let locale = std::env::var("LANG")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if locale.starts_with("zh") || locale.starts_with("ja") || locale.starts_with("de") {
        return false;
    }
    true
}

/// `ps -A -o pid=,ppid=,pgid=` 的一行（POSIX `kill_tree` 查进程树用）。
#[cfg(any(not(windows), test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PsRow {
    pid: u32,
    ppid: u32,
    pgid: u32,
}

/// 解析 ps 表：每行三个整数，空白数量不定；格式不对的行跳过。
#[cfg(any(not(windows), test))]
fn parse_ps_table(output: &str) -> Vec<PsRow> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?.parse().ok()?;
            let ppid = parts.next()?.parse().ok()?;
            let pgid = parts.next()?.parse().ok()?;
            if parts.next().is_some() {
                return None;
            }
            Some(PsRow { pid, ppid, pgid })
        })
        .collect()
}

/// root 自己、按父子关系的所有后代、以及 root 开的进程组里的成员（连同它们的后代）。
/// root 不是组长时不碰它所在的组（可能是主进程自己的组）；pid <= 1 和 self_pid 不杀。
#[cfg(any(not(windows), test))]
fn collect_tree_pids(rows: &[PsRow], root: u32, self_pid: u32) -> Vec<u32> {
    if root <= 1 || root == self_pid {
        return Vec::new();
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for row in rows {
        children.entry(row.ppid).or_default().push(row.pid);
    }
    fn add_with_descendants(
        start: u32,
        children: &HashMap<u32, Vec<u32>>,
        found: &mut std::collections::HashSet<u32>,
    ) {
        let mut stack = vec![start];
        while let Some(next) = stack.pop() {
            if !found.insert(next) {
                continue;
            }
            if let Some(kids) = children.get(&next) {
                stack.extend(kids);
            }
        }
    }
    let mut found = std::collections::HashSet::new();
    add_with_descendants(root, &children, &mut found);
    for row in rows {
        if row.pgid == root {
            add_with_descendants(row.pid, &children, &mut found);
        }
    }
    let mut pids: Vec<u32> = found
        .into_iter()
        .filter(|pid| *pid > 1 && *pid != self_pid)
        .collect();
    pids.sort_unstable();
    pids
}

pub fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    crate::process::kill_tree_bounded(pid);
    #[cfg(not(windows))]
    {
        // 参考版 platform/posix/process-tree.ts：先列全表，再 SIGKILL 整棵树（根进程最后杀）。
        let self_pid = std::process::id();
        if pid == self_pid {
            return;
        }
        let rows = std::process::Command::new("/bin/ps")
            .args(["-A", "-o", "pid=,ppid=,pgid="])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| parse_ps_table(&String::from_utf8_lossy(&output.stdout)))
            .unwrap_or_default();
        let mut pids = if rows.is_empty() {
            vec![pid]
        } else {
            collect_tree_pids(&rows, pid, self_pid)
        };
        if pids.is_empty() {
            pids.push(pid);
        }
        if let Some(index) = pids.iter().position(|target| *target == pid) {
            pids.swap_remove(index);
            pids.push(pid);
        }
        for target in pids {
            // ESRCH 等错误忽略：进程可能刚好自己退出。
            unsafe {
                libc::kill(target as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

/// POSIX：给子进程的进程组起看门狗（主进程被强杀时由它回收整组）。
#[cfg(unix)]
pub fn assign_to_own_job(pid: u32) -> Option<()> {
    crate::process::start_watchdog(pid)
}

/// 把子进程放进它自己的 KILL_ON_JOB_CLOSE Job（主进程被强杀时由系统回收）。
#[cfg(windows)]
pub fn assign_to_own_job(pid: u32) -> Option<JobHandle> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

    unsafe {
        let job = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // BREAKAWAY_OK: omp 的共享 daemon 用 CREATE_BREAKAWAY_FROM_JOB 脱离本 Job，
        // 这样关闭一个会话 / 终端不会带走其他会话共用的 daemon。
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        let _ = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid).ok()?;
        let assigned = AssignProcessToJobObject(job, process).is_ok();
        let _ = CloseHandle(process);
        if !assigned {
            let _ = CloseHandle(job);
            return None;
        }
        Some(JobHandle { job })
    }
}

#[cfg(windows)]
pub struct JobHandle {
    job: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for JobHandle {}

#[cfg(windows)]
impl JobHandle {
    /// 结束 Job 里的全部进程；已脱离 Job 的子进程（如 omp 共享 daemon）不受影响。
    pub fn terminate(&self) -> bool {
        use windows::Win32::System::JobObjects::TerminateJobObject;
        unsafe { TerminateJobObject(self.job, 1).is_ok() }
    }
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.job);
        }
    }
}

#[cfg(not(any(windows, unix)))]
pub fn assign_to_own_job(_pid: u32) -> Option<()> {
    None
}

impl DocMessage {
    pub fn to_json(&self) -> Value {
        match self {
            DocMessage::Open(body) => json!({ "verb": "o", "body": body }),
            DocMessage::Frame(body) => json!({ "verb": "f", "body": body }),
            DocMessage::Close(body) => json!({ "verb": "x", "body": body }),
            DocMessage::Blob { id, mime, data } => json!({
                "verb": "b",
                "id": id,
                "mime": mime,
                "data": data,
            }),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// 进程退出不等于输出结束：读线程没 EOF 前不能收尾（否则 pty 缓冲和通道里的尾帧被丢），
    /// 但也不能无限等（读线程可能一直等不到 EOF）。
    #[test]
    fn exit_finishes_only_after_reader_eof_or_the_grace() {
        let t0 = Instant::now();
        let mut drain = ExitDrain::default();
        assert!(!drain.ready(t0), "process still running: keep waiting");
        drain.process_exited(t0);
        assert!(
            !drain.ready(t0 + Duration::from_millis(10)),
            "process exited but the reader is still open: keep draining"
        );
        assert!(!drain.ready(t0 + Duration::from_millis(EXIT_DRAIN_MS - 1)));
        assert!(
            drain.ready(t0 + Duration::from_millis(EXIT_DRAIN_MS)),
            "grace expired: finish"
        );
        let mut eof = ExitDrain::default();
        eof.process_exited(t0);
        eof.reader_eof();
        assert!(eof.ready(t0), "reader reached EOF: finish at once");
    }

    #[test]
    fn ps_table_and_tree_collection_match_the_reference() {
        let table = "  100   1 100\n101 100 100\n102 100 100\n103 101 100\n200 1 100\n201 200 100\n300 1 300\n";
        let rows = parse_ps_table(table);
        assert_eq!(rows.len(), 7);
        let tree = collect_tree_pids(&rows, 100, 999);
        assert_eq!(tree, vec![100, 101, 102, 103, 200, 201]);
        let other = collect_tree_pids(&rows, 300, 999);
        assert_eq!(other, vec![300]);
        assert!(collect_tree_pids(&rows, 1, 999).is_empty());
        assert!(collect_tree_pids(&rows, 100, 100).is_empty());
        assert!(parse_ps_table("bad\n\n  1 2\n").is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn terminating_the_job_kills_the_child() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let mut child = Command::new("cmd")
            .args(["/d", "/s", "/c", "ping", "-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .expect("spawn ping");
        let job = assign_to_own_job(child.id()).expect("assign job");
        assert!(job.terminate(), "TerminateJobObject should succeed");
        for _ in 0..100 {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(error) => panic!("waiting for the child failed: {error}"),
            }
        }
        let _ = child.kill();
        panic!("terminating the job did not kill the child");
    }

    #[cfg(windows)]
    #[test]
    fn closing_the_job_kills_the_child() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        // 30 秒的 ping 保证断言期间子进程还活着；Job 句柄关闭后由系统立刻杀掉。
        let mut child = Command::new("cmd")
            .args(["/d", "/s", "/c", "ping", "-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .expect("spawn ping");
        let job = assign_to_own_job(child.id()).expect("assign job");
        drop(job);
        for _ in 0..100 {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(error) => panic!("waiting for the child failed: {error}"),
            }
        }
        let _ = child.kill();
        panic!("closing the job did not kill the child");
    }
}
