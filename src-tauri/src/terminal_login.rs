// 应用内终端登录：起一个临时的交互式 omp（TSP），发 `/login <provider>`，把 omp 画出的登录窗经
// TERMINAL_LOGIN_ID 的 TSP 通道交给渲染进程；登录结束就关进程。凭据由 omp 自己写进 agent 目录。
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::events;
use crate::state::AppState;
use crate::tsp::composer::find_composer_editor;
use crate::tsp::document::TspDocument;
use crate::tsp::login_flow::{derive_login_flow, LoginFlow};
use crate::tsp::session::{
    Appearance, LaunchSpec, TspSession, TspSessionBatch, TspSessionCallbacks, TspSessionExit,
    TspSessionOptions,
};

pub const LOGIN_TASK_ID: &str = "terminal-login";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const COMPOSER_TIMEOUT: Duration = Duration::from_secs(30);
const RESULT_GRACE: Duration = Duration::from_millis(1_500);
const TAIL_LINES: usize = 4;
const LOGIN_CANCELLED: &str = "cancelled";
/// 之前那些进程占用的序号：新进程的批次从这之后编号，渲染进程手里的旧镜像会因此发现丢了帧、重新拉快照。
static SEQ_BASE: AtomicU64 = AtomicU64::new(0);

pub struct LoginOutcome {
    pub ok: bool,
    pub message: String,
}

pub struct TerminalLogin {
    provider: String,
    session: Mutex<Option<Arc<TspSession>>>,
    finishing: AtomicBool,
    sent: AtomicBool,
    saw_overlay: AtomicBool,
    outcome: Mutex<Option<Sender<LoginOutcome>>>,
    seq_base: u64,
    last_seq: AtomicU64,
    grace_started: AtomicBool,
}

impl TerminalLogin {
    fn new(provider: String, outcome: Sender<LoginOutcome>, seq_base: u64) -> Arc<Self> {
        Arc::new(Self {
            provider,
            session: Mutex::new(None),
            finishing: AtomicBool::new(false),
            sent: AtomicBool::new(false),
            saw_overlay: AtomicBool::new(false),
            outcome: Mutex::new(Some(outcome)),
            seq_base,
            last_seq: AtomicU64::new(0),
            grace_started: AtomicBool::new(false),
        })
    }

    fn finished(&self) -> bool {
        self.finishing.load(Ordering::SeqCst)
    }

    fn observe(self: &Arc<Self>, document: &TspDocument) {
        if self.finished() {
            return;
        }
        let Some(session) = self.session.lock().clone() else {
            return;
        };
        if !self.sent.load(Ordering::SeqCst) {
            if let Some(editor) = find_composer_editor(document) {
                session.send_event(json!({
                    "ev": "send",
                    "sf": editor.sf,
                    "id": editor.id,
                    "text": format!("/login {}", self.provider),
                }));
                self.sent.store(true, Ordering::SeqCst);
            }
            return;
        }
        match derive_login_flow(document) {
            LoginFlow::Running => {
                self.saw_overlay.store(true, Ordering::SeqCst);
                self.grace_started.store(false, Ordering::SeqCst);
            }
            LoginFlow::Success => self.finish(true, String::new()),
            LoginFlow::Cancelled => self.finish(false, LOGIN_CANCELLED.into()),
            LoginFlow::Failed(message) => self.finish(false, message),
            LoginFlow::Idle => {
                // 登录窗开过、现在没了、也没有任何结果文字：omp 的措辞变了。等一小会儿再放弃。
                if self.saw_overlay.load(Ordering::SeqCst)
                    && !self.grace_started.swap(true, Ordering::SeqCst)
                {
                    let weak = Arc::downgrade(self);
                    thread::spawn(move || {
                        thread::sleep(RESULT_GRACE);
                        if let Some(login) = weak.upgrade() {
                            if !login.finished() {
                                login.finish(
                                    false,
                                    "omp closed the sign-in window without reporting a result"
                                        .into(),
                                );
                            }
                        }
                    });
                }
            }
        }
    }

