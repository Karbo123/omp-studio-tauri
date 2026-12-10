// TSP 任务的运行时：一个任务 = 一个项目目录 + 一个 omp 会话 + （存活时）一个伪终端里的交互式 omp（TspSession）。
// 状态来自 omp 发来的节点树和 OSC 7501；状态机是 machine.rs。和 Electron 版 src/main/tasks/tsp-runner.ts 对齐。
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::tsp::document::{DocBlob, DocumentSnapshot, TspDocument};
use crate::tsp::run_status::{apply_run_status, begin_run, observe_gate, turn_result, RunSignal};
use crate::tsp::session::{LaunchSpec, TspSession, TspSessionBatch, TspSessionCallbacks, TspSessionExit, TspSessionOptions};
use crate::tsp::task_status::{derive_task_status, has_running_work, resolve_task_status, TspStatusInfo, WaitKind};

use super::machine::{transition, MachineInput, MachineState};
use super::registry::{Project, TaskRecord};

pub const TSP_ASK_DIALOG_ID: &str = "tsp-ask";
pub const TSP_APPROVAL_DIALOG_ID: &str = "tsp-approval";
pub const TSP_MODAL_DIALOG_ID: &str = "tsp-modal";
const INITIAL_COLS: u16 = 100;
const COMPOSER_TIMEOUT_MS: u64 = 30_000;

/// 任务运行时对池的依赖：持久化、事件、启动参数。
pub trait RunnerHost: Send + Sync {
    fn persist(&self, id: &str, patch: Value) -> Result<TaskRecord, String>;
    fn is_foreground(&self, id: &str) -> bool;
    fn on_state(&self, state: Value);
    fn on_batch(&self, batch: Value);
    fn build_launch(&self, record: &TaskRecord, project: &Project) -> Result<LaunchSpec, String>;
    /// 模型目录（omp models --json），任务状态里的模型名按它换成完整 ModelOption。
    fn model_catalog(&self) -> Vec<Value>;
    /// omp 的默认模型（输入框卡片和任务记录都没有模型时显示）。
    fn default_model(&self) -> Option<Value>;
    fn assert_can_start(&self) -> Result<(), String>;
    fn appearance(&self) -> (bool, bool);
}

struct FinalSnapshot {
    seq: u64,
    document: DocumentSnapshot,
    blobs: HashMap<String, DocBlob>,
}

pub struct TspRunner {
    pub id: String,
    pub project: Project,
    host: Arc<dyn RunnerHost>,
    record: Mutex<TaskRecord>,
    machine: Mutex<MachineState>,
    session: Mutex<Option<Arc<TspSession>>>,
    final_snapshot: Mutex<Option<FinalSnapshot>>,
    seq_base: AtomicU64,
    last_active: AtomicI64,
    run_started_at: AtomicI64,
    stop_requested: AtomicBool,
    signal: Mutex<RunSignal>,
    last_nodes: Mutex<TspStatusInfo>,
    pending_session_file: Mutex<Option<String>>,
    composer: Mutex<Option<crate::tsp::composer::ComposerInfo>>,
    catalog: Mutex<Vec<Value>>,
    default_model: Mutex<Option<Value>>,
    disposed: AtomicBool,
    start_lock: Mutex<()>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

fn task_error(kind: &str, message: impl Into<String>) -> Value {
    json!({ "kind": kind, "message": message.into() })
}

fn resolve_model(
    record: &TaskRecord,
    composer: Option<&crate::tsp::composer::ComposerInfo>,
    catalog: &[Value],
) -> Option<Value> {
    let record_key = record.model.as_ref();
    if let Some(name) = composer.and_then(|info| info.model_name.as_deref()) {
        if let Some(record_key) = record_key {
            if let Some(found) = catalog.iter().find(|model| {
                let key = model.get("key");
                key.and_then(|key| key.get("provider")).and_then(Value::as_str) == Some(record_key.provider.as_str())
                    && key.and_then(|key| key.get("modelId")).and_then(Value::as_str) == Some(record_key.model_id.as_str())
                    && model
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|catalog_name| crate::tsp::composer::shown_name_matches(catalog_name, name))
            }) {
                return Some(found.clone());
            }
        }
        if let Some(found) = catalog.iter().find(|model| {
            model
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|catalog_name| crate::tsp::composer::shown_name_matches(catalog_name, name))
        }) {
            return Some(found.clone());
        }
    }
    let record_key = record_key?;
    catalog.iter().find(|model| {
        let key = model.get("key");
        key.and_then(|key| key.get("provider")).and_then(Value::as_str) == Some(record_key.provider.as_str())
            && key.and_then(|key| key.get("modelId")).and_then(Value::as_str) == Some(record_key.model_id.as_str())
    }).cloned()
}

