// TSP 任务的运行时：一个任务 = 一个项目目录 + 一个 omp 会话 + （存活时）一个伪终端里的交互式 omp（TspSession）。
// 状态来自 omp 发来的节点树和 OSC 7501；状态机是 machine.rs。和 Electron 版 src/main/tasks/tsp-runner.ts 对齐。
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::tsp::commands::{TspCommands, TspCommandsHost};
use crate::tsp::composer::{agent_hub_open, live_screen_open, ComposerInfo};
use crate::tsp::document::{DocBlob, DocumentSnapshot, TspDocument};
use crate::tsp::run_status::{apply_run_status, begin_run, observe_gate, turn_result, RunSignal};
use crate::tsp::session::{LaunchSpec, TspSession, TspSessionBatch, TspSessionCallbacks, TspSessionExit, TspSessionOptions};
use crate::tsp::task_status::{derive_task_status, has_running_work, resolve_task_status, TspStatusInfo, WaitKind};

use super::machine::{transition, MachineInput, MachineState};
use super::registry::{path_key, Project, TaskRecord};

pub const TSP_ASK_DIALOG_ID: &str = "tsp-ask";
pub const TSP_APPROVAL_DIALOG_ID: &str = "tsp-approval";
pub const TSP_MODAL_DIALOG_ID: &str = "tsp-modal";
/// 面板开着时往 omp 发消息的 reject 消息（渲染进程按 `screen_open` 识别后给文案）。
pub const TSP_SCREEN_OPEN: &str =
    "screen_open: an omp panel (such as the Agent Hub) is open; close it before sending";
const INITIAL_COLS: u16 = 100;
const COMPOSER_TIMEOUT_MS: u64 = 30_000;

/// `to` 的父会话是 `from`，或反过来：omp 19.2 回溯 / 撤销回溯换文件。
fn is_rewind_switch(from: &str, to: &str) -> bool {
    let header = |file: &str| {
        crate::features::history::session_header::read_session_header(std::path::Path::new(file))
            .ok()
            .flatten()
    };
    let (Some(from_header), Some(to_header)) = (header(from), header(to)) else {
        return false;
    };
    let parent_is =
        |parent: Option<&str>, file: &str| parent.is_some_and(|parent| path_key(parent) == path_key(file));
    parent_is(to_header.parent_session.as_deref(), from)
        || parent_is(from_header.parent_session.as_deref(), to)
}

fn session_file_missing(file: &str) -> bool {
    match std::fs::metadata(file) {
        Err(error) => matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
        Ok(_) => false,
    }
}

/// 运行中"等这一轮结束再发"：交给 omp 的 `/queue`；命令 / shell / eval 原样发。
pub fn follow_up_text(text: &str) -> String {
    if text.starts_with(['/', '!', '$']) {
        text.to_string()
    } else {
        format!("/queue {text}")
    }
}

/// 任务运行时对池的依赖：持久化、事件、启动参数。
pub trait RunnerHost: Send + Sync {
    fn persist(&self, id: &str, patch: Value) -> Result<TaskRecord, String>;
    fn is_foreground(&self, id: &str) -> bool;
    fn on_state(&self, state: Value);
    fn on_batch(&self, batch: Value);
    fn on_btw(&self, payload: Value);
    fn on_notice(&self, notice: Value);
    fn on_composer_prefill(&self, draft: Value);
    fn build_launch(&self, record: &TaskRecord, project: &Project) -> Result<LaunchSpec, String>;
    /// 模型目录（omp models --json），任务状态里的模型名按它换成完整 ModelOption。
    fn model_catalog(&self) -> Vec<Value>;
    /// omp 的默认模型（输入框卡片和任务记录都没有模型时显示）。
    fn default_model(&self) -> Option<Value>;
    fn assert_can_start(&self) -> Result<(), String>;
    fn appearance(&self) -> (bool, bool);
    /// 会话文件是否正被别的 omp 进程占着；默认不检查（测试 / 无租约的实现）。
    fn session_in_use(&self, _session_file: &str) -> Result<bool, String> {
        Ok(false)
    }
    fn workflow_runs(&self, _cwd: &str, _session_file: Option<&str>) -> Vec<Value> {
        Vec::new()
    }
    fn staged_images_dir(&self, _task_id: &str) -> Option<std::path::PathBuf> {
        None
    }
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
    composer: Mutex<Option<ComposerInfo>>,
    composer_facts: Mutex<crate::tsp::facts::ComposerFacts>,
    todo_phases: Mutex<Vec<Value>>,
    workflows: Mutex<Vec<Value>>,
    workflow_read_at: Mutex<Option<Instant>>,
    catalog: Mutex<Vec<Value>>,
    default_model: Mutex<Option<Value>>,
    workspace_dirs: Mutex<Vec<String>>,
    /// 本会话被 /命令改过的开关值（null = 没动过，界面用配置默认值补）。
    session_toggles: Mutex<Value>,
    seen_toasts: Mutex<Vec<String>>,
    goal_fact: Mutex<Option<crate::tsp::goal::GoalFact>>,
    goal_record: Mutex<Option<crate::tsp::goal::GoalRecord>>,
    goal: Mutex<Option<Value>>,
    goal_fallback: Mutex<String>,
    /// 刚在选择器里选的模型：目录里有重名的显示名时以它为准。
    chosen_key: Mutex<Option<(String, String)>>,
    /// 切思考强度时实际转过一圈看到的档位（`provider/model-id` → 档位）。
    observed_levels: Mutex<HashMap<String, Vec<String>>>,
    /// `/slow` 的状态：omp 没有状态节点，按 toast 记；一开始未知，当关。
    slow_enabled: AtomicBool,
    /// 会话文件里的原始标题（可能带 ` · #12` 后缀）。
    session_title: Mutex<Option<String>>,
    /// 标题里的 PR 号（TaskState.prNumber）。
    pr_number: Mutex<Option<i64>>,
    /// 读标题的节流：文档每帧都变，标题不需要每帧读。
    title_read_at: Mutex<Option<Instant>>,
    /// /btw 镜像（BtwHistoryRecord 的 JSON），按 createdAt 从新到旧。
    btw_records: Mutex<Vec<Value>>,
    btw_seq: AtomicU64,
    btw_closed_overlay: Mutex<Option<String>>,
    btw_driving: AtomicBool,
    /// omp 的输入框里有 studio 没写的文字时，正在把它搬走的标记（重复帧不重复发）。
    editor_clearing: Mutex<Option<String>>,
    /// 界面操作队列（切模型、切思考强度、压缩……一次只做一个）。
    ui_lock: Mutex<()>,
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

fn matches_model_key(model: &Value, provider: &str, model_id: &str) -> bool {
    let key = model.get("key");
    key.and_then(|key| key.get("provider")).and_then(Value::as_str) == Some(provider)
        && key.and_then(|key| key.get("modelId")).and_then(Value::as_str) == Some(model_id)
}

fn model_key(model: &Value) -> Option<(String, String)> {
    let key = model.get("key")?;
    Some((
        key.get("provider")?.as_str()?.to_string(),
        key.get("modelId")?.as_str()?.to_string(),
    ))
}

fn resolve_model(
    record: &TaskRecord,
    composer: Option<&ComposerInfo>,
    catalog: &[Value],
    chosen: Option<&(String, String)>,
) -> Option<Value> {
    // 刚在选择器里选的模型最准：同名模型可能来自不同 provider。
    if let Some((provider, model_id)) = chosen {
        if let Some(found) = catalog
            .iter()
            .find(|model| matches_model_key(model, provider, model_id))
        {
            return Some(found.clone());
        }
    }
    let record_key = record.model.as_ref();
    if let Some(name) = composer.and_then(|info| info.model_name.as_deref()) {
        if let Some(record_key) = record_key {
            if let Some(found) = catalog.iter().find(|model| {
                matches_model_key(model, &record_key.provider, &record_key.model_id)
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
    catalog
        .iter()
        .find(|model| matches_model_key(model, &record_key.provider, &record_key.model_id))
        .cloned()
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
            composer_facts: Mutex::new(crate::tsp::facts::ComposerFacts::default()),
            todo_phases: Mutex::new(Vec::new()),
            workflows: Mutex::new(Vec::new()),
            workflow_read_at: Mutex::new(None),
            catalog: Mutex::new(Vec::new()),
            default_model: Mutex::new(None),
            workspace_dirs: Mutex::new(Vec::new()),
            session_toggles: Mutex::new(json!({
                "skillful": Value::Null,
                "extendedContext": Value::Null,
                "computer": Value::Null,
                "advisor": Value::Null,
                "browser": Value::Null,
                "prewalk": Value::Null,
            })),
            seen_toasts: Mutex::new(Vec::new()),
            goal_fact: Mutex::new(None),
            goal_record: Mutex::new(None),
            goal: Mutex::new(None),
            goal_fallback: Mutex::new(String::new()),
            chosen_key: Mutex::new(None),
            observed_levels: Mutex::new(HashMap::new()),
            slow_enabled: AtomicBool::new(false),
            session_title: Mutex::new(None),
            pr_number: Mutex::new(None),
            title_read_at: Mutex::new(None),
            btw_records: Mutex::new(Vec::new()),
            btw_seq: AtomicU64::new(0),
            btw_closed_overlay: Mutex::new(None),
            btw_driving: AtomicBool::new(false),
            editor_clearing: Mutex::new(None),
            ui_lock: Mutex::new(()),
            disposed: AtomicBool::new(false),
            start_lock: Mutex::new(()),
        })
    }

    pub fn record(&self) -> TaskRecord {
        self.record.lock().clone()
    }

    pub fn pr_number(&self) -> Option<i64> {
        *self.pr_number.lock()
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
        let model = self
            .resolve_current_model(&record, composer.as_ref())
            .or_else(|| self.default_model.lock().clone());
        let thinking_level = composer
            .as_ref()
            .and_then(|info| info.effort.clone())
            .or_else(|| record.thinking_level.clone());
        let thinking_levels = model
            .as_ref()
            .map(|model| self.thinking_levels_for(model))
            .unwrap_or(Value::Null);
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
        let facts = self.composer_facts.lock().clone();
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
            "todoPhases": self.todo_phases.lock().clone(),
            "cwd": self.cwd(),
            "worktreeBranch": record.worktree_branch,
            "runStartedAt": if working { json!(self.run_started_at.load(Ordering::SeqCst)) } else { Value::Null },
            "fastMode": { "enabled": fast, "active": fast },
            "slowMode": { "supported": true, "enabled": self.slow_enabled.load(Ordering::SeqCst), "scope": Value::Null },
            "goal": self.goal.lock().clone(),
            "sessionToggles": self.session_toggles.lock().clone(),
            "workspaceDirs": self.workspace_dirs.lock().clone(),
            "restartable": self.restartable(),
            "loaderText": nodes.loader,
            "prNumber": self.pr_number.lock().map(Value::from).unwrap_or(Value::Null),
            "contextCompaction": facts.compaction.clone(),
            "composerMode": facts.mode.clone(),
            "extStatuses": facts.ext_statuses.clone(),
            "fallbackModel": Value::Null,
            "credentialPins": {},
            "revivedSubagents": {},
            "agentStartedAt": {},
            "workflows": self.workflows.lock().clone(),
        })
    }

