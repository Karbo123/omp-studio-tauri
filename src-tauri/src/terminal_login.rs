// 应用内终端登录：起一个临时的交互式 omp（TSP），发 `/login <provider>`，把 omp 画出的登录窗经
// TERMINAL_LOGIN_ID 的 TSP 通道交给渲染进程；登录结束就关进程。凭据由 omp 自己写进 agent 目录。
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::events;
use crate::state::AppState;
use crate::tsp::composer::find_composer_editor;
use crate::tsp::document::TspDocument;
use crate::tsp::login_flow::{derive_login_flow, LoginFlow};
use crate::tsp::session::{Appearance, LaunchSpec, TspSession, TspSessionBatch, TspSessionCallbacks, TspSessionExit, TspSessionOptions};

pub const LOGIN_TASK_ID: &str = "terminal-login";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const RESULT_GRACE: Duration = Duration::from_millis(1_500);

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
}

impl TerminalLogin {
    fn new(provider: String, outcome: Sender<LoginOutcome>) -> Arc<Self> {
        Arc::new(Self {
            provider,
            session: Mutex::new(None),
            finishing: AtomicBool::new(false),
            sent: AtomicBool::new(false),
            saw_overlay: AtomicBool::new(false),
            outcome: Mutex::new(Some(outcome)),
        })
    }

    fn observe(self: &Arc<Self>, document: &TspDocument) {
        if self.finishing.load(Ordering::SeqCst) {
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
            }
            LoginFlow::Success => self.finish(true, String::new()),
            LoginFlow::Cancelled => self.finish(false, "cancelled".into()),
            LoginFlow::Failed(message) => self.finish(false, message),
            LoginFlow::Idle => {
                if self.saw_overlay.load(Ordering::SeqCst) {
                    let weak = Arc::downgrade(self);
                    thread::spawn(move || {
                        thread::sleep(RESULT_GRACE);
                        if let Some(login) = weak.upgrade() {
                            if !login.finishing.load(Ordering::SeqCst) {
                                login.finish(false, "omp closed the sign-in window without reporting a result".into());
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
        let session = self.session.lock().clone();
        let (seq, document) = session
            .and_then(|session| session.snapshot().ok())
            .map(|(seq, document)| (seq, document))
            .unwrap_or_else(|| (0, empty_snapshot()));
        json!({ "taskId": LOGIN_TASK_ID, "seq": seq, "document": document })
    }

    pub fn seq(&self) -> u64 {
        self.session
            .lock()
            .as_ref()
            .map(|session| session.flushed_seq())
            .unwrap_or(0)
    }

    pub fn blob(&self, id: &str) -> Option<Value> {
        self.session.lock().as_ref().and_then(|session| session.blob(id.to_string()))
    }

    pub fn send_event(&self, event: Value) -> Result<(), String> {
        let session = self.session.lock().clone().ok_or_else(|| "the omp process exited".to_string())?;
        session.send_event(event);
        Ok(())
    }

    pub fn send_keys(&self, data: String) -> Result<(), String> {
        let session = self.session.lock().clone().ok_or_else(|| "the omp process exited".to_string())?;
        session.send_keys(data);
        Ok(())
    }
}

fn empty_snapshot() -> crate::tsp::document::DocumentSnapshot {
    crate::tsp::document::DocumentSnapshot { surfaces: Vec::new(), blob_ids: Vec::new(), reveal_seq: 0 }
}

pub fn start_terminal_login(app: &AppHandle, state: &AppState, provider: String) -> Result<LoginOutcome, String> {
    let providers = state
        .service
        .request(state, "get_login_providers", Value::Null)
        .ok()
        .and_then(|data| data.get("providers").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let known = providers.iter().any(|entry| entry.get("id").and_then(Value::as_str) == Some(provider.as_str()));
    if !known {
        return Err("unknown login provider".into());
    }
    cancel_terminal_login(state);
    let ready = crate::features::omp_config::omp_ready(state)?;
    let cwd = state.paths.user_data.join("login");
    std::fs::create_dir_all(&cwd).map_err(|error| error.to_string())?;
    let (tx, rx) = mpsc::channel();
    let login = TerminalLogin::new(provider.clone(), tx);
    let weak = Arc::downgrade(&login);
    let app_for_batch = app.clone();
    let callbacks = TspSessionCallbacks {
        on_batch: Box::new(move |batch: TspSessionBatch| {
            events::emit(
                &app_for_batch,
                "tspBatch",
                json!({
                    "taskId": LOGIN_TASK_ID,
                    "firstSeq": batch.first_seq,
                    "messages": batch.messages,
                }),
            );
        }),
        on_exit: Box::new({
            let weak = Arc::downgrade(&login);
            move |exit: TspSessionExit| {
                if let Some(login) = weak.upgrade() {
                    let tail = exit.text_tail.trim().split(['\r', '\n']).filter(|line| !line.is_empty()).collect::<Vec<_>>();
                    let message = if tail.is_empty() {
                        format!("omp exited ({} )", exit.exit_code.map(|code| code.to_string()).unwrap_or_else(|| "unknown status".into()))
                    } else {
                        tail[tail.len().saturating_sub(4)..].join("\n")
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
        appearance: Appearance::default(),
        callbacks,
    };
    let session = match TspSession::start(options) {
        Ok(session) => session,
        Err(error) => {
            login.finish(false, error);
            return Err("failed to start omp for sign-in".into());
        }
    };
    *login.session.lock() = Some(Arc::clone(&session));
    *state.terminal_login.lock() = Some(Arc::clone(&login));
    // 启动时回调可能已经跑过；再观察一次当前文档。
    let weak = Arc::downgrade(&login);
    let _ = session.probe(move |doc| {
        if let Some(login) = weak.upgrade() {
            login.observe(doc);
        }
    });
    let outcome = rx.recv_timeout(LOGIN_TIMEOUT).unwrap_or(LoginOutcome {
        ok: false,
        message: "cancelled".into(),
    });
    *state.terminal_login.lock() = None;
    Ok(outcome)
}

pub fn cancel_terminal_login(state: &AppState) {
    if let Some(login) = state.terminal_login.lock().as_ref().cloned() {
        login.finish(false, "cancelled".into());
    }
}