fn thinking_levels_of(model: &Value) -> Value {
    let Some(efforts) = model.get("thinkingEfforts").and_then(Value::as_array) else {
        return Value::Null;
    };
    if efforts.is_empty() {
        return Value::Null;
    }
    let mut levels = vec![json!("auto"), json!("off")];
    levels.extend(efforts.iter().cloned());
    Value::Array(levels)
}

impl TspRunner {
    pub fn new(record: TaskRecord, project: Project, host: Arc<dyn RunnerHost>) -> Arc<Self> {
        let last_active = record.updated_at;
        let session_file = record.session_file.clone();
        Arc::new(Self {
            id: record.id.clone(),
            project,
            host,
            record: Mutex::new(record),
            machine: Mutex::new(MachineState::default()),
            session: Mutex::new(None),
            final_snapshot: Mutex::new(None),
            seq_base: AtomicU64::new(0),
            last_active: AtomicI64::new(last_active),
            run_started_at: AtomicI64::new(0),
            stop_requested: AtomicBool::new(false),
            signal: Mutex::new(RunSignal::default()),
            last_nodes: Mutex::new(TspStatusInfo::default()),
            pending_session_file: Mutex::new(session_file),
            composer: Mutex::new(None),
            catalog: Mutex::new(Vec::new()),
            default_model: Mutex::new(None),
            disposed: AtomicBool::new(false),
            start_lock: Mutex::new(()),
        })
    }

    pub fn record(&self) -> TaskRecord {
        self.record.lock().clone()
    }

    pub fn status(&self) -> String {
        self.machine.lock().status.clone()
    }

    pub fn has_process(&self) -> bool {
        self.session.lock().is_some()
    }

    pub fn cwd(&self) -> String {
        let record = self.record.lock();
        record
            .cwd
            .clone()
            .or_else(|| record.worktree_path.clone())
            .unwrap_or_else(|| self.project.path.clone())
    }

    pub fn restartable(&self) -> bool {
        let status = self.status();
        if status == "stopped" || status == "error" {
            return true;
        }
        let machine = self.machine.lock();
        if status != "idle" || !machine.dialogs.is_empty() {
            return false;
        }
        drop(machine);
        // 不能在会话线程里向会话要快照（会等自己）：用最近一次 on_change 记下的节点状态判断。
        !self.last_nodes.lock().working
    }

