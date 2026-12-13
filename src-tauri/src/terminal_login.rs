// 应用内终端登录：起一个临时的交互式 omp（TSP），发 `/login <provider>`，把 omp 画出的登录窗经
// TERMINAL_LOGIN_ID 的 TSP 通道交给渲染进程；登录结束就关进程。凭据由 omp 自己写进 agent 目录。
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::state::AppState;
use crate::tsp::composer::{find_message_target, MessageTarget};
use crate::tsp::document::TspDocument;
use crate::tsp::login_flow::{derive_login_flow, LoginFlow};
use crate::tsp::session::{
    Appearance, LaunchSpec, TspSession, TspSessionBatch, TspSessionCallbacks, TspSessionExit,
    TspSessionOptions,
};

pub const LOGIN_TASK_ID: &str = "terminal-login";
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
    /// 宽限计时器代次：登录窗重新变成 running 时加一，旧计时器醒来后不能再判失败。
    grace_generation: AtomicU64,
    /// 进程关掉、序号记账完成后置位：新的登录要等旧的真正结束才能开始。
    done: Mutex<bool>,
    done_cv: Condvar,
    /// 启动尝试是否已经落定（得到进程或失败）。取消可能发生在 TspSession::start 进行中，
    /// 收尾要等它落定才取得到临时进程，和参考版的 `#starting` 一致。
    settled: Mutex<bool>,
    settled_cv: Condvar,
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
            grace_generation: AtomicU64::new(0),
            done: Mutex::new(false),
            done_cv: Condvar::new(),
            settled: Mutex::new(true),
            settled_cv: Condvar::new(),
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
            // 参考版等 findMessageTarget 的 ready：面板 / 提问开着时不发（否则会打进面板或拒绝提问）。
            if let MessageTarget::Ready { sf, id, .. } = find_message_target(document) {
                session.send_event(json!({
                    "ev": "send",
                    "sf": sf,
                    "id": id,
                    "text": format!("/login {}", self.provider),
                }));
                self.sent.store(true, Ordering::SeqCst);
            }
            return;
        }
        match derive_login_flow(document) {
            LoginFlow::Running => {
                self.saw_overlay.store(true, Ordering::SeqCst);
                // 窗口回来了：作废上一轮 Idle 起的宽限计时器。
                self.grace_generation.fetch_add(1, Ordering::SeqCst);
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
                    let generation = self.grace_generation.fetch_add(1, Ordering::SeqCst) + 1;
                    let weak = Arc::downgrade(self);
                    thread::spawn(move || {
                        thread::sleep(RESULT_GRACE);
                        if let Some(login) = weak.upgrade() {
                            // 期间窗口又出现（Running 加过代次）：这一轮宽限已经失效。
                            if !login.finished()
                                && login.grace_generation.load(Ordering::SeqCst) == generation
                            {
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

    fn mark_unsettled(&self) {
        *self.settled.lock() = false;
    }

    fn mark_settled(&self) {
        *self.settled.lock() = true;
        self.settled_cv.notify_all();
    }

    fn await_settled(&self) {
        let mut settled = self.settled.lock();
        while !*settled {
            self.settled_cv.wait(&mut settled);
        }
    }

    pub fn finish(self: &Arc<Self>, ok: bool, message: String) {
        if self.finishing.swap(true, Ordering::SeqCst) {
            return;
        }
        let outcome = self.outcome.lock().take();
        let this = Arc::clone(self);
        thread::spawn(move || {
            // 启动还在进行时（TspSession::start 会阻塞一会儿）先等它落定，才拿得到要关的临时进程。
            this.await_settled();
            let session = this.session.lock().take();
            let last_seq = session
                .as_ref()
                .and_then(|session| session.snapshot().ok())
                .map(|(seq, _)| seq)
                .unwrap_or(0);
            this.last_seq.store(last_seq, Ordering::SeqCst);
            if let Some(session) = session {
                session.close(Duration::from_secs(5));
            }
            // 进程关掉了：序号往后让一格，下一个进程的批次必然比任何旧镜像新。
            // 记账在 wait_done 之前完成，两次登录的批次不会重叠。
            SEQ_BASE.fetch_max(this.seq_base + last_seq + 1, Ordering::SeqCst);
            *this.done.lock() = true;
            this.done_cv.notify_all();
            if let Some(sender) = outcome {
                let _ = sender.send(LoginOutcome { ok, message });
            }
        });
    }

    /// 等这次登录的临时 omp 真正关掉、序号记账完成；已结束的立即返回。
    /// 正常情况下 close 最多 5 秒；这里再加一道上限，避免收尾线程异常时把取消/退出挂住。
    fn wait_done(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut done = self.done.lock();
        while !*done {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            self.done_cv.wait_for(&mut done, remaining);
        }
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
    // 同一时间只有一个登录：先让旧的临时 omp 真正关掉（进程结束、序号记账完成），再占新槽。
    // 占槽和检查在同一把锁里，两个并发的 start 不会都通过检查。
    let (login, rx) = loop {
        let mut slot = state.terminal_login.lock();
        if let Some(active) = slot.as_ref().cloned() {
            drop(slot);
            active.finish(false, LOGIN_CANCELLED.into());
            active.wait_done();
            let mut slot = state.terminal_login.lock();
            if slot
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &active))
            {
                *slot = None;
            }
            continue;
        }
        let seq_base = SEQ_BASE.load(Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        let login = TerminalLogin::new(provider.clone(), tx, seq_base);
        login.mark_unsettled();
        *slot = Some(Arc::clone(&login));
        break (login, rx);
    };
    let clear_slot = |state: &AppState| {
        let mut slot = state.terminal_login.lock();
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &login))
        {
            *slot = None;
        }
    };
    // 第一个任务的 omp 要等启动默认（关首次引导）写完，最多 15 秒；登录进程同理。
    crate::features::omp_config::await_startup_defaults(Duration::from_secs(15));
    let ready = match crate::features::omp_config::wait_omp_ready(state) {
        Ok(ready) => ready,
        Err(error) => {
            login.finish(false, error.clone());
            login.mark_settled();
            clear_slot(state);
            return Err(error);
        }
    };
    let cwd = state.paths.user_data.join("login-cwd");
    if let Err(error) = std::fs::create_dir_all(&cwd) {
        let message = error.to_string();
        login.finish(false, message.clone());
        login.mark_settled();
        clear_slot(state);
        return Err(message);
    }
    // 在启动期间被取消（或退出应用）：不起了，finish 已经把结果送进 rx。
    if login.finished() {
        clear_slot(state);
        login.mark_settled();
        return Ok(rx.recv().unwrap_or(LoginOutcome {
            ok: false,
            message: LOGIN_CANCELLED.into(),
        }));
    }
    let weak = Arc::downgrade(&login);
    let batch_weak = Arc::downgrade(&login);
    let callbacks = TspSessionCallbacks {
        on_batch: Box::new(move |batch: TspSessionBatch| {
            let Some(login) = batch_weak.upgrade() else {
                return;
            };
            if login.finished() {
                return;
            }
            let payload = json!({
                "taskId": LOGIN_TASK_ID,
                "firstSeq": login.seq_base + batch.first_seq,
                "messages": batch.messages,
            });
            if let Some(feed) = crate::tasks::feed::tsp_feed() {
                feed.push(payload);
            }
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
    let login_env = {
        let mut env: HashMap<String, String> = std::env::vars().collect();
        env.insert("TERM_PROGRAM".into(), "tern".into());
        env.insert("TERM_PROGRAM_VERSION".into(), state.app_version.clone());
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        env
    };
    let launch = match crate::omp::test_command_override("STUDIO_TEST_LOGIN_OMP")? {
        Some(over) => LaunchSpec {
            command: over.command,
            args: over.args,
            cwd: cwd.to_string_lossy().into_owned(),
            env: login_env,
        },
        None => LaunchSpec {
            command: ready.path,
            args: vec!["--no-session".into()],
            cwd: cwd.to_string_lossy().into_owned(),
            env: login_env,
        },
    };
    let options = TspSessionOptions {
        launch,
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
            login.mark_settled();
            clear_slot(state);
            return Err(error);
        }
    };
    {
        // 和 finish 抢同一把锁：先占位 finish 会取走并关掉它；先看到 finishing 就自己关。
        let mut slot = login.session.lock();
        if login.finished() {
            drop(slot);
            session.close(Duration::from_secs(5));
            clear_slot(state);
            login.mark_settled();
            return Ok(rx.recv().unwrap_or(LoginOutcome {
                ok: false,
                message: LOGIN_CANCELLED.into(),
            }));
        }
        *slot = Some(Arc::clone(&session));
    }
    login.mark_settled();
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
    let outcome = rx.recv().unwrap_or(LoginOutcome {
        ok: false,
        message: LOGIN_CANCELLED.into(),
    });
    clear_slot(state);
    Ok(outcome)
}

pub fn cancel_terminal_login(state: &AppState) {
    if let Some(login) = state.terminal_login.lock().as_ref().cloned() {
        login.finish(false, LOGIN_CANCELLED.into());
        // 和参考版一样，cancel 返回时临时 omp 已经关掉。
        login.wait_done();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_waits_for_an_in_flight_spawn() {
        let (tx, rx) = mpsc::channel();
        let login = TerminalLogin::new("provider".into(), tx, SEQ_BASE.load(Ordering::SeqCst));
        login.mark_unsettled();
        login.finish(false, LOGIN_CANCELLED.into());
        // 启动还没落定：不能报告结果（否则新的登录会拿到一个还在启动的旧进程）。
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        login.mark_settled();
        let outcome = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!outcome.ok);
        assert_eq!(outcome.message, LOGIN_CANCELLED);
        login.wait_done();
    }

    #[test]
    fn finish_reports_only_once_and_accounts_the_seq() {
        let start = SEQ_BASE.load(Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        let login = TerminalLogin::new("provider".into(), tx, start);
        login.mark_unsettled();
        login.mark_settled();
        login.finish(false, LOGIN_CANCELLED.into());
        login.finish(true, String::new());
        let outcome = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!outcome.ok);
        // 第二次 finish 不再发结果。
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        login.wait_done();
        assert!(SEQ_BASE.load(Ordering::SeqCst) >= start + 1);
    }
}