    pub fn finish(&self, ok: bool, message: String) {
        if self.finishing.swap(true, Ordering::SeqCst) {
            return;
        }
        let session = self.session.lock().take();
        if let Some(session) = session.as_ref() {
            self.last_seq.store(
                session.snapshot().map(|(seq, _)| seq).unwrap_or(0),
                Ordering::SeqCst,
            );
        }
        let outcome = self.outcome.lock().take();
        thread::spawn(move || {
            if let Some(session) = session {
                session.close(Duration::from_secs(5));
            }
            if let Some(sender) = outcome {
                let _ = sender.send(LoginOutcome { ok, message });
            }
        });
    }

    pub fn snapshot(&self) -> Value {
        let session = self.session.lock().clone().filter(|_| !self.finished());
        let (seq, document) = session
            .and_then(|session| session.snapshot().ok())
            .map(|(seq, document)| (seq, document))
            .unwrap_or_else(|| (0, empty_snapshot()));
        json!({ "taskId": LOGIN_TASK_ID, "seq": self.seq_base + seq, "document": document })
    }

    pub fn seq(&self) -> u64 {
        let session = self.session.lock().clone().filter(|_| !self.finished());
        self.seq_base
            + session
                .map(|session| session.flushed_seq())
                .unwrap_or_else(|| self.last_seq.load(Ordering::SeqCst))
    }

    pub fn blob(&self, id: &str) -> Option<Value> {
        if self.finished() {
            return None;
        }
        self.session
            .lock()
            .as_ref()
            .and_then(|session| session.blob(id.to_string()))
    }

    pub fn send_event(&self, event: Value) -> Result<(), String> {
        if event.get("ev").and_then(Value::as_str) == Some("send") {
            return Err("a terminal login only accepts clicks and input".into());
        }
        let session = self
            .session
            .lock()
            .clone()
            .filter(|_| !self.finished())
            .ok_or_else(|| "no terminal login is in progress".to_string())?;
        session.send_event(event);
        Ok(())
    }

    pub fn send_keys(&self, data: String) -> Result<(), String> {
        let session = self
            .session
            .lock()
            .clone()
            .filter(|_| !self.finished())
            .ok_or_else(|| "no terminal login is in progress".to_string())?;
        session.send_keys(data);
        Ok(())
    }
}

fn empty_snapshot() -> crate::tsp::document::DocumentSnapshot {
    crate::tsp::document::DocumentSnapshot {
        surfaces: Vec::new(),
        blob_ids: Vec::new(),
        reveal_seq: 0,
    }
}

fn appearance(app: &AppHandle, state: &AppState) -> Appearance {
    let settings = state.settings.get();
    let dark = if settings.theme == "system" {
        app.get_webview_window("main")
            .and_then(|window| window.theme().ok())
            .map(|theme| theme == tauri::Theme::Dark)
            .unwrap_or(false)
    } else {
        crate::settings::theme_is_dark(&settings.theme)
    };
    Appearance {
        dark,
        reduce_motion: settings.reduce_motion,
    }
}