    pub fn state_json(&self) -> Value {
        let record = self.record.lock().clone();
        let machine = self.machine.lock().clone();
        let nodes = self.last_nodes.lock().clone();
        let working = machine.working;
        let composer = self.composer.lock().clone();
        let model = resolve_model(&record, composer.as_ref(), &self.catalog.lock())
            .or_else(|| self.default_model.lock().clone());
        let thinking_level = composer
            .as_ref()
            .and_then(|info| info.effort.clone())
            .or_else(|| record.thinking_level.clone());
        let thinking_levels = model.as_ref().map(thinking_levels_of).unwrap_or(Value::Null);
        let context_usage = composer.as_ref().and_then(|info| info.context.as_ref()).and_then(|context| {
            Some(json!({
                "tokens": context.tokens?,
                "contextWindow": context.context_window?,
                "percent": context.percent,
            }))
        });
        let session_usage = composer.as_ref().and_then(|info| {
            let cost = info.cost?;
            Some(json!({
                "tokens": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 },
                "cost": cost,
                "subagentCost": info.subagent_cost.unwrap_or(0.0),
                "premiumRequests": 0,
                "requests": 0,
            }))
        });
        let fast = composer.as_ref().map(|info| info.fast).unwrap_or(false);
        json!({
            "id": record.id,
            "projectId": record.project_id,
            "title": record.title,
            "status": machine.status,
            "unread": machine.unread,
            "lastTurn": machine.last_turn,
            "error": machine.error,
            "createdAt": record.created_at,
            "updatedAt": self.last_active.load(Ordering::SeqCst),
            "model": model.unwrap_or(Value::Null),
            "thinkingLevel": thinking_level,
            "thinkingLevels": thinking_levels,
            "contextUsage": context_usage.unwrap_or(Value::Null),
            "sessionUsage": session_usage.unwrap_or(Value::Null),
            "dialogs": machine.dialogs,
            "todoPhases": [],
            "cwd": self.cwd(),
            "worktreeBranch": record.worktree_branch,
            "runStartedAt": if working { json!(self.run_started_at.load(Ordering::SeqCst)) } else { Value::Null },
            "fastMode": { "enabled": fast, "active": fast },
            "slowMode": { "supported": true, "enabled": false, "scope": Value::Null },
            "goal": Value::Null,
            "sessionToggles": {
                "skillful": Value::Null,
                "extendedContext": Value::Null,
                "computer": Value::Null,
                "advisor": Value::Null,
                "browser": Value::Null,
                "prewalk": Value::Null,
            },
            "workspaceDirs": [],
            "restartable": self.restartable(),
            "loaderText": nodes.loader,
            "prNumber": Value::Null,
            "contextCompaction": Value::Null,
            "composerMode": Value::Null,
            "extStatuses": [],
            "fallbackModel": Value::Null,
            "credentialPins": {},
            "revivedSubagents": {},
            "agentStartedAt": {},
            "workflows": [],
        })
    }

    pub fn publish(&self) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        self.host.on_state(self.state_json());
    }

    pub fn mark_read(&self) {
        let next = {
            let mut machine = self.machine.lock();
            let next = transition(&machine, MachineInput::MarkRead);
            let changed = next.status != machine.status
                || next.unread != machine.unread
                || next.last_turn != machine.last_turn;
            *machine = next.clone();
            changed.then_some(next)
        };
        if next.is_some() {
            self.publish();
        }
    }

    fn apply(&self, input: MachineInput) -> bool {
        let mut machine = self.machine.lock();
        let previous = machine.clone();
        let next = transition(&machine, input);
        let changed = next.status != previous.status
            || next.working != previous.working
            || next.unread != previous.unread
            || next.dialogs.len() != previous.dialogs.len()
            || next.last_turn != previous.last_turn
            || next.error != previous.error;
        *machine = next;
        changed
    }

    // ───── 生命周期 ─────

    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        let _guard = self.start_lock.lock();
        if self.disposed.load(Ordering::SeqCst) {
            return Err("task was removed".into());
        }
        if self.session.lock().is_some() {
            return Ok(());
        }
        if let Err(error) = self.host.assert_can_start() {
            return Err(error);
        }
        self.apply(MachineInput::Start);
        self.publish();
        if self.default_model.lock().is_none() {
            *self.default_model.lock() = self.host.default_model();
        }
        if self.catalog.lock().is_empty() {
            let catalog = self.host.model_catalog();
            if !catalog.is_empty() {
                *self.catalog.lock() = catalog;
                self.publish();
            }
        }

        let record = self.record.lock().clone();
        let launch = match self.host.build_launch(&record, &self.project) {
            Ok(launch) => launch,
            Err(message) => {
                let kind = if message.contains("omp was not found") || message.contains("no omp") {
                    "omp_unavailable"
                } else {
                    "spawn_failed"
                };
                self.apply(MachineInput::StartFailed(task_error(kind, &message)));
                self.publish();
                return Err(message);
            }
        };

        let (dark, reduce_motion) = self.host.appearance();
        let weak: Weak<Self> = Arc::downgrade(self);
        let callbacks = TspSessionCallbacks {
            on_batch: {
                let weak = weak.clone();
                Box::new(move |batch| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_batch(batch);
                    }
                })
            },
            on_exit: {
                let weak = weak.clone();
                Box::new(move |exit| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_exit(exit);
                    }
                })
            },
            on_change: {
                let weak = weak.clone();
                Box::new(move |doc, _message, _result| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_change(doc);
                    }
                })
            },
            on_session_file: {
                let weak = weak.clone();
                Box::new(move |file| {
                    if let Some(runner) = weak.upgrade() {
                        *runner.pending_session_file.lock() = file;
                        runner.persist_session_file();
                    }
                })
            },
            on_title: {
                let weak = weak.clone();
                Box::new(move |title| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_title(title);
                    }
                })
            },
            on_cwd: {
                let weak = weak.clone();
                Box::new(move |cwd| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_cwd(cwd);
                    }
                })
            },
            on_run_status: {
                let weak = weak.clone();
                Box::new(move |status| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_run_status(status);
                    }
                })
            },
        };

        let options = TspSessionOptions {
            launch,
            cols: INITIAL_COLS,
            rows: 40,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            appearance: crate::tsp::session::Appearance { dark, reduce_motion },
            callbacks,
        };

        let session = match TspSession::start(options) {
            Ok(session) => session,
            Err(message) => {
                self.apply(MachineInput::StartFailed(task_error("spawn_failed", &message)));
                self.publish();
                return Err(message);
            }
        };

        if let Err(message) = session.ready() {
            let exit = session.exit_info();
            let kind = if exit.is_some() { "exited" } else { "handshake_failed" };
            let text = exit
                .as_ref()
                .map(|exit| exit.text_tail.clone())
                .filter(|text| !text.trim().is_empty())
                .map(|text| format!("\n{}", text.trim()))
                .unwrap_or_default();
            session.close(Duration::from_secs(5));
            self.apply(MachineInput::StartFailed(task_error(kind, format!("{message}{text}"))));
            self.publish();
            return Err(message);
        }

        let previous_seq = self
            .final_snapshot
            .lock()
            .as_ref()
            .map(|snapshot| snapshot.seq)
            .unwrap_or(0);
        self.seq_base.store(previous_seq, Ordering::SeqCst);
        *self.session.lock() = Some(session.clone());
        *self.signal.lock() = RunSignal::default();
        self.apply(MachineInput::Ready);
        self.publish();
        self.persist_session_file();
        if let Ok((_, snapshot)) = session.snapshot() {
            // 握手之后先按当前文档同步一次（omp 在 hello 之后马上发首帧）。
            let _ = snapshot;
        }
        Ok(())
    }

    pub fn close(&self) {
        let _guard = self.start_lock.lock();
        self.capture_final();
        let session = self.session.lock().take();
        if let Some(session) = session {
            session.close(Duration::from_secs(5));
        }
        if self.status() != "error" {
            self.apply(MachineInput::Stopped);
        }
        self.publish();
    }

    pub fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
        self.close();
    }

    pub fn restart(self: &Arc<Self>) -> Result<(), String> {
        if !self.restartable() {
            return Err("the task is busy; restart it when it is idle".into());
        }
        self.close();
        self.start()
    }

    fn capture_final(&self) {
        let session = self.session.lock().clone();
        let Some(session) = session else {
            return;
        };
        let Ok((seq, document)) = session.snapshot() else {
            return;
        };
        let mut blobs = HashMap::new();
        for id in &document.blob_ids {
            if let Some(value) = session.blob(id.clone()) {
                if let (Some(mime), Some(data)) = (
                    value.get("mime").and_then(Value::as_str),
                    value.get("data").and_then(Value::as_str),
                ) {
                    blobs.insert(
                        id.clone(),
                        DocBlob {
                            mime: Some(mime.to_string()),
                            data: data.to_string(),
                        },
                    );
                }
            }
        }
        *self.final_snapshot.lock() = Some(FinalSnapshot {
            seq: self.seq_base.load(Ordering::SeqCst) + seq,
            document,
            blobs,
        });
    }

    // ───── 会话回调 ─────

    fn handle_batch(&self, batch: TspSessionBatch) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let first_seq = self.seq_base.load(Ordering::SeqCst) + batch.first_seq;
        self.host.on_batch(json!({
            "taskId": self.id,
            "firstSeq": first_seq,
            "messages": batch.messages,
        }));
    }

    fn handle_change(&self, doc: &TspDocument) {
        let nodes = derive_task_status(doc);
        *self.last_nodes.lock() = nodes.clone();
        self.persist_session_file();
        self.sync_status(&nodes);
        let next = crate::tsp::composer::derive_composer_info(doc);
        let changed = {
            let mut composer = self.composer.lock();
            if *composer != next {
                *composer = next;
                true
            } else {
                false
            }
        };
        if changed {
            self.publish();
        }
        if self.status() == "idle" && !has_running_work(doc) {
            // 重开按钮的可用状态可能变了。
        }
    }

    fn handle_run_status(&self, status: crate::tsp::run_status::RunStatusMessage) {
        {
            let mut signal = self.signal.lock();
            *signal = apply_run_status(&signal, &status);
        }
        let nodes = self.last_nodes.lock().clone();
        self.sync_status(&nodes);
    }

    fn sync_status(&self, nodes: &TspStatusInfo) {
        let mut machine = self.machine.lock().clone();
        if matches!(machine.status.as_str(), "starting" | "stopped" | "error") {
            return;
        }
        let mut signal = self.signal.lock().clone();
        signal = observe_gate(&signal, nodes.ask.is_some());
        let resolved = resolve_task_status(nodes, &signal);
        let mut changed = false;
        if resolved.working != machine.working {
            if resolved.working {
                signal = begin_run(&signal);
                self.run_started_at.store(now_ms(), Ordering::SeqCst);
                machine = transition(&machine, MachineInput::AgentStart);
            } else {
                let (status, error) = turn_result(&signal, self.stop_requested.load(Ordering::SeqCst));
                self.stop_requested.store(false, Ordering::SeqCst);
                let ended_at = now_ms();
                self.touch(ended_at);
                machine = transition(
                    &machine,
                    MachineInput::PromptResult {
                        status,
                        error: error.map(|message| json!({ "message": message, "retryable": false })),
                        at: ended_at,
                        foreground: self.host.is_foreground(&self.id),
                    },
                );
            }
            changed = true;
        }
        let open = machine
            .dialogs
            .iter()
            .find(|dialog| {
                dialog.get("id").and_then(Value::as_str).is_some_and(|id| {
                    id == TSP_ASK_DIALOG_ID || id == TSP_APPROVAL_DIALOG_ID || id == TSP_MODAL_DIALOG_ID
                })
            })
            .cloned();
        let waiting = resolved.waiting.clone();
        if let Some(waiting) = waiting {
            let id = match waiting.kind {
                WaitKind::Approval => TSP_APPROVAL_DIALOG_ID,
                WaitKind::Modal => TSP_MODAL_DIALOG_ID,
                WaitKind::Question => TSP_ASK_DIALOG_ID,
            };
            let stale = open
                .as_ref()
                .and_then(|dialog| dialog.get("id").and_then(Value::as_str))
                .filter(|open_id| *open_id != id)
                .map(str::to_owned);
            if let Some(stale) = stale {
                machine = transition(&machine, MachineInput::DialogClose(stale));
                changed = true;
            }
            let needs_open = open.as_ref().is_none_or(|dialog| {
                dialog.get("id").and_then(Value::as_str) != Some(id)
                    || dialog.get("title").and_then(Value::as_str) != Some(waiting.title.as_str())
            });
            if needs_open {
                machine = transition(
                    &machine,
                    MachineInput::DialogOpen(json!({
                        "id": id,
                        "kind": "confirm",
                        "title": waiting.title,
                        "message": "",
                        "receivedAt": now_ms(),
                    })),
                );
                changed = true;
            }
        } else if let Some(open) = open {
            if let Some(id) = open.get("id").and_then(Value::as_str) {
                machine = transition(&machine, MachineInput::DialogClose(id.to_string()));
                changed = true;
            }
        }
        *self.signal.lock() = signal;
        let previous = self.machine.lock().clone();
        if changed
            || previous.status != machine.status
            || previous.working != machine.working
            || previous.dialogs.len() != machine.dialogs.len()
        {
            *self.machine.lock() = machine;
            self.publish();
        }
    }

    fn handle_exit(&self, exit: TspSessionExit) {
        self.persist_session_file();
        self.capture_final();
        *self.session.lock() = None;
        if exit.closing {
            self.apply(MachineInput::Stopped);
        } else {
            let message = if exit.text_tail.trim().is_empty() {
                format!(
                    "omp exited with {}",
                    exit.exit_code.map(|code| code.to_string()).unwrap_or_else(|| "unknown status".into())
                )
            } else {
                exit.text_tail.trim().to_string()
            };
            self.apply(MachineInput::Failed(task_error("exited", message)));
        }
        self.publish();
    }

    fn handle_title(&self, title: String) {
        // OSC 0/2 是终端标题（omp 的占位 "omp"、cmd/PowerShell 的控制台标题），不当任务标题：
        // 任务标题取首条消息首行，之后以 omp 记在会话文件里的标题为准。
        let _ = title;
    }

    fn handle_cwd(&self, cwd: String) {
        if self.record.lock().cwd.as_deref() == Some(cwd.as_str()) {
            return;
        }
        if let Ok(record) = self.host.persist(&self.id, json!({ "cwd": cwd })) {
            *self.record.lock() = record;
            self.publish();
        }
    }

    fn persist_session_file(&self) {
        let file = self.pending_session_file.lock().clone();
        let Some(file) = file else {
            return;
        };
        if self.record.lock().session_file.as_deref() == Some(file.as_str()) {
            return;
        }
        if !Path::new(&file).exists() {
            return;
        }
        match self.host.persist(&self.id, json!({ "sessionFile": file })) {
            Ok(record) => *self.record.lock() = record,
            Err(error) => log::warn!("task {} persisting its session file failed: {error}", self.id),
        }
    }

    fn touch(&self, at: i64) {
        self.last_active.store(at, Ordering::SeqCst);
        let _ = self.host.persist(&self.id, json!({ "updatedAt": at }));
    }

    // ───── 操作 ─────

    pub fn send_prompt(self: &Arc<Self>, text: String) -> Result<(), String> {
        self.start()?;
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let target = self.await_composer(&session)?;
        if self.record.lock().title.is_empty() {
            let title = first_line(&text);
            if let Ok(record) = self.host.persist(&self.id, json!({ "title": title })) {
                *self.record.lock() = record;
                self.publish();
            }
        }
        let at = now_ms();
        self.touch(at);
        self.publish();
        session.send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": text }));
        Ok(())
    }

    fn await_composer(&self, session: &Arc<TspSession>) -> Result<(String, String), String> {
        let deadline = Instant::now() + Duration::from_millis(COMPOSER_TIMEOUT_MS);
        loop {
            let (_, snapshot) = session.snapshot()?;
            if let Some(target) = find_composer_editor(&snapshot) {
                return Ok(target);
            }
            if Instant::now() >= deadline {
                return Err("omp's input box is not available".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn stop(&self) {
        let session = self.session.lock().clone();
        let Some(session) = session else {
            return;
        };
        if !self.machine.lock().working {
            return;
        }
        self.stop_requested.store(true, Ordering::SeqCst);
        session.send_keys("\x1b".into());
    }

    pub fn rename(&self, title: String) -> Result<(), String> {
        let record = self.host.persist(&self.id, json!({ "title": title }))?;
        *self.record.lock() = record;
        self.publish();
        Ok(())
    }

    pub fn set_archived(&self, archived: bool) -> Result<(), String> {
        let record = self.host.persist(&self.id, json!({ "archived": archived }))?;
        *self.record.lock() = record;
        Ok(())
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

    pub fn resize(&self, cols: u16) {
        if let Some(session) = self.session.lock().clone() {
            session.resize(cols);
        }
    }

    pub fn set_appearance(&self, dark: bool, reduce_motion: bool) {
        if let Some(session) = self.session.lock().clone() {
            session.set_appearance(crate::tsp::session::Appearance { dark, reduce_motion });
        }
    }

    pub fn tsp_snapshot(&self) -> Value {
        let session = self.session.lock().clone();
        let (seq, document) = match session {
            Some(session) => match session.snapshot() {
                Ok((seq, document)) => (self.seq_base.load(Ordering::SeqCst) + seq, document),
                Err(_) => (0, empty_snapshot()),
            },
            None => self
                .final_snapshot
                .lock()
                .as_ref()
                .map(|snapshot| (snapshot.seq, snapshot.document.clone()))
                .unwrap_or_else(|| (0, empty_snapshot())),
        };
        json!({ "taskId": self.id, "seq": seq, "document": document })
    }

    pub fn tsp_seq(&self) -> u64 {
        match self.session.lock().clone() {
            Some(session) => self.seq_base.load(Ordering::SeqCst) + session.flushed_seq(),
            None => self.final_snapshot.lock().as_ref().map(|snapshot| snapshot.seq).unwrap_or(0),
        }
    }

    pub fn tsp_blob(&self, id: &str) -> Option<Value> {
        if let Some(session) = self.session.lock().clone() {
            return session.blob(id.to_string());
        }
        self.final_snapshot
            .lock()
            .as_ref()
            .and_then(|snapshot| snapshot.blobs.get(id))
            .map(|blob| json!({ "mime": blob.mime, "data": blob.data }))
    }
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(200)
        .collect()
}

fn empty_snapshot() -> DocumentSnapshot {
    DocumentSnapshot {
        surfaces: Vec::new(),
        blob_ids: Vec::new(),
        reveal_seq: 0,
    }
}

/// 输入框的编辑器：活着的 surface 里 dock 下 role `omp.editor` 的卡片里的 `editor` 节点。
fn find_composer_editor(snapshot: &DocumentSnapshot) -> Option<(String, String)> {
    for surface in &snapshot.surfaces {
        if !surface.live {
            continue;
        }
        let nodes: HashMap<&str, &crate::tsp::document::DocNode> =
            surface.nodes.iter().map(|node| (node.id.as_str(), node)).collect();
        if !nodes.contains_key("dock") {
            continue;
        }
        // 按文档顺序从 dock 往下找；快照的 nodes 顺序是插入顺序，这里按 children 深度优先。
        let mut stack = vec!["dock".to_string()];
        let mut card = None;
        while let Some(current) = stack.pop() {
            let Some(node) = nodes.get(current.as_str()) else {
                continue;
            };
            if node.role() == Some("omp.editor") {
                card = Some(node.id.clone());
                break;
            }
            for child in node.c.iter().rev() {
                stack.push(child.clone());
            }
        }
        let Some(card) = card else {
            continue;
        };
        let mut stack = vec![card];
        while let Some(current) = stack.pop() {
            let Some(node) = nodes.get(current.as_str()) else {
                continue;
            };
            if node.k == "editor" {
                return Some((surface.id.clone(), node.id.clone()));
            }
            for child in node.c.iter().rev() {
                stack.push(child.clone());
            }
        }
    }
    None
}