    pub fn publish(&self) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        self.host.on_state(self.state_json());
    }

    fn resolve_current_model(&self, record: &TaskRecord, composer: Option<&ComposerInfo>) -> Option<Value> {
        let catalog = self.catalog.lock();
        let chosen = self.chosen_key.lock();
        resolve_model(record, composer, &catalog, chosen.as_ref())
    }

    /// 当前模型的档位列表：切思考强度转满一圈看到的优先，其次目录里报的 efforts。
    fn thinking_levels_for(&self, model: &Value) -> Value {
        let observed = model_key(model)
            .and_then(|(provider, model_id)| {
                self.observed_levels
                    .lock()
                    .get(&format!("{provider}/{model_id}"))
                    .cloned()
            });
        match observed {
            Some(levels) => Value::Array(levels.into_iter().map(Value::String).collect()),
            None => thinking_levels_of(model),
        }
    }

    /// 切思考强度转满一圈看到的档位：记成当前模型的档位并重算（变了会发布）。
    fn set_observed_levels(&self, levels: Vec<String>) {
        let record = self.record.lock().clone();
        let composer = self.composer.lock().clone();
        let Some(model) = self.resolve_current_model(&record, composer.as_ref()) else {
            return;
        };
        let Some((provider, model_id)) = model_key(&model) else {
            return;
        };
        self.observed_levels
            .lock()
            .insert(format!("{provider}/{model_id}"), levels);
        self.publish();
    }

    /// 按当前文档重读输入框卡片（命令改完 omp 的控件之后）。
    fn sync_composer(&self) {
        let Some(session) = self.session.lock().clone() else {
            return;
        };
        let Ok(next) = session.probe(crate::tsp::composer::derive_composer_info) else {
            return;
        };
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

        let mut record = self.record.lock().clone();
        if record
            .worktree_path
            .as_deref()
            .is_some_and(|path| !Path::new(path).is_dir())
        {
            let message = "the task's worktree no longer exists".to_string();
            self.apply(MachineInput::StartFailed(task_error("worktree_missing", &message)));
            self.publish();
            return Err(message);
        }
        if let Some(file) = record.session_file.as_deref() {
            if session_file_missing(file) {
                let message = "the task's session file no longer exists".to_string();
                self.apply(MachineInput::StartFailed(task_error("session_missing", &message)));
                self.publish();
                return Err(message);
            }
            if self.host.session_in_use(file).unwrap_or(false) {
                let message = "the task's session is held by another omp process".to_string();
                self.apply(MachineInput::StartFailed(task_error("session_in_use", &message)));
                self.publish();
                return Err(message);
            }
        }
        if record
            .cwd
            .as_deref()
            .is_some_and(|path| !Path::new(path).is_dir())
        {
            log::warn!(
                "task {} working directory no longer exists, falling back to the default",
                self.id
            );
            if let Ok(next) = self.host.persist(&self.id, json!({ "cwd": null })) {
                record = next;
                *self.record.lock() = record.clone();
            }
        }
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

        *self.composer_facts.lock() = crate::tsp::facts::ComposerFacts::default();
        self.todo_phases.lock().clear();
        self.workflows.lock().clear();
        *self.workflow_read_at.lock() = None;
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

        // `/slow`、刚选的模型是会话（进程）级的：新进程从记录里的模型和"关"开始。
        *self.chosen_key.lock() = None;
        self.slow_enabled.store(false, Ordering::SeqCst);
        *self.session_toggles.lock() = json!({
            "skillful": Value::Null,
            "extendedContext": Value::Null,
            "computer": Value::Null,
            "advisor": Value::Null,
            "browser": Value::Null,
            "prewalk": Value::Null,
        });
        self.seen_toasts.lock().clear();
        *self.goal_fact.lock() = None;
        *self.goal_record.lock() = None;
        *self.goal.lock() = None;
        *self.goal_fallback.lock() = String::new();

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

    fn sync_workflows(&self) {
        let now = Instant::now();
        {
            let mut last = self.workflow_read_at.lock();
            if last.is_some_and(|last| now.duration_since(last) < Duration::from_secs(1)) {
                return;
            }
            *last = Some(now);
        }
        let file = self.current_session_file();
        let runs = self.host.workflow_runs(&self.cwd(), file.as_deref());
        let mut stored = self.workflows.lock();
        if *stored != runs {
            *stored = runs;
            drop(stored);
            self.publish();
        }
    }

    fn handle_change(&self, doc: &TspDocument) {
        let nodes = derive_task_status(doc);
        *self.last_nodes.lock() = nodes.clone();
        self.persist_session_file();
        self.refresh_session_title();
        self.sync_status(&nodes);
        let facts = crate::tsp::facts::composer_facts(doc);
        if facts.composer {
            *self.composer_facts.lock() = facts;
        }
        *self.todo_phases.lock() = crate::tsp::facts::todo_phases(doc);
        self.sync_editor_prefill(doc);
        self.sync_workflows();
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
        self.sync_session_toggles(doc);
        self.sync_btw(doc);
        self.sync_goal(doc);
        if self.status() == "idle" && !has_running_work(doc) {
            // 重开按钮的可用状态可能变了。
        }
    }

    /// 文档变化时读新出现的状态 toast，合进 sessionToggles；变了才发布。
    fn current_session_file(&self) -> Option<String> {
        if let Some(file) = self.pending_session_file.lock().clone() {
            return Some(file);
        }
        self.record.lock().session_file.clone()
    }

    /// 输入框卡片的目标事实变化时，重读会话文件尾部，合成 TaskState.goal；卡片不在时沿用上次。
    fn sync_goal(&self, doc: &crate::tsp::document::TspDocument) {
        use crate::tsp::goal::{derive_goal_fact, read_goal_session, task_goal_from_fact};
        let Some(fact) = derive_goal_fact(doc) else {
            return;
        };
        if *self.goal_fact.lock() == fact {
            return;
        }
        *self.goal_fact.lock() = fact.clone();
        let record = if fact.is_some() {
            self.current_session_file()
                .and_then(|file| read_goal_session(&file))
                .and_then(|state| state.record)
        } else {
            None
        };
        let goal = fact.as_ref().map(|fact| {
            task_goal_from_fact(fact, record.as_ref(), &self.goal_fallback.lock())
        });
        *self.goal_record.lock() = record;
        *self.goal.lock() = goal;
        self.publish();
    }

    fn sync_session_toggles(&self, doc: &crate::tsp::document::TspDocument) {
        use crate::tsp::toggles::{fresh_toasts, parse_toggle_toast, ToggleObservation};
        let current = crate::tsp::composer::status_toast_texts(doc);
        let fresh = {
            let mut seen = self.seen_toasts.lock();
            let fresh = fresh_toasts(&seen, &current);
            *seen = current;
            fresh
        };
        if fresh.is_empty() {
            return;
        }
        let mut toggles = self.session_toggles.lock();
        let mut changed = false;
        for text in fresh {
            let Some(observation) = parse_toggle_toast(&text) else {
                continue;
            };
            let (name, value) = match observation {
                ToggleObservation::OnOff { name: "slow", on } => {
                    if self.slow_enabled.swap(on, Ordering::SeqCst) != on {
                        changed = true;
                    }
                    continue;
                }
                ToggleObservation::OnOff { name, on } => (name, Value::Bool(on)),
                ToggleObservation::Browser(mode) => ("browser", Value::String(mode)),
                ToggleObservation::Prewalk(message) => ("prewalk", Value::String(message)),
            };
            if name == "fast" {
                continue;
            }
            if let Some(slot) = toggles.get_mut(name) {
                if *slot != value {
                    *slot = value;
                    changed = true;
                }
            }
        }
        drop(toggles);
        if changed {
            self.publish();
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
        self.workspace_dirs.lock().clear();
        *self.composer_facts.lock() = crate::tsp::facts::ComposerFacts::default();
        self.todo_phases.lock().clear();
        self.workflows.lock().clear();
        *self.workflow_read_at.lock() = None;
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

    /// 从会话文件读 omp 的标题（title_change / title / session 头），更新 PR 号和标题。
    /// 文档每帧都变，最多一秒读一次；会话文件可能很大，只读头尾。
    fn refresh_session_title(&self) {
        let now = Instant::now();
        {
            let mut last = self.title_read_at.lock();
            if last.is_some_and(|last| now.duration_since(last) < Duration::from_secs(1)) {
                return;
            }
            *last = Some(now);
        }
        let Some(file) = self.current_session_file() else {
            return;
        };
        let Ok(mut handle) = std::fs::File::open(&file) else {
            return;
        };
        use std::io::{Read, Seek, SeekFrom};
        let size = handle.metadata().map(|meta| meta.len()).unwrap_or(0);
        let mut head = vec![0u8; size.min(64 * 1024) as usize];
        let read = handle.read(&mut head).unwrap_or(0);
        head.truncate(read);
        let mut tail = Vec::new();
        if size > 128 * 1024 {
            let _ = handle.seek(SeekFrom::End(-(128 * 1024)));
            let _ = handle.read_to_end(&mut tail);
        }
        let head = String::from_utf8_lossy(&head);
        let tail = String::from_utf8_lossy(&tail);
        let mut raw: Option<String> = None;
        for line in head.lines().chain(tail.lines()) {
            let Ok(entry) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(title) = entry.get("title").and_then(Value::as_str) else {
                continue;
            };
            match entry.get("type").and_then(Value::as_str) {
                Some("title_change") | Some("title") | Some("session") => raw = Some(title.to_string()),
                _ => {}
            }
        }
        let Some(raw) = raw else {
            return;
        };
        let previous = self.session_title.lock().replace(raw.clone());
        if previous.as_deref() == Some(raw.as_str()) {
            return;
        }
        let pr = omp_title_pull_request(&raw);
        let clean = clean_omp_title(&raw);
        let mut changed = false;
        {
            let mut number = self.pr_number.lock();
            if *number != pr {
                *number = pr;
                changed = true;
            }
        }
        if !clean.is_empty() {
            let record = self.record.lock().clone();
            let previous_clean = previous.as_deref().map(clean_omp_title).unwrap_or_default();
            if record.title.is_empty() || record.title == previous_clean {
                if record.title != clean {
                    if let Ok(record) = self.host.persist(&self.id, json!({ "title": clean })) {
                        *self.record.lock() = record;
                        changed = true;
                    }
                }
            }
        }
        if changed {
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
        let previous = self.record.lock().session_file.clone();
        let mut patch = json!({ "sessionFile": file });
        if let Some(previous) = previous.filter(|previous| previous != &file) {
            if is_rewind_switch(&previous, &file) {
                let mut left = self
                    .record
                    .lock()
                    .left_session_files
                    .clone()
                    .unwrap_or_default();
                if !left
                    .iter()
                    .any(|candidate| path_key(candidate) == path_key(&previous))
                {
                    left.push(previous);
                }
                patch["leftSessionFiles"] = json!(left);
            }
        }
        match self.host.persist(&self.id, patch) {
            Ok(record) => *self.record.lock() = record,
            Err(error) => log::warn!("task {} persisting its session file failed: {error}", self.id),
        }
        self.refresh_session_title();
    }

    fn touch(&self, at: i64) {
        self.last_active.store(at, Ordering::SeqCst);
        let _ = self.host.persist(&self.id, json!({ "updatedAt": at }));
    }

    // ───── 操作 ─────

    /// 会话文件被删后从记录里清掉，下一次 start 不带 `--resume`，在同一个任务里开新会话。
    fn clear_session_file(&self) -> Result<(), String> {
        let record = self.host.persist(&self.id, json!({ "sessionFile": null }))?;
        *self.record.lock() = record;
        *self.pending_session_file.lock() = None;
        Ok(())
    }

    pub fn send_prompt(self: &Arc<Self>, text: String) -> Result<(), String> {
        if self
            .machine
            .lock()
            .error
            .as_ref()
            .and_then(|error| error.get("kind"))
            .and_then(Value::as_str)
            == Some("session_missing")
        {
            self.clear_session_file()?;
        }
        self.start()?;
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let target = self.await_composer(&session, true)?;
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

    pub fn send_prompt_images(self: &Arc<Self>, text: String, images: Vec<(String, String)>) -> Result<(), String> {
        self.start()?;
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let target = self.await_composer(&session, true)?;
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
        let staged = match self.stage_images(&images) {
            Ok(files) => files,
            Err(error) => return Err(error),
        };
        let result = self.send_staged_images(&session, target, &text, &staged);
        if result.is_err() {
            for file in &staged {
                let _ = std::fs::remove_file(file);
            }
        }
        result
    }

    fn stage_images(&self, images: &[(String, String)]) -> Result<Vec<String>, String> {
        use base64::Engine;
        let dir = self
            .host
            .staged_images_dir(&self.id)
            .unwrap_or_else(|| std::env::temp_dir().join("omp-studio-images").join(&self.id));
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let stamp = now_ms();
        let mut files = Vec::new();
        for (index, (mime, data)) in images.iter().enumerate() {
            let extension = match mime.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                "image/gif" => "gif",
                _ => return Err(format!("unsupported image type {mime}")),
            };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|error| format!("image data is not base64: {error}"))?;
            let file = dir.join(format!("{stamp}-{index}.{extension}"));
            std::fs::write(&file, bytes).map_err(|error| error.to_string())?;
            files.push(file.to_string_lossy().into_owned());
        }
        Ok(files)
    }

    fn send_staged_images(
        &self,
        session: &Arc<TspSession>,
        target: (String, String),
        text: &str,
        files: &[String],
    ) -> Result<(), String> {
        use crate::tsp::image_paste::{append_editor_event, image_paste_keys, image_paste_parts};
        if let Ok(Some(editor)) = session.probe(crate::tsp::composer::find_composer_editor) {
            if !editor.text.is_empty() {
                let len = editor.text.encode_utf16().count();
                session.send_event(json!({
                    "ev": "edit", "sf": editor.sf, "id": editor.id,
                    "from": 0, "to": len, "text": "", "cursor": 0, "len": len,
                }));
                std::thread::sleep(Duration::from_millis(80));
            }
        }
        for part in image_paste_parts(text, files.len()) {
            match part {
                crate::tsp::image_paste::ImagePart::Text(chunk) => {
                    let editor = session
                        .probe(crate::tsp::composer::find_composer_editor)
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| crate::tsp::composer::ComposerEditor {
                            sf: target.0.clone(),
                            id: target.1.clone(),
                            text: String::new(),
                        });
                    let before = editor.text.clone();
                    session.send_event(append_editor_event(&editor, &chunk));
                    session.wait_for(
                        move |doc| {
                            crate::tsp::composer::find_composer_editor(doc)
                                .filter(|editor| editor.text != before)
                        },
                        Duration::from_millis(10_000),
                        "omp's input box did not take the text",
                    )?;
                }
                crate::tsp::image_paste::ImagePart::Image(index) => {
                    let before = session
                        .probe(crate::tsp::composer::pending_image_count)
                        .unwrap_or(0);
                    let file = files.get(index).ok_or_else(|| "missing staged image".to_string())?;
                    session.send_keys(image_paste_keys(file));
                    session.wait_for(
                        move |doc| (crate::tsp::composer::pending_image_count(doc) > before).then_some(()),
                        Duration::from_millis(10_000),
                        "omp did not attach the image",
                    )?;
                }
            }
        }
        session.send_event(json!({
            "ev": "action", "sf": target.0, "id": target.1, "act": "submit",
        }));
        session.wait_for(
            |doc| {
                crate::tsp::composer::find_composer_editor(doc)
                    .filter(|editor| editor.text.is_empty())
                    .map(|_| ())
            },
            Duration::from_millis(10_000),
            "omp did not submit the message",
        )?;
        Ok(())
    }

    fn await_composer(
        &self,
        session: &Arc<TspSession>,
        allow_approval: bool,
    ) -> Result<(String, String), String> {
        let deadline = Instant::now() + Duration::from_millis(COMPOSER_TIMEOUT_MS);
        loop {
            let state = session.probe(move |document| {
                if live_screen_open(document) || agent_hub_open(document) {
                    return Some(Err(TSP_SCREEN_OPEN.to_string()));
                }
                let info = derive_task_status(document);
                if let Some(ask) = &info.ask {
                    // 审批在等时用户消息照发（omp 会拒绝审批并把消息当插话）；切模型、斜杠命令不碰它。
                    if !(allow_approval && ask.approval) {
                        return Some(Err(crate::tsp::composer::TSP_COMPOSER_UNAVAILABLE.to_string()));
                    }
                }
                crate::tsp::composer::find_composer_editor(document)
                    .map(|editor| Ok((editor.sf, editor.id)))
            })?;
            match state {
                Some(Ok(target)) => return Ok(target),
                Some(Err(error)) => return Err(error),
                None => {}
            }
            if Instant::now() >= deadline {
                return Err("omp's input box is not available".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // ───── 会话命令（切模型、思考强度、快慢模式、压缩、斜杠命令） ─────

    fn commands(self: &Arc<Self>) -> TspCommands {
        TspCommands::new(Arc::new(RunnerCommands {
            runner: Arc::clone(self),
        }))
    }

    pub fn delete_session(self: &Arc<Self>, file: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().delete_session(file)
    }

    pub fn set_model(self: &Arc<Self>, provider: &str, model_id: &str) -> Result<(), String> {
        if provider.trim().is_empty() || model_id.trim().is_empty() {
            return Err("model key is empty".into());
        }
        if provider.chars().any(char::is_control) || model_id.chars().any(char::is_control) {
            return Err("model key contains control characters".into());
        }
        let result = {
            let _guard = self.ui_lock.lock();
            self.commands().set_model(provider, model_id)
        };
        if result.is_ok() {
            // 下次 `--resume` 用这个模型：和 Electron 版一样记进任务记录。
            if let Ok(record) = self
                .host
                .persist(&self.id, json!({ "model": { "provider": provider, "modelId": model_id } }))
            {
                *self.record.lock() = record;
                self.publish();
            }
        }
        result
    }

    pub fn set_thinking_level(self: &Arc<Self>, level: &str) -> Result<(), String> {
        let result = {
            let _guard = self.ui_lock.lock();
            self.commands().set_thinking_level(level)
        };
        if result.is_ok() {
            // omp 会把档位钳到模型支持的档位：记它实际显示的，下次 `--resume` 用。
            let effective = self
                .composer
                .lock()
                .as_ref()
                .and_then(|info| info.effort.clone())
                .unwrap_or_else(|| level.to_string());
            if let Ok(record) = self
                .host
                .persist(&self.id, json!({ "thinkingLevel": effective }))
            {
                *self.record.lock() = record;
                self.publish();
            }
        }
        result
    }

    pub fn set_fast_mode(self: &Arc<Self>, enabled: bool) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().set_fast_mode(enabled)
    }

    pub fn set_slow_mode(self: &Arc<Self>, enabled: bool) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().set_slow_mode(enabled)
    }

    pub fn focus_subagent(self: &Arc<Self>, name: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().focus_subagent(name)
    }

    pub fn steer_subagent(self: &Arc<Self>, name: &str, text: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().steer_subagent(name, text)
    }

    pub fn kill_subagent(self: &Arc<Self>, name: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().kill_subagent(name)
    }

    pub fn revive_subagent(self: &Arc<Self>, name: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().revive_subagent(name)
    }

    pub fn rewind_to(self: &Arc<Self>, entry_id: &str, summarize: bool) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().rewind_to(entry_id, summarize)
    }

    pub fn goal(self: &Arc<Self>, op: &str, objective: Option<&str>) -> Result<Value, String> {
        let _guard = self.ui_lock.lock();
        self.commands().goal(op, objective)
    }

    pub fn compact(self: &Arc<Self>) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().compact()
    }

    pub fn handoff(self: &Arc<Self>) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().handoff()
    }

    pub fn submit_queued_messages(self: &Arc<Self>) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        self.commands().submit_queued_messages()
    }

    pub fn run_task_command(self: &Arc<Self>, cmd: &Value) -> Result<String, String> {
        let _guard = self.ui_lock.lock();
        let kind = cmd.get("kind").and_then(Value::as_str).unwrap_or_default();
        let reply = self.commands().run_task_command(cmd)?;
        if matches!(kind, "dirs" | "addDir" | "removeDir") {
            self.apply_workspace_dirs_output(&reply)?;
        }
        Ok(reply)
    }

    pub fn workspace_dirs(&self) -> Vec<String> {
        self.workspace_dirs.lock().clone()
    }

    /// omp 的 /dirs /add-dir /remove-dir 输出 -> TaskState.workspaceDirs；拒绝或认不出时返回原文错误。
    pub fn apply_workspace_dirs_output(&self, raw: &str) -> Result<Vec<String>, String> {
        use crate::tsp::dirs::{parse_dirs_output, DirsOutput};
        match parse_dirs_output(raw) {
            DirsOutput::Dirs { dirs, .. } => {
                let changed = {
                    let mut current = self.workspace_dirs.lock();
                    if *current == dirs {
                        false
                    } else {
                        *current = dirs.clone();
                        true
                    }
                };
                if changed {
                    self.publish();
                }
                Ok(dirs)
            }
            DirsOutput::Rejected { message, .. } => Err(message),
            DirsOutput::Unparsed { text } => Err(if text.trim().is_empty() {
                "omp returned no output".to_string()
            } else {
                text
            }),
        }
    }

    /// 模型目录（omp models --json 的缓存；还没读过时现读一次）。
    pub fn list_models(&self) -> Vec<Value> {
        let cached = self.catalog.lock().clone();
        if !cached.is_empty() {
            return cached;
        }
        let catalog = self.host.model_catalog();
        if !catalog.is_empty() {
            *self.catalog.lock() = catalog.clone();
        }
        catalog
    }

    pub fn read_context(self: &Arc<Self>) -> Result<Option<Value>, String> {
        let _guard = self.ui_lock.lock();
        let report = self.commands().read_context()?;
        Ok(report.map(|report| serde_json::to_value(report).unwrap_or(Value::Null)))
    }

    pub fn read_context_detail(self: &Arc<Self>) -> Result<Option<Value>, String> {
        let _guard = self.ui_lock.lock();
        let detail = self.commands().read_context_detail()?;
        Ok(detail.map(|detail| serde_json::to_value(detail).unwrap_or(Value::Null)))
    }

    pub fn stop(&self) -> Value {
        let empty = json!({
            "steering": [], "followUp": [], "imagesDropped": false,
            "truncated": false, "aborted": true, "backgroundWork": false,
        });
        let session = self.session.lock().clone();
        let Some(session) = session else {
            return empty;
        };
        if !self.machine.lock().working {
            return empty;
        }
        let before = session
            .probe(crate::tsp::composer::find_composer_editor)
            .ok()
            .flatten()
            .map(|editor| editor.text)
            .unwrap_or_default();
        let had_queue = session
            .probe(crate::tsp::composer::has_queued_messages)
            .ok()
            .unwrap_or(false);
        self.stop_requested.store(true, Ordering::SeqCst);
        if had_queue {
            *self.editor_clearing.lock() = Some(String::new());
        }
        session.send_keys("\x1b".into());
        let mut steering = Vec::new();
        if had_queue {
            let previous = before.clone();
            if let Ok(editor) = session.wait_for(
                move |doc| {
                    crate::tsp::composer::find_composer_editor(doc)
                        .filter(|editor| !editor.text.trim().is_empty() && editor.text != previous)
                },
                Duration::from_millis(1_500),
                "omp did not return the queued message to its input box",
            ) {
                let text = editor.text.trim().to_string();
                if !text.is_empty() {
                    *self.editor_clearing.lock() = Some(text.clone());
                    let length = editor.text.encode_utf16().count();
                    session.send_event(json!({
                        "ev": "edit", "sf": editor.sf, "id": editor.id,
                        "from": 0, "to": length, "text": "", "cursor": 0, "len": length,
                    }));
                    steering.push(json!({ "text": text }));
                }
            }
        }
        json!({
            "steering": steering, "followUp": [], "imagesDropped": false,
            "truncated": false, "aborted": true, "backgroundWork": false,
        })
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

/// 命令层对运行时的依赖（`TspCommandsHost`）；持有 Arc 才能起进程。
struct RunnerCommands {
    runner: Arc<TspRunner>,
}

impl TspCommandsHost for RunnerCommands {
    fn start(&self) -> Result<(), String> {
        self.runner.start()
    }

    fn session(&self) -> Option<Arc<TspSession>> {
        self.runner.session.lock().clone()
    }

    fn await_composer(&self) -> Result<(String, String), String> {
        let session = self
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        self.runner.await_composer(&session, false)
    }

    fn working(&self) -> bool {
        self.runner.machine.lock().working
    }

    fn composer_info(&self) -> Option<ComposerInfo> {
        self.runner.composer.lock().clone()
    }

    fn chosen_key(&self) -> Option<(String, String)> {
        self.runner.chosen_key.lock().clone()
    }

    fn set_chosen_key(&self, key: Option<(String, String)>) {
        *self.runner.chosen_key.lock() = key;
    }

    fn sync_composer(&self) {
        self.runner.sync_composer();
    }

    fn goal(&self) -> Option<Value> {
        self.runner.goal.lock().clone()
    }

    fn expect_goal_objective(&self, objective: &str) {
        *self.runner.goal_fallback.lock() = objective.to_string();
    }

    fn set_slow_enabled(&self, enabled: bool) {
        self.runner.slow_enabled.store(enabled, Ordering::SeqCst);
        self.runner.publish();
    }

    fn set_observed_thinking_levels(&self, levels: Vec<String>) {
        self.runner.set_observed_levels(levels);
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

fn strip_icon_glyphs(text: &str) -> String {
    text.chars()
        .filter(|ch| !matches!(*ch as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD))
        .collect::<String>()
        .trim()
        .to_string()
}

fn omp_title_pull_request(raw: &str) -> Option<i64> {
    let title = strip_icon_glyphs(raw);
    let (_, number) = title.rsplit_once(" · #")?;
    let number = number.trim();
    if number.is_empty() || !number.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

fn clean_omp_title(raw: &str) -> String {
    let title = strip_icon_glyphs(raw);
    let title = match title.rsplit_once(" · #") {
        Some((head, number)) if !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit()) => head.trim(),
        _ => title.as_str(),
    };
    if title == "omp" { String::new() } else { title.to_string() }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn parses_pull_request_suffix_and_cleans_titles() {
        assert_eq!(omp_title_pull_request("Fix tests · #12"), Some(12));
        assert_eq!(omp_title_pull_request("\u{e0b0} Fix tests · #7"), Some(7));
        assert_eq!(omp_title_pull_request("Fix tests"), None);
        assert_eq!(clean_omp_title("Fix tests · #12"), "Fix tests");
        assert_eq!(clean_omp_title("omp · #12"), "");
        assert_eq!(clean_omp_title("omp"), "");
    }
}

// ───── /btw 旁路提问 ─────

fn normalize_question(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn btw_turn_json(view: &crate::tsp::btw::BtwTurnView, base: Option<&Value>, now: i64, last: bool) -> Value {
    let base = base.filter(|base| base.get("question").and_then(Value::as_str) == Some(view.question.as_str()));
    let status = if !last {
        base.and_then(|base| base.get("status")).and_then(Value::as_str).filter(|status| *status != "running").unwrap_or(view.status.as_str())
    } else {
        view.status.as_str()
    };
    let same = base.is_some_and(|base| {
        base.get("answer").and_then(Value::as_str) == Some(view.answer.as_str())
            && base.get("status").and_then(Value::as_str) == Some(status)
            && base.get("error").and_then(Value::as_str) == view.error.as_deref()
    });
    let created_at = base.and_then(|base| base.get("createdAt")).and_then(Value::as_i64).unwrap_or(now);
    let updated_at = if same {
        base.and_then(|base| base.get("updatedAt")).and_then(Value::as_i64).unwrap_or(now)
    } else {
        now
    };
    let mut value = json!({
        "question": view.question,
        "answer": view.answer,
        "status": status,
        "createdAt": created_at,
        "updatedAt": updated_at,
    });
    if let Some(error) = &view.error {
        value["error"] = json!(error);
    }
    value
}

fn btw_record_json(id: &str, turns: &[crate::tsp::btw::BtwTurnView], base: Option<&Value>, now: i64) -> Option<Value> {
    let first = turns.first()?;
    let mut record = btw_turn_json(first, base, now, turns.len() == 1);
    record["id"] = json!(id);
    record["leafId"] = base.and_then(|base| base.get("leafId")).cloned().unwrap_or(Value::Null);
    if turns.len() > 1 {
        let follow_ups: Vec<Value> = turns
            .iter()
            .enumerate()
            .skip(1)
            .map(|(index, turn)| {
                let previous = base
                    .and_then(|base| base.get("followUps"))
                    .and_then(Value::as_array)
                    .and_then(|items| items.get(index - 1));
                btw_turn_json(turn, previous, now, index + 1 == turns.len())
            })
            .collect();
        record["followUps"] = json!(follow_ups);
    }
    Some(record)
}

struct BtwDriving<'a>(&'a AtomicBool);

impl<'a> BtwDriving<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self(flag)
    }
}

impl Drop for BtwDriving<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl TspRunner {
    fn btw_record_by_question(&self, question: &str) -> Option<Value> {
        let wanted = normalize_question(question);
        self.btw_records
            .lock()
            .iter()
            .find(|record| {
                record
                    .get("question")
                    .and_then(Value::as_str)
                    .is_some_and(|value| normalize_question(value) == wanted)
            })
            .cloned()
    }

    fn btw_upsert(&self, record: Value) {
        let id = record.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
        let mut records = self.btw_records.lock();
        let previous = records
            .iter()
            .find(|candidate| candidate.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .cloned();
        if previous.as_ref() == Some(&record) {
            return;
        }
        let delta = previous.as_ref().and_then(|previous| {
            let before = previous.get("followUps").and_then(Value::as_array).and_then(|items| items.last()).unwrap_or(previous);
            let after = record.get("followUps").and_then(Value::as_array).and_then(|items| items.last()).unwrap_or(&record);
            let before_answer = before.get("answer").and_then(Value::as_str).unwrap_or_default();
            let after_answer = after.get("answer").and_then(Value::as_str).unwrap_or_default();
            let same_turns = previous.get("followUps").and_then(Value::as_array).map(Vec::len).unwrap_or(0)
                == record.get("followUps").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
            (same_turns
                && before.get("status") == after.get("status")
                && after_answer.len() > before_answer.len()
                && after_answer.starts_with(before_answer))
                .then(|| after_answer[before_answer.len()..].to_string())
        });
        if let Some(index) = records.iter().position(|candidate| candidate.get("id").and_then(Value::as_str) == Some(id.as_str())) {
            records[index] = record.clone();
        } else {
            records.push(record.clone());
        }
        records.sort_by_key(|record| std::cmp::Reverse(record.get("createdAt").and_then(Value::as_i64).unwrap_or(0)));
        records.truncate(50);
        drop(records);
        let event = match delta {
            Some(delta) if !delta.is_empty() => json!({ "type": "delta", "recordId": id, "delta": delta }),
            _ => json!({ "type": "record", "record": record }),
        };
        self.host.on_btw(json!({ "taskId": self.id, "event": event }));
    }

    fn sync_btw(&self, doc: &crate::tsp::document::TspDocument) {
        let now = now_ms();
        let view = crate::tsp::btw::find_btw_view(doc);
        let notes = crate::tsp::btw::find_btw_notes(doc);
        let mut topics: Vec<(Option<String>, Vec<crate::tsp::btw::BtwTurnView>)> = Vec::new();
        if let Some(view) = &view {
            if !view.turns.is_empty() {
                let selected = view.list.as_ref().and_then(|list| list.selected.clone());
                topics.push((selected, view.turns.clone()));
            }
        }
        for note in &notes {
            if !note.turns.is_empty() {
                topics.push((None, note.turns.clone()));
            }
        }
        for (selected, turns) in topics {
            let question = turns.first().map(|turn| turn.question.clone()).unwrap_or_default();
            let base = self.btw_record_by_question(&question);
            let id = base
                .as_ref()
                .and_then(|base| base.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(selected)
                .unwrap_or_else(|| format!("live:{}", self.btw_seq.fetch_add(1, Ordering::SeqCst) + 1));
            if let Some(record) = btw_record_json(&id, &turns, base.as_ref(), now) {
                self.btw_upsert(record);
            }
        }
        if let Some(view) = view {
            let running = crate::tsp::btw::btw_view_running(&view);
            let should_close = !self.btw_driving.load(Ordering::SeqCst) && !running && view.composer.is_none();
            let mut closed = self.btw_closed_overlay.lock();
            if should_close && closed.as_deref() != Some(view.overlay_id.as_str()) {
                if let Some(id) = view.buttons.get("close") {
                    if let Some(session) = self.session.lock().clone() {
                        let _ = session.send_event(json!({
                            "ev": "action", "sf": view.sf, "id": id, "act": "close",
                        }));
                        *closed = Some(view.overlay_id.clone());
                    }
                }
            }
        }
    }

    pub fn btw_records(&self) -> Vec<Value> {
        self.btw_records.lock().clone()
    }

    pub fn ask_btw(self: &Arc<Self>, question: &str, record_id: Option<&str>) -> Result<String, String> {
        let question = question.trim().to_string();
        if question.is_empty() {
            return Err("the question is empty".into());
        }
        if question.chars().count() > 8192 {
            return Err("the question is too long".into());
        }
        let _lock = self.ui_lock.lock();
        self.start()?;
        let _driving = BtwDriving::new(&self.btw_driving);
        let session = self.session.lock().clone().ok_or_else(|| "the omp process exited".to_string())?;
        if self.btw_records.lock().iter().any(|record| {
            record
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| status == "running")
                || record
                    .get("followUps")
                    .and_then(Value::as_array)
                    .and_then(|turns| turns.last())
                    .and_then(|turn| turn.get("status"))
                    .and_then(Value::as_str)
                    == Some("running")
        }) {
            return Err("A /btw question is still running; cancel it first".into());
        }
        let (sf, id) = self.await_composer(&session, false)?;
        if let Some(record_id) = record_id {
            return self.follow_up_btw(&session, &sf, &id, record_id, &question);
        }
        let text = format!("/btw {question}");
        session.send_event(json!({ "ev": "send", "sf": sf, "id": id, "text": text }));
        let wanted = normalize_question(&question);
        session.wait_for(
            move |doc| {
                let view = crate::tsp::btw::find_btw_view(doc);
                let note = crate::tsp::btw::find_btw_notes(doc);
                let found = view
                    .as_ref()
                    .and_then(|view| view.turns.first())
                    .or_else(|| note.first().and_then(|note| note.turns.first()))
                    .is_some_and(|turn| normalize_question(&turn.question) == wanted);
                found.then_some(())
            },
            Duration::from_secs(8),
            "omp did not open the /btw panel",
        )?;
        if let Ok(Some(doc)) = session.probe(|doc| Some(doc.clone())) {
            self.sync_btw(&doc);
        }
        let record = self
            .btw_record_by_question(&question)
            .ok_or_else(|| "the /btw record did not appear".to_string())?;
        Ok(record.get("id").and_then(Value::as_str).unwrap_or_default().to_string())
    }

    fn follow_up_btw(
        &self,
        session: &Arc<TspSession>,
        sf: &str,
        composer_id: &str,
        record_id: &str,
        question: &str,
    ) -> Result<String, String> {
        session.send_event(json!({ "ev": "send", "sf": sf, "id": composer_id, "text": "/btw" }));
        let wanted = record_id.to_string();
        session.wait_for(
            move |doc| {
                let view = crate::tsp::btw::find_btw_view(doc)?;
                let list = view.list?;
                list.items.iter().any(|item| item.record_id == wanted).then_some(())
            },
            Duration::from_secs(8),
            "omp did not open the /btw history",
        )?;
        let view = session
            .probe(|doc| crate::tsp::btw::find_btw_view(doc))?
            .ok_or_else(|| "the /btw panel closed".to_string())?;
        let list = view.list.clone().ok_or_else(|| "the /btw history has no list".to_string())?;
        let item = list
            .items
            .iter()
            .find(|item| item.record_id == record_id)
            .ok_or_else(|| "the /btw topic is not listed".to_string())?;
        session.send_event(json!({ "ev": "select", "sf": view.sf, "id": list.id, "item": item.node_id }));
        let wanted = record_id.to_string();
        session.wait_for(
            move |doc| {
                let view = crate::tsp::btw::find_btw_view(doc)?;
                (view.list.as_ref().and_then(|list| list.selected.as_deref()) == Some(wanted.as_str())
                    && view.buttons.contains_key("follow-up"))
                    .then_some(())
            },
            Duration::from_secs(6),
            "the /btw topic could not be selected",
        )?;
        let view = session
            .probe(|doc| crate::tsp::btw::find_btw_view(doc))?
            .ok_or_else(|| "the /btw panel closed".to_string())?;
        let follow = view
            .buttons
            .get("follow-up")
            .cloned()
            .ok_or_else(|| "the /btw follow-up button is missing".to_string())?;
        session.send_event(json!({ "ev": "action", "sf": view.sf, "id": follow, "act": "follow-up" }));
        session.wait_for(
            |doc| crate::tsp::btw::find_btw_view(doc).and_then(|view| view.composer.map(|composer| composer.0)),
            Duration::from_secs(6),
            "the /btw follow-up input did not appear",
        )?;
        let view = session
            .probe(|doc| crate::tsp::btw::find_btw_view(doc))?
            .ok_or_else(|| "the /btw panel closed".to_string())?;
        let (input, _) = view.composer.clone().ok_or_else(|| "the /btw follow-up input is missing".to_string())?;
        let fill = json!({
            "ev": "edit", "sf": view.sf, "id": input,
            "from": 0, "to": 0, "text": question, "cursor": question.chars().count(), "len": 0,
        });
        session.send_event(fill);
        let wanted = question.to_string();
        session.wait_for(
            move |doc| {
                let view = crate::tsp::btw::find_btw_view(doc)?;
                (view.composer.as_ref().is_some_and(|(_, text)| text.trim() == wanted.trim())).then_some(())
            },
            Duration::from_secs(6),
            "the /btw follow-up text did not reach omp",
        )?;
        let view = session
            .probe(|doc| crate::tsp::btw::find_btw_view(doc))?
            .ok_or_else(|| "the /btw panel closed".to_string())?;
        let send = view
            .buttons
            .get("send")
            .cloned()
            .ok_or_else(|| "the /btw send button is missing".to_string())?;
        session.send_event(json!({ "ev": "action", "sf": view.sf, "id": send, "act": "send" }));
        let wanted = question.to_string();
        session.wait_for(
            move |doc| {
                let view = crate::tsp::btw::find_btw_view(doc)?;
                let last = view.turns.last()?;
                (last.kind == "followUp" && normalize_question(&last.question) == normalize_question(&wanted)).then_some(())
            },
            Duration::from_secs(8),
            "the /btw follow-up did not appear",
        )?;
        Ok(record_id.to_string())
    }

    pub fn cancel_btw(&self, record_id: Option<&str>) -> Result<bool, String> {
        let _lock = self.ui_lock.lock();
        let _driving = BtwDriving::new(&self.btw_driving);
        let session = self.session.lock().clone();
        let Some(session) = session else {
            return Ok(false);
        };
        let Some(doc) = session.probe(|doc| Some(doc.clone())).ok().flatten() else {
            return Ok(false);
        };
        let view = crate::tsp::btw::find_btw_view(&doc);
        if let Some(view) = &view {
            if crate::tsp::btw::btw_view_running(view) {
                if let Some(id) = view.buttons.get("stop") {
                    session.send_event(json!({ "ev": "action", "sf": view.sf, "id": id, "act": "stop" }));
                    let sf = view.sf.clone();
                    let overlay = view.overlay_id.clone();
                    let _ = session.wait_for(
                        move |doc| {
                            let view = crate::tsp::btw::find_btw_view(doc)?;
                            (view.overlay_id != overlay || !crate::tsp::btw::btw_view_running(&view)).then_some(())
                        },
                        Duration::from_secs(6),
                        "omp did not stop the /btw answer",
                    );
                    let _ = (sf, record_id);
                    return Ok(true);
                }
            }
        }
        let notes = crate::tsp::btw::find_btw_notes(&doc);
        if let Some(note) = notes.iter().find(|note| note.turns.iter().any(|turn| turn.status == "running")) {
            session.send_event(json!({
                "ev": "action", "sf": note.sf, "id": note.id, "act": crate::tsp::btw::NOTE_STOP_ACT,
            }));
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod real_omp_tests {
    use super::*;
    use crate::tasks::registry::{ModelKey, Project, TaskRecord};
    use crate::tsp::session::LaunchSpec;
    use serde_json::Map;

    struct Host {
        record: Mutex<TaskRecord>,
        state: Mutex<Value>,
        batches: AtomicU64,
    }

    impl RunnerHost for Host {
        fn persist(&self, _id: &str, _patch: Value) -> Result<TaskRecord, String> {
            Ok(self.record.lock().clone())
        }
        fn is_foreground(&self, _id: &str) -> bool {
            true
        }
        fn on_state(&self, state: Value) {
            *self.state.lock() = state;
        }
        fn on_batch(&self, _batch: Value) {
            self.batches.fetch_add(1, Ordering::SeqCst);
        }
        fn on_btw(&self, _payload: Value) {}
        fn on_notice(&self, _notice: Value) {}
        fn on_composer_prefill(&self, _draft: Value) {}
        fn build_launch(&self, _record: &TaskRecord, project: &Project) -> Result<LaunchSpec, String> {
            let omp = crate::omp::find_omp_on_path()
                .map_err(|_| "omp on PATH is a script launcher".to_string())?
                .ok_or_else(|| "omp was not found on PATH".to_string())?;
            let mut env: HashMap<String, String> = std::env::vars().collect();
            env.insert("TERM_PROGRAM".into(), "tern".into());
            env.insert("TERM".into(), "xterm-256color".into());
            env.insert("COLORTERM".into(), "truecolor".into());
            Ok(LaunchSpec {
                command: omp,
                args: vec!["--model".into(), "local/deepseek-v4.1-flash".into()],
                cwd: project.path.clone(),
                env,
            })
        }
        fn model_catalog(&self) -> Vec<Value> {
            Vec::new()
        }
        fn default_model(&self) -> Option<Value> {
            None
        }
        fn assert_can_start(&self) -> Result<(), String> {
            Ok(())
        }
        fn appearance(&self) -> (bool, bool) {
            (true, false)
        }
    }

    #[test]
    fn completes_a_prompt_and_btw_with_real_omp() {
        if std::env::var("STUDIO_REAL_OMP").as_deref() != Ok("1") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("omp-studio-real-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = Project {
            id: "p1".into(),
            path: dir.to_string_lossy().into_owned(),
            name: "probe".into(),
            hidden: false,
            extra: Map::new(),
        };
        let record = TaskRecord {
            id: "t1".into(),
            project_id: "p1".into(),
            session_file: None,
            title: String::new(),
            created_at: 0,
            updated_at: 0,
            archived: false,
            model: Some(ModelKey { provider: "local".into(), model_id: "deepseek-v4.1-flash".into() }),
            thinking_level: None,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            fork_from: None,
            cwd: None,
            left_session_files: None,
            extra: Map::new(),
        };
        let host = Arc::new(Host {
            record: Mutex::new(record.clone()),
            state: Mutex::new(Value::Null),
            batches: AtomicU64::new(0),
        });
        let runner = TspRunner::new(record, project, host.clone());
        runner.start().expect("start omp");
        runner.send_prompt("Reply with exactly the word: pong".into()).expect("send prompt");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let state = host.state.lock().clone();
            if state.get("status").and_then(Value::as_str) == Some("idle")
                && state.get("lastTurn").and_then(|turn| turn.get("status")).and_then(Value::as_str) == Some("completed")
            {
                break;
            }
            assert!(Instant::now() < deadline, "prompt did not finish: {state}");
            std::thread::sleep(Duration::from_millis(200));
        }
        let id = runner.ask_btw("Reply with exactly the word: ping", None).expect("ask btw");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let records = runner.btw_records();
            if records.iter().any(|record| {
                record.get("id").and_then(Value::as_str) == Some(id.as_str())
                    && record.get("status").and_then(Value::as_str) == Some("complete")
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "btw did not finish: {records:?}");
            std::thread::sleep(Duration::from_millis(200));
        }
        runner.close();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl TspRunner {
    /// omp 自己往输入框里写了东西（Ctrl+R 历史、取回排队消息、预填）：搬进 studio 的输入框并清空 omp 那边。
    fn sync_editor_prefill(&self, doc: &crate::tsp::document::TspDocument) {
        if self.btw_driving.load(Ordering::SeqCst) {
            return;
        }
        let Some(editor) = crate::tsp::composer::find_composer_editor(doc) else {
            return;
        };
        let text = editor.text.trim().to_string();
        if text.is_empty() {
            *self.editor_clearing.lock() = None;
            return;
        }
        if self.editor_clearing.lock().as_deref() == Some(text.as_str()) {
            return;
        }
        let Some(session) = self.session.lock().clone() else {
            return;
        };
        *self.editor_clearing.lock() = Some(text.clone());
        let length = editor.text.encode_utf16().count();
        session.send_event(json!({
            "ev": "edit", "sf": editor.sf, "id": editor.id,
            "from": 0, "to": length, "text": "", "cursor": 0, "len": length,
        }));
        self.host.on_composer_prefill(json!({ "taskId": self.id, "draft": { "text": text } }));
    }
}