pub fn start_terminal_login(
    app: &AppHandle,
    state: &AppState,
    provider: String,
) -> Result<LoginOutcome, String> {
    let data = state
        .service
        .request(state, "get_login_providers", Value::Null)?;
    let providers = data
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let known = providers
        .iter()
        .any(|entry| entry.get("id").and_then(Value::as_str) == Some(provider.as_str()));
    if !known {
        return Err("unknown login provider".into());
    }
    cancel_terminal_login(state);
    // 第一个任务的 omp 要等启动默认（关首次引导）写完，最多 15 秒；登录进程同理。
    crate::features::omp_config::await_startup_defaults(Duration::from_secs(15));
    let ready = crate::features::omp_config::wait_omp_ready(state)?;
    let cwd = state.paths.user_data.join("login-cwd");
    std::fs::create_dir_all(&cwd).map_err(|error| error.to_string())?;
    let seq_base = SEQ_BASE.load(Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    let login = TerminalLogin::new(provider.clone(), tx, seq_base);
    let weak = Arc::downgrade(&login);
    let app_for_batch = app.clone();
    let batch_weak = Arc::downgrade(&login);
    let callbacks = TspSessionCallbacks {
        on_batch: Box::new(move |batch: TspSessionBatch| {
            let Some(login) = batch_weak.upgrade() else {
                return;
            };
            if login.finished() {
                return;
            }
            events::emit(
                &app_for_batch,
                "tspBatch",
                json!({
                    "taskId": LOGIN_TASK_ID,
                    "firstSeq": login.seq_base + batch.first_seq,
                    "messages": batch.messages,
                }),
            );
        }),
        on_exit: Box::new({
            let weak = Arc::downgrade(&login);
            move |exit: TspSessionExit| {
                if let Some(login) = weak.upgrade() {
                    if login.finished() {
                        return;
                    }
                    let tail: Vec<&str> = exit
                        .text_tail
                        .trim()
                        .split(['\r', '\n'])
                        .filter(|line| !line.is_empty())
                        .collect();
                    let message = if tail.is_empty() {
                        format!(
                            "omp exited ({})",
                            exit.exit_code
                                .map(|code| code.to_string())
                                .unwrap_or_else(|| "unknown status".into())
                        )
                    } else {
                        tail[tail.len().saturating_sub(TAIL_LINES)..].join("\n")
                    };
                    login.finish(false, message);
                }
            }
        }),
        on_change: Box::new(move |document, _, _| {
            if let Some(login) = weak.upgrade() {
                login.observe(document);
            }
        }),
        on_session_file: Box::new(|_| {}),
        on_title: Box::new(|_| {}),
        on_cwd: Box::new(|_| {}),
        on_run_status: Box::new(|_| {}),
    };
    let options = TspSessionOptions {
        launch: LaunchSpec {
            command: ready.path,
            args: vec!["--no-session".into()],
            cwd: cwd.to_string_lossy().into_owned(),
            env: {
                let mut env: HashMap<String, String> = std::env::vars().collect();
                env.insert("TERM_PROGRAM".into(), "tern".into());
                env.insert("TERM_PROGRAM_VERSION".into(), state.app_version.clone());
                env.insert("TERM".into(), "xterm-256color".into());
                env.insert("COLORTERM".into(), "truecolor".into());
                env
            },
        },
        cols: 80,
        rows: 40,
        app_version: state.app_version.clone(),
        appearance: appearance(app, state),
        callbacks,
    };
    let session = match TspSession::start(options) {
        Ok(session) => session,
        Err(error) => {
            login.finish(false, error.clone());
            return Err(error);
        }
    };
    *login.session.lock() = Some(Arc::clone(&session));
    *state.terminal_login.lock() = Some(Arc::clone(&login));
    // 输入框多久还没就绪就放弃（首次运行引导没关掉时它永远不会就绪）。
    {
        let weak = Arc::downgrade(&login);
        thread::spawn(move || {
            thread::sleep(COMPOSER_TIMEOUT);
            if let Some(login) = weak.upgrade() {
                if !login.finished() && !login.sent.load(Ordering::SeqCst) {
                    login.finish(
                        false,
                        "omp's input box did not become ready in time to start the sign-in".into(),
                    );
                }
            }
        });
    }
    // 启动时回调可能已经跑过；再观察一次当前文档。
    let weak = Arc::downgrade(&login);
    let _ = session.probe(move |doc| {
        if let Some(login) = weak.upgrade() {
            login.observe(doc);
        }
    });
    let outcome = match rx.recv_timeout(LOGIN_TIMEOUT) {
        Ok(outcome) => outcome,
        Err(_) => {
            login.finish(false, LOGIN_CANCELLED.into());
            let _ = rx.recv_timeout(Duration::from_secs(10));
            LoginOutcome {
                ok: false,
                message: LOGIN_CANCELLED.into(),
            }
        }
    };
    {
        let mut slot = state.terminal_login.lock();
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &login))
        {
            *slot = None;
        }
    }
    // 进程关掉了：序号往后让一格，下一个进程的批次必然比任何旧镜像新。
    let last_seq = login
        .last_seq
        .load(Ordering::SeqCst)
        .max(login.seq() - seq_base);
    SEQ_BASE.store(seq_base + last_seq + 1, Ordering::SeqCst);
    Ok(outcome)
}

pub fn cancel_terminal_login(state: &AppState) {
    if let Some(login) = state.terminal_login.lock().as_ref().cloned() {
        login.finish(false, LOGIN_CANCELLED.into());
    }
}
