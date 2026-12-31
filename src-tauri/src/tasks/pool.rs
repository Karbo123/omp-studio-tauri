// 任务池：项目、任务记录和运行时（TspRunner）的集合。和 Electron 版 src/main/tasks/task-pool.ts 对齐（核心生命周期）。
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use parking_lot::{Mutex, RwLock};
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::events;
use crate::features::history::session_tree::LeafOverride;
use crate::state::AppState;
use crate::tasks::gate_notifier::{GateNotifier, GateNotifierHost, NotifyKind};
use crate::tsp::image_paste::{
    legacy_staged_images_root, migrate_staged_images, prune_staged_images, remove_staged_images,
};
use crate::tsp::session::LaunchSpec;

use super::registry::{path_key, Project, TaskRecord, TaskRegistry};
use super::runner::{
    looks_like_console_title, title_from_prompt, BtwAskModel, NewTaskDefaults, RunnerHost,
    SessionFileResolver, TspRunner,
};

/// 对账时会话文件不在，隔这么久再看一次（Windows 上原子重写时文件可能短暂不在）。
const MISSING_RECHECK_MS: u64 = 1_500;

/// 退出时并行收尾所有任务的总时长上限；超时的进程交给 Job Object。
const SHUTDOWN_DEADLINE_SECS: u64 = 8;

pub struct TaskPool {
    app: AppHandle,
    registry: Arc<Mutex<TaskRegistry>>,
    runners: Mutex<HashMap<String, Arc<TspRunner>>>,
    foreground: Arc<Mutex<Option<String>>>,
    shutting_down: Arc<AtomicBool>,
    omp: Arc<RwLock<Value>>,
    gate: Arc<GateNotifier>,
    /// 会话 id → 会话文件（工作流父会话链里 ID 形态的 `parentSession`）。
    resolve_session_file: SessionFileResolver,
    /// 正在跑的对账（pruneMissingSessions）；同时只跑一次。
    pruning: AtomicBool,
    /// 临时删除进程（不进任务表的 TspRunner）：退出时要一起收掉，不能只靠自己的超时。
    temporary: Mutex<Vec<Arc<TspRunner>>>,
    /// tasks.json 载入失败的原因（损坏、版本不支持、I/O 错）：读操作当空表，任何写盘都报它，启动时弹给用户看。
    tasks_load_error: Option<String>,
    self_weak: OnceLock<Weak<TaskPool>>,
}

struct PoolHost {
    app: AppHandle,
    registry: Arc<Mutex<TaskRegistry>>,
    foreground: Arc<Mutex<Option<String>>>,
    shutting_down: Arc<AtomicBool>,
    omp: Arc<RwLock<Value>>,
    gate: Arc<GateNotifier>,
    resolve_session_file: SessionFileResolver,
    pool: Weak<TaskPool>,
    /// 删除会话时临时起的 omp：记录只在内存里，不推状态/节点树。
    temporary: Option<Arc<Mutex<TaskRecord>>>,
    /// 最近一次向任务池查询待接管 workflow run 的时间（限速，避免每个任务每秒扫会话头）。
    workflow_adoption_checked_at: Mutex<Option<Instant>>,
}

fn record_session_ids(record: &TaskRecord, extra_file: Option<&str>) -> Vec<String> {
    let mut ids = crate::features::workflows::task_session_ids(
        record.session_file.as_deref(),
        record.left_session_files.as_deref().unwrap_or(&[]),
    );
    if let Some(file) = extra_file {
        for id in crate::features::workflows::task_session_ids(Some(file), &[]) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// 读会话文件头里的会话 id；失败只记日志（标签继承出问题不影响任务流程）。
fn session_id_of_file(file: &str) -> Option<String> {
    match crate::features::history::session_header::read_session_header(Path::new(file)) {
        Ok(header) => header.map(|header| header.id),
        Err(error) => {
            log::error!("reading session header {file} for tag inheritance failed: {error}");
            None
        }
    }
}

/// 把源会话标签继承给目标会话；写盘失败只记日志，不中断任务。
fn inherit_session_tags_between(app: &AppHandle, from_id: &str, to_id: &str) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let outcome = state.organize.lock().inherit_tags(from_id, to_id);
    if let Err(error) = outcome {
        log::error!("inheriting sidebar tags from session {from_id} to {to_id} failed: {error}");
    }
}

impl RunnerHost for PoolHost {
    fn persist(&self, id: &str, patch: Value) -> Result<TaskRecord, String> {
        if let Some(record) = &self.temporary {
            return temporary_persist(record, patch);
        }
        let registry = self.registry.lock();
        registry.update_task(id, patch)
    }

    fn persist_typed(
        &self,
        id: &str,
        patch: Value,
    ) -> Result<TaskRecord, super::registry::TaskPersistError> {
        if let Some(record) = &self.temporary {
            return temporary_persist(record, patch)
                .map_err(super::registry::TaskPersistError::Message);
        }
        self.registry.lock().update_task_typed(id, patch)
    }

    fn is_foreground(&self, id: &str) -> bool {
        self.foreground.lock().as_deref() == Some(id)
    }

    fn on_state(&self, state: Value) {
        if self.temporary.is_some() {
            return;
        }
        let id = state
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let status = state
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        events::emit(&self.app, "taskState", state.clone());
        if !id.is_empty() {
            crate::features::browser::set_omp_running(
                &id,
                status != "stopped" && status != "error",
            );
            crate::pet::on_task_state(&self.app, &state);
            if status == "stopped" || status == "error" {
                if let Some(pool) = self.pool.upgrade() {
                    pool.trim_snapshots();
                }
            }
        }
        self.gate.on_state(&state);
    }

    fn on_batch(&self, batch: Value) {
        if self.temporary.is_some() {
            return;
        }
        if let Some(feed) = crate::tasks::feed::tsp_feed() {
            feed.push(batch);
        }
    }

    fn on_btw(&self, payload: Value) {
        if self.temporary.is_some() {
            return;
        }
        events::emit(&self.app, "btw", payload);
    }

    fn on_notice(&self, notice: Value) {
        if self.temporary.is_some() {
            return;
        }
        crate::pet::on_task_notice(&self.app, &notice);
        events::emit(&self.app, "taskNotice", notice);
    }

    fn on_composer_prefill(&self, draft: Value) {
        if self.temporary.is_some() {
            return;
        }
        events::emit(&self.app, "composerPrefill", draft);
    }

    fn model_catalog(&self, refresh: bool) -> Vec<Value> {
        let Some(state) = self.app.try_state::<AppState>() else {
            return Vec::new();
        };
        crate::features::omp_config::fetch_models::handle_list(&state, refresh)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
    }

    fn known_models(&self) -> Vec<Value> {
        // 参考版 `knownModels: () => startupCache().models()`：活目录没读到时按上次缓存的认模型。
        crate::startup_cache::cached_models()
    }

    fn new_task_defaults(&self, project: &Project) -> Option<NewTaskDefaults> {
        let state = self.app.try_state::<AppState>()?;
        let defaults = crate::features::omp_config::model_roles::read_model_defaults(
            &state,
            Some(&project.path),
        )
        .ok()?;
        let model = defaults
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let thinking_level = defaults
            .get("thinkingLevel")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let omp_default =
            Some(crate::commands::app::get_default_model(&state)).filter(|model| !model.is_null());
        Some(NewTaskDefaults {
            model,
            thinking_level,
            omp_default,
        })
    }

    fn await_startup_defaults(&self, timeout: Duration) {
        crate::features::omp_config::await_startup_defaults(timeout);
    }

    fn build_launch(&self, record: &TaskRecord, project: &Project) -> Result<LaunchSpec, String> {
        crate::startup_gate::spawns_ready();
        let mut status = self.omp.read().clone();
        // 发现 / 等接管 / 下载安装期间先等（参考版 ensureReady）；error / unusable 立即失败。
        let path = match status.get("state").and_then(Value::as_str) {
            Some("ready") => status
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => match self.app.try_state::<AppState>() {
                Some(state) => Some(crate::features::omp_config::wait_omp_ready(&state)?.path),
                None => None,
            },
        }
        .ok_or_else(|| "omp is not ready".to_string())?;
        status = self.omp.read().clone();
        let mut args = session_launch_args(record);
        if let Some(model) = &record.model {
            args.push("--model".into());
            args.push(format!("{}/{}", model.provider, model.model_id));
        }
        if let Some(level) = &record.thinking_level {
            args.push("--thinking".into());
            args.push(level.clone());
        }
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err("the application is quitting".into());
        }
        let cwd = record
            .cwd
            .clone()
            .or_else(|| record.worktree_path.clone())
            .unwrap_or_else(|| project.path.clone());
        // 项目就是用户主目录时 omp 默认会换目录；参考版 buildTspArgs 用 --allow-home 保留。
        if let Some(state) = self.app.try_state::<AppState>() {
            let home = state.paths.home.to_string_lossy().into_owned();
            if path_key(&cwd) == path_key(&home) {
                args.push("--allow-home".into());
            }
        }
        if self.temporary.is_none() {
            if let Some(state) = self.app.try_state::<AppState>() {
                crate::tasks::auto_compact::write_overlay(
                    &state.paths.user_data,
                    &record.id,
                    record.auto_compact_threshold,
                )?;
                args.push("--config".into());
                args.push(
                    crate::tasks::auto_compact::overlay_path(&state.paths.user_data, &record.id)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        let mut env: HashMap<String, String> = std::env::vars().collect();
        #[cfg(windows)]
        if self.temporary.is_none() {
            if let Ok(endpoint) = crate::features::browser_cdp::endpoint(&self.app, &record.id) {
                env.insert("STUDIO_BROWSER_CDP".into(), endpoint.clone());
                if let Some(state) = self.app.try_state::<AppState>() {
                    let dir = state.paths.user_data.join("browser-overlays");
                    if std::fs::create_dir_all(&dir).is_ok() {
                        let file = dir.join(format!("{}.yml", record.id));
                        let body = format!("browser:\n  cdpUrl: {endpoint}\n");
                        if std::fs::write(&file, body).is_ok() {
                            args.push("--config".into());
                            args.push(file.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
        // omp 子进程不走 studio 的代理设置（和 Electron 版一致；代理只用于 omp_manager / fetch_models / updater）。
        env.insert("TERM_PROGRAM".into(), "tern".into());
        env.insert(
            "TERM_PROGRAM_VERSION".into(),
            env!("CARGO_PKG_VERSION").into(),
        );
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        // 自管的 omp 把 bin 放到 PATH 最前（和 Electron 版一致）。
        if status
            .get("source")
            .and_then(|source| source.get("kind"))
            .and_then(Value::as_str)
            == Some("studio_managed")
        {
            if let Some(parent) = std::path::Path::new(&path).parent() {
                let key = env
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case("PATH"))
                    .cloned()
                    .unwrap_or_else(|| "Path".into());
                let current = env.get(&key).cloned().unwrap_or_default();
                let delimiter = if cfg!(windows) { ';' } else { ':' };
                let parent = parent.to_string_lossy();
                env.insert(
                    key,
                    if current.is_empty() {
                        parent.into_owned()
                    } else {
                        format!("{parent}{delimiter}{current}")
                    },
                );
            }
        }
        // 未打包的测试可以指定假 omp：命令和它的参数放到 omp 自己的参数前面。
        let (command, args) = match crate::omp::test_omp_override() {
            Ok(Some(test)) => {
                let mut with_override = test.args;
                with_override.extend(args);
                (test.command, with_override)
            }
            Ok(None) => (path, args),
            Err(error) => return Err(error),
        };
        Ok(LaunchSpec {
            command,
            args,
            cwd,
            env,
        })
    }

    fn assert_can_start(&self) -> Result<(), String> {
        if self.shutting_down.load(Ordering::SeqCst) {
            Err("the application is quitting".into())
        } else {
            Ok(())
        }
    }

    fn workflow_runs(&self, cwd: &str, session_file: Option<&str>) -> Vec<Value> {
        let Some(state) = self.app.try_state::<AppState>() else {
            return Vec::new();
        };
        let resolver: &dyn Fn(&str) -> Option<String> = &*self.resolve_session_file;
        crate::features::workflows::runs_for(
            cwd,
            session_file,
            Some(resolver),
            &state.paths.home,
            &state.paths.omp_agent_dir,
        )
    }

    fn pending_workflow_adoptions(&self, task_id: &str) -> Vec<(String, String)> {
        if self.temporary.is_some() {
            return Vec::new();
        }
        {
            let mut last = self.workflow_adoption_checked_at.lock();
            let now = Instant::now();
            if last.is_some_and(|at| now.duration_since(at) < Duration::from_secs(2)) {
                return Vec::new();
            }
            *last = Some(now);
        }
        let Some(pool) = self.pool.upgrade() else {
            return Vec::new();
        };
        pool.pending_workflow_adoptions(task_id)
    }

    fn active_workflow_runs(&self, cwd: &str, owner_ids: &[String]) -> Vec<(String, String)> {
        let Some(state) = self.app.try_state::<AppState>() else {
            return Vec::new();
        };
        crate::features::workflows::active_runs_owned_by(
            cwd,
            owner_ids,
            &state.paths.home,
            &state.paths.omp_agent_dir,
        )
        .into_iter()
        .map(|run| (run.run_id, run.owner_session_id))
        .collect()
    }

    fn session_in_use(&self, session_file: &str) -> Result<bool, String> {
        let Some(state) = self.app.try_state::<AppState>() else {
            return Ok(false);
        };
        let header = crate::features::history::session_header::read_session_header(
            std::path::Path::new(session_file),
        )?;
        let Some(header) = header else {
            return Ok(false);
        };
        let path = self
            .omp
            .read()
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "omp is not ready".to_string())?;
        let output = crate::features::omp_config::run_omp(
            &path,
            &state.paths.user_data,
            vec![
                "session".into(),
                "lease".into(),
                "--json".into(),
                "--".into(),
                header.id.clone(),
            ],
            std::time::Duration::from_secs(10),
        )?;
        if output.code != 0 {
            return Ok(false);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        Ok(value
            .get("held")
            .and_then(Value::as_array)
            .is_some_and(|held| {
                held.iter()
                    .any(|id| id.as_str() == Some(header.id.as_str()))
            }))
    }

    fn staged_images_root(&self) -> std::path::PathBuf {
        self.app
            .try_state::<AppState>()
            .map(|state| state.paths.staged_images_dir())
            .unwrap_or_else(legacy_staged_images_root)
    }

    fn inherit_session_tags(&self, from_file: &str, to_file: &str) {
        let (Some(from_id), Some(to_id)) =
            (session_id_of_file(from_file), session_id_of_file(to_file))
        else {
            return;
        };
        inherit_session_tags_between(&self.app, &from_id, &to_id);
    }

    fn queue_dequeue_keys(&self) -> Vec<String> {
        let Some(state) = self.app.try_state::<AppState>() else {
            return vec!["\x1b[1;3A".to_string()];
        };
        crate::features::omp_config::keybindings::action_key_sequences(
            &state,
            "app.message.dequeue",
        )
    }

    fn appearance(&self) -> (bool, bool) {
        let state = self.app.state::<AppState>();
        let settings = state.settings.get();
        let dark = match settings.theme.as_str() {
            "system" => crate::main_window(&self.app)
                .and_then(|window| window.theme().ok())
                .map(|theme| theme == tauri::Theme::Dark)
                .unwrap_or(false),
            theme => !matches!(
                theme,
                "light" | "whale-light" | "sakura" | "catppuccin-latte" | "celadon" | "ink"
            ),
        };
        (dark, settings.reduce_motion)
    }
}

/// 临时任务的记录只改内存。
fn temporary_persist(record: &Arc<Mutex<TaskRecord>>, patch: Value) -> Result<TaskRecord, String> {
    let mut guard = record.lock();
    let mut current = guard.to_value();
    if let (Some(current), Some(patch)) = (current.as_object_mut(), patch.as_object()) {
        for (key, value) in patch {
            current.insert(key.clone(), value.clone());
        }
    }
    let next: TaskRecord = serde_json::from_value(current).map_err(|error| error.to_string())?;
    *guard = next.clone();
    Ok(next)
}

/// 系统通知的宿主：omp 的通知设置、完成提示音、语言、窗口状态和项目名都从应用状态读。
struct PoolNotifyHost {
    app: AppHandle,
}

impl GateNotifierHost for PoolNotifyHost {
    fn notify_enabled(&self, task: &Value, kind: NotifyKind) -> bool {
        let Some(state) = self.app.try_state::<AppState>() else {
            return false;
        };
        let project_path = task
            .get("projectId")
            .and_then(Value::as_str)
            .and_then(|id| {
                state
                    .pool
                    .get()
                    .and_then(|pool| pool.registry.lock().find_project(id))
            })
            .map(|project| project.path);
        let listed = match crate::features::omp_config::config_service::config_list(
            &state,
            project_path.as_deref(),
        ) {
            Ok(listed) => listed,
            Err(error) => {
                log::warn!("notification settings unavailable, staying silent: {error}");
                return false;
            }
        };
        let key = match kind {
            NotifyKind::Ask => "ask.notify",
            NotifyKind::Completion => "completion.notify",
            NotifyKind::Error => "error.notify",
        };
        let value = listed
            .get(key)
            .and_then(|entry| entry.get("value"))
            .and_then(Value::as_str);
        match value {
            Some("on") => true,
            Some("off") => false,
            // 读到配置但没有这个键：用 omp 18.12.6 的默认值（ask / completion 开，error 关）。
            _ => !matches!(kind, NotifyKind::Error),
        }
    }

    fn sound_enabled(&self) -> bool {
        self.app
            .try_state::<AppState>()
            .is_some_and(|state| state.settings.get().sound_on_done)
    }

    fn locale(&self) -> String {
        self.app
            .try_state::<AppState>()
            .map(|state| state.locale())
            .unwrap_or_else(|| "en".into())
    }

    fn window_focused(&self) -> bool {
        crate::main_window(&self.app)
            .and_then(|window| window.is_focused().ok())
            .unwrap_or(false)
    }

    fn window_hidden(&self) -> bool {
        crate::main_window(&self.app)
            .and_then(|window| window.is_visible().ok())
            .map(|visible| !visible)
            .unwrap_or(true)
    }

    fn project_name(&self, task: &Value) -> String {
        let Some(state) = self.app.try_state::<AppState>() else {
            return String::new();
        };
        task.get("projectId")
            .and_then(Value::as_str)
            .and_then(|id| {
                state
                    .pool
                    .get()
                    .and_then(|pool| pool.registry.lock().find_project(id))
            })
            .map(|project| project.name)
            .unwrap_or_default()
    }

    fn show(&self, title: &str, body: &str, task_id: &str) {
        let id = next_notification_id(task_id);
        if let Err(error) = self
            .app
            .notification()
            .builder()
            .title(title)
            .body(body)
            .id(id)
            .show()
        {
            log::warn!("showing a system notification failed: {error}");
        }
    }
}

/// 系统通知 id -> 任务 id：点击回调（lib.rs 注册）按 id 找回任务。
static NOTIFICATION_TASKS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<i32, String>>,
> = std::sync::OnceLock::new();
static NEXT_NOTIFICATION_ID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);

fn next_notification_id(task_id: &str) -> i32 {
    let id = NEXT_NOTIFICATION_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let map =
        NOTIFICATION_TASKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut map = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if map.len() >= 256 {
        map.clear();
    }
    map.insert(id, task_id.to_string());
    id
}

pub(crate) fn notification_task(id: i32) -> Option<String> {
    let map = NOTIFICATION_TASKS.get()?;
    let map = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    map.get(&id).cloned()
}

/// 启动参数里的会话：已有的会话文件用 `--resume`；旧版分叉记录还没有文件时仍用 `--fork`。
fn session_launch_args(record: &TaskRecord) -> Vec<String> {
    if let Some(file) = &record.session_file {
        vec![format!("--resume={file}")]
    } else if let Some(file) = &record.fork_from {
        vec![format!("--fork={file}")]
    } else {
        Vec::new()
    }
}

/// 会话 id → 会话文件：读会话索引（`~/.omp/sessions`），工作流父会话链里 ID 形态的 `parentSession` 用。
fn session_file_resolver(app: &AppHandle) -> SessionFileResolver {
    let app = app.clone();
    Arc::new(move |id: &str| {
        let state = app.try_state::<AppState>()?;
        let dir =
            crate::features::history::index::resolve_agent_dir(&state.paths.home).join("sessions");
        crate::features::history::index::resolve_session_file_by_id(&dir, id)
    })
}

impl TaskPool {
    pub fn new(
        app: AppHandle,
        omp: Arc<RwLock<Value>>,
        shutting_down: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let paths = {
            let state = app.state::<AppState>();
            state.paths.clone()
        };
        let registry = match TaskRegistry::load(paths.tasks_file()) {
            Ok(registry) => (registry, None),
            Err(error) => {
                log::error!("loading tasks.json failed: {error}");
                (
                    TaskRegistry::broken(paths.tasks_file(), error.clone()),
                    Some(error),
                )
            }
        };
        let (registry, tasks_load_error) = registry;
        let registry = Arc::new(Mutex::new(registry));
        let foreground = Arc::new(Mutex::new(None));
        let gate = Arc::new(GateNotifier::new(Arc::new(PoolNotifyHost {
            app: app.clone(),
        })));
        let resolve_session_file = session_file_resolver(&app);
        let pool = Arc::new(Self {
            app: app.clone(),
            registry: Arc::clone(&registry),
            runners: Mutex::new(HashMap::new()),
            foreground: Arc::clone(&foreground),
            shutting_down: Arc::clone(&shutting_down),
            omp: Arc::clone(&omp),
            gate,
            resolve_session_file,
            pruning: AtomicBool::new(false),
            temporary: Mutex::new(Vec::new()),
            tasks_load_error,
            self_weak: OnceLock::new(),
        });
        let _ = pool.self_weak.set(Arc::downgrade(&pool));
        pool
    }

    fn host(&self) -> Arc<dyn RunnerHost> {
        Arc::new(PoolHost {
            app: self.app.clone(),
            registry: Arc::clone(&self.registry),
            foreground: Arc::clone(&self.foreground),
            shutting_down: Arc::clone(&self.shutting_down),
            omp: Arc::clone(&self.omp),
            gate: Arc::clone(&self.gate),
            resolve_session_file: Arc::clone(&self.resolve_session_file),
            pool: self.self_weak.get().cloned().unwrap_or_else(Weak::new),
            temporary: None,
            workflow_adoption_checked_at: Mutex::new(None),
        })
    }

    /// 删除会话时临时起的 omp：不推状态/节点树，记录只在内存里。
    fn temporary_host(&self, record: TaskRecord) -> Arc<dyn RunnerHost> {
        Arc::new(PoolHost {
            app: self.app.clone(),
            registry: Arc::clone(&self.registry),
            foreground: Arc::clone(&self.foreground),
            shutting_down: Arc::clone(&self.shutting_down),
            omp: Arc::clone(&self.omp),
            gate: Arc::clone(&self.gate),
            resolve_session_file: Arc::clone(&self.resolve_session_file),
            pool: self.self_weak.get().cloned().unwrap_or_else(Weak::new),
            temporary: Some(Arc::new(Mutex::new(record))),
            workflow_adoption_checked_at: Mutex::new(None),
        })
    }

    /// tasks.json 载入失败的原因；启动时弹给用户，写操作会返回同一条错。
    pub fn tasks_load_error(&self) -> Option<&str> {
        self.tasks_load_error.as_deref()
    }

    /// 载入 tasks.json：换掉误存的控制台标题，为未归档的任务建（还没有进程的）运行时；启动清理。
    pub fn init(self: &Arc<Self>) {
        self.replace_console_titles();
        let records = self.registry.lock().list_tasks();
        let keep_ids: HashSet<String> = records.iter().map(|record| record.id.clone()).collect();
        for record in records {
            if record.archived {
                continue;
            }
            let Some(project) = self.registry.lock().find_project(&record.project_id) else {
                log::error!(
                    "task {} refers to unknown project {}",
                    record.id,
                    record.project_id
                );
                continue;
            };
            let runner = TspRunner::new(record, project, self.host());
            self.runners
                .lock()
                .insert(runner.id.clone(), Arc::clone(&runner));
            self.emit_state(runner.state_json());
        }
        let legacy_root = legacy_staged_images_root();
        let durable_root = self
            .app
            .try_state::<AppState>()
            .map(|state| state.paths.staged_images_dir());
        std::thread::spawn(move || {
            if let Some(durable) = durable_root.as_ref() {
                if let Err(error) = migrate_staged_images(&legacy_root, durable, &keep_ids) {
                    log::warn!("migrating staged images failed: {error}");
                }
            }
            for root in std::iter::once(legacy_root).chain(durable_root) {
                if let Err(error) = prune_staged_images(&root, SystemTime::now(), &keep_ids) {
                    log::warn!("pruning staged images failed ({}): {error}", root.display());
                }
            }
        });
        self.prune_missing_sessions();
    }

    /// 2026-11-06 之前 ConPTY 转发的控制台标题被当成任务标题存进了 tasks.json：换成会话文件里的 omp 标题或首条消息首行。
    fn replace_console_titles(&self) {
        let records = self.registry.lock().list_tasks();
        for record in records {
            if !looks_like_console_title(&record.title) {
                continue;
            }
            let file = record.session_file.as_deref();
            let title = (|| -> Result<String, String> {
                let Some(file) = file else {
                    return Ok(String::new());
                };
                let (head_title, first_prompt) = session_head_title(Path::new(file))?;
                let title = crate::tsp::document::strip_icon_glyphs(
                    head_title.as_deref().unwrap_or_default(),
                );
                Ok(if title.is_empty() {
                    title_from_prompt(first_prompt.as_deref().unwrap_or_default())
                } else {
                    title
                })
            })();
            let title = match title {
                Ok(title) => title,
                Err(error) => {
                    log::warn!(
                        "task {} replacing the console title failed: {error}",
                        record.id
                    );
                    continue;
                }
            };
            if let Err(error) = self
                .registry
                .lock()
                .update_task(&record.id, json!({ "title": title }))
            {
                log::warn!(
                    "task {} replacing the console title failed: {error}",
                    record.id
                );
            }
        }
    }

    /// 一个任务状态推给界面：任务状态、浏览器面板的 omp 运行标记、桌面宠物、通知。
    fn emit_state(&self, state: Value) {
        self.emit_task_state(&state);
        self.gate.on_state(&state);
    }

    fn emit_task_state(&self, state: &Value) {
        events::emit(&self.app, "taskState", state.clone());
        crate::pet::on_task_state(&self.app, state);
        if let Some(id) = state.get("id").and_then(Value::as_str) {
            let running = state
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| status != "stopped" && status != "error");
            crate::features::browser::set_omp_running(id, running);
        }
    }

    /// 已停止的任务最多保留 SNAPSHOT_LRU_SIZE 份对话快照，更久没用的释放，再打开时从会话文件恢复。
    fn trim_snapshots(&self) {
        let mut stopped: Vec<Arc<TspRunner>> = self
            .runners
            .lock()
            .values()
            .filter(|runner| !runner.has_process() && runner.has_snapshot())
            .cloned()
            .collect();
        stopped.sort_by_key(|runner| std::cmp::Reverse(runner.last_active_at()));
        for runner in stopped.into_iter().skip(super::SNAPSHOT_LRU_SIZE) {
            runner.release_snapshot();
        }
    }

    pub fn list_projects(&self) -> Vec<Project> {
        self.registry.lock().list_projects()
    }

    pub fn ensure_project(&self, dir: &str) -> Result<Project, String> {
        self.registry.lock().add_project(dir)
    }

    pub fn remove_project(&self, id: &str) -> Result<(), String> {
        self.registry.lock().set_project_hidden(id, true)?;
        Ok(())
    }

    /// 把移出列表的项目恢复到侧栏（只取消 hidden，不动任务和会话）。
    pub fn restore_project(&self, id: &str) -> Result<(), String> {
        self.registry.lock().set_project_hidden(id, false)?;
        Ok(())
    }

    /// 恢复为历史会话 / 删除回溯旧版本之后，从任务记录里清掉这个旧文件的引用。
    /// 返回是否真的改过任务记录。
    pub fn forget_left_session_file(&self, file: &str) -> Result<bool, String> {
        self.registry.lock().forget_left_session_file(file)
    }

    pub fn list_tasks(&self) -> Vec<Value> {
        self.runners
            .lock()
            .values()
            .map(|runner| runner.state_json())
            .collect()
    }

    pub fn create_task(&self, input: &Value) -> Result<Value, String> {
        let project_id = input
            .get("projectId")
            .and_then(Value::as_str)
            .ok_or_else(|| "projectId 必须是字符串".to_string())?;
        let project = self
            .registry
            .lock()
            .find_project(project_id)
            .ok_or_else(|| format!("unknown project {project_id}"))?;
        let project = if project.hidden {
            self.registry
                .lock()
                .set_project_hidden(&project.id, false)?
        } else {
            project
        };
        let mut fields = Map::new();
        if input.get("worktree").and_then(Value::as_bool) == Some(true) {
            let state = self
                .app
                .try_state::<AppState>()
                .ok_or_else(|| "app state is not available".to_string())?;
            let worktree = crate::features::git::worktree::create_worktree(&state, &project.path)?;
            fields.insert("worktreePath".into(), json!(worktree.path));
            fields.insert("worktreeBranch".into(), json!(worktree.branch));
            fields.insert("worktreeBase".into(), json!(worktree.base_branch));
        }
        fields.insert("projectId".into(), json!(project.id));
        fields.insert("sessionFile".into(), Value::Null);
        fields.insert("title".into(), json!(""));
        fields.insert(
            "model".into(),
            input.get("model").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "thinkingLevel".into(),
            input.get("thinkingLevel").cloned().unwrap_or(Value::Null),
        );
        let record = self.registry.lock().add_task(fields)?;
        let runner = TspRunner::new(record, project, self.host());
        self.runners
            .lock()
            .insert(runner.id.clone(), Arc::clone(&runner));
        let state = runner.state_json();
        let start = Arc::clone(&runner);
        std::thread::spawn(move || {
            if let Err(error) = start.start() {
                log::warn!("task {} failed to start: {error}", start.id);
            }
        });
        Ok(state)
    }

    pub fn discard_worktree(&self, id: &str) -> Result<(), String> {
        let runner = self.runner(id)?;
        let record = runner.record();
        let (Some(worktree_path), Some(branch)) =
            (record.worktree_path.clone(), record.worktree_branch.clone())
        else {
            return Err("the task has no worktree".into());
        };
        let key = path_key(&worktree_path);
        let shared = self.registry.lock().list_tasks().into_iter().any(|task| {
            task.id != id
                && task
                    .worktree_path
                    .as_deref()
                    .is_some_and(|path| path_key(path) == key)
        });
        if shared {
            return Err("the worktree is shared with another task".into());
        }
        let project = self
            .registry
            .lock()
            .find_project(&record.project_id)
            .ok_or_else(|| format!("task {id} refers to unknown project"))?;
        crate::features::terminal::close_task_terminal(id);
        runner.close();
        // worktree（或它的子目录）里起过项目 rpc-ui 的话，它的 cwd 占着目录：先关掉再删（同参考版 worktreeOps.remove）。
        if let Some(state) = self.app.try_state::<AppState>() {
            state.service.close_under(Path::new(&worktree_path));
        }
        crate::features::git::worktree::remove_worktree(&project.path, &worktree_path, &branch)?;
        self.registry.lock().update_task(
            id,
            json!({
                "worktreePath": null,
                "worktreeBranch": null,
                "worktreeBase": null,
                "cwd": null,
            }),
        )?;
        self.archive_task(id)
    }

    pub fn cleanup_orphan_worktrees(&self, project_id: &str) -> Result<Value, String> {
        let project = self
            .registry
            .lock()
            .find_project(project_id)
            .ok_or_else(|| format!("unknown project {project_id}"))?;
        let referenced: Vec<String> = self
            .registry
            .lock()
            .list_tasks()
            .into_iter()
            .filter(|task| task.project_id == project_id)
            .filter_map(|task| task.worktree_path)
            .collect();
        let repo_root = crate::features::git::exec::require_repo_root(&project.path)?;
        let result =
            crate::features::git::worktree::cleanup_orphan_worktrees(&repo_root, &referenced)?;
        Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
    }

    /// 对账：会话文件确实没了、没归档、没 worktree、不是前台、没有进程的任务，去掉记录并通知界面。
    /// 对账：会话文件确实没了、没归档、没 worktree、不是前台、没有进程也不在启动中的任务，去掉记录并通知界面。
    /// 启动后、窗口回到前台重扫会话列表时各跑一次，调用方不等它；前一次还没跑完时直接返回。
    pub fn prune_missing_sessions(self: &Arc<Self>) {
        if self.pruning.swap(true, Ordering::SeqCst) {
            return;
        }
        let pool = Arc::clone(self);
        std::thread::spawn(move || {
            pool.prune_missing_sessions_blocking();
            pool.pruning.store(false, Ordering::SeqCst);
        });
    }

    fn prune_missing_sessions_blocking(&self) {
        let records = self.registry.lock().list_tasks();
        let candidates: Vec<TaskRecord> = records
            .into_iter()
            .filter(|task| self.prunable(task))
            .collect();
        let suspects: Vec<TaskRecord> = candidates
            .into_iter()
            .filter(|task| {
                task.session_file
                    .as_deref()
                    .is_some_and(session_file_missing)
            })
            .collect();
        if suspects.is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(MISSING_RECHECK_MS));
        for suspect in suspects {
            if self.shutting_down.load(Ordering::SeqCst) {
                break;
            }
            // 等的这段时间里任务可能被打开、恢复、换了会话文件：按现在的记录重新判断。
            let Some(record) = self.registry.lock().find_task(&suspect.id) else {
                continue;
            };
            if !self.prunable(&record) {
                continue;
            }
            let Some(file) = record.session_file.as_deref() else {
                continue;
            };
            if !session_file_missing(file) {
                continue;
            }
            log::info!(
                "task {} removed: its session file no longer exists",
                record.id
            );
            if let Err(error) = self.remove_task(&record.id) {
                log::warn!("task {} removal failed: {error}", record.id);
            }
        }
    }

    fn prunable(&self, record: &TaskRecord) -> bool {
        if record.archived || record.session_file.is_none() || record.worktree_path.is_some() {
            return false;
        }
        if self.foreground.lock().as_deref() == Some(record.id.as_str()) {
            return false;
        }
        !self
            .runners
            .lock()
            .get(&record.id)
            .is_some_and(|runner| runner.has_process_or_starting())
    }

    /// 去掉一条任务记录（会话已经没了 / 用户删除）：先关进程和终端，再删记录、清浏览器/草稿/图片，最后通知界面。
    fn remove_task(&self, id: &str) -> Result<(), String> {
        let record = self.registry.lock().find_task(id);
        let live_current = self
            .runners
            .lock()
            .get(id)
            .and_then(|runner| runner.current_session_file());
        crate::features::terminal::close_task_terminal(id);
        let runner = self.runners.lock().remove(id);
        if let Some(runner) = runner {
            runner.dispose();
        }
        self.registry.lock().remove_task(id)?;
        if self.foreground.lock().as_deref() == Some(id) {
            *self.foreground.lock() = None;
        }
        self.gate.forget(id);
        self.cleanup_staged_images(id);
        crate::features::browser::close_task(id);
        self.cleanup_browser_overlay(id);
        self.cleanup_compaction_overlay(id);
        emit_task_removed(&self.app, id);
        if let Some(record) = record {
            self.trigger_handoff_for_record(&record, live_current.as_deref(), Some(id), None);
        }
        Ok(())
    }

    pub fn open_task(&self, id: &str) -> Result<(), String> {
        let runner = self.runner(id)?;
        *self.foreground.lock() = Some(id.to_string());
        runner.mark_read();
        let error_kind = runner
            .state_json()
            .get("error")
            .and_then(|error| error.get("kind"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        // 已经在启动中时不要再调 start()：start 会一直等 omp 加载完整个会话（几百 MB 的会话要十几秒），
        // 第二个 openTask 在同一个任务上白占一条 IPC 连接、把其他命令排在后面。
        let status = runner.status();
        let retry = status == "error" && error_kind.as_deref() == Some("session_in_use");
        if matches!(status.as_str(), "stopped" | "error") || retry {
            // 启动失败不抛：状态里有 error。
            let _ = runner.start();
        }
        Ok(())
    }

    pub fn runner(&self, id: &str) -> Result<Arc<TspRunner>, String> {
        self.runners
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| format!("unknown task {id}"))
    }

    pub fn ask_btw(
        &self,
        id: &str,
        question: &str,
        record_id: Option<&str>,
        model: Option<&BtwAskModel>,
    ) -> Result<String, String> {
        self.runner(id)?.ask_btw(question, record_id, model)
    }

    pub fn cancel_btw(&self, id: &str, record_id: Option<&str>) -> Result<bool, String> {
        self.runner(id)?.cancel_btw(record_id)
    }

    pub fn get_btw(&self, id: &str) -> Result<Value, String> {
        // 先并磁盘再返回：临时话题 id 在这里换成会话里的真 id，追问才能对上历史列表。
        Ok(json!(self.runner(id)?.btw_history()))
    }

    pub fn send_prompt(&self, id: &str, text: &str) -> Result<(), String> {
        self.runner(id)?.send_prompt(text.to_string(), "steer")
    }

    pub fn send_prompt_with(&self, id: &str, text: &str, when_busy: &str) -> Result<(), String> {
        // whenBusy 的计算在 runner 里（发送前才看有没有在跑）。
        self.runner(id)?.send_prompt(text.to_string(), when_busy)
    }

    pub fn send_prompt_with_target(
        &self,
        id: &str,
        text: &str,
        when_busy: &str,
        model: Option<(&str, &str, &str)>,
        thinking_level: Option<&str>,
    ) -> Result<(), String> {
        self.runner(id)?.send_prompt_with_target(
            text.to_string(),
            when_busy,
            model.map(|(provider, model_id, name)| {
                (provider.to_string(), model_id.to_string(), name.to_string())
            }),
            thinking_level.map(str::to_owned),
        )
    }

    pub fn send_prompt_images_with_target(
        &self,
        id: &str,
        text: &str,
        images: &[(String, String)],
        when_busy: &str,
        model: Option<(&str, &str, &str)>,
        thinking_level: Option<&str>,
    ) -> Result<(), String> {
        self.runner(id)?.send_prompt_images_with_target(
            text.to_string(),
            images.to_vec(),
            when_busy,
            model.map(|(provider, model_id, name)| {
                (provider.to_string(), model_id.to_string(), name.to_string())
            }),
            thinking_level.map(str::to_owned),
        )
    }

    pub fn send_prompt_images(
        &self,
        id: &str,
        text: &str,
        images: &[(String, String)],
        when_busy: &str,
    ) -> Result<(), String> {
        self.runner(id)?
            .send_prompt_images(text.to_string(), images.to_vec(), when_busy)
    }

    pub fn defer_prompt(
        &self,
        id: &str,
        text: &str,
        images: &[(String, String)],
        model: Option<(&str, &str, &str)>,
        thinking_level: Option<&str>,
    ) -> Result<String, String> {
        self.runner(id)?.defer_prompt(
            text.to_string(),
            images.to_vec(),
            model.map(|(provider, model_id, name)| {
                (provider.to_string(), model_id.to_string(), name.to_string())
            }),
            thinking_level.map(str::to_owned),
        )
    }

    pub fn edit_deferred_prompt(&self, id: &str, item_id: &str) -> Result<Value, String> {
        self.runner(id)?.edit_deferred_prompt(item_id)
    }

    pub fn remove_deferred_prompt(&self, id: &str, item_id: &str) -> Result<(), String> {
        self.runner(id)?.remove_deferred_prompt(item_id)
    }

    pub fn reorder_deferred_prompts(&self, id: &str, item_ids: &[String]) -> Result<(), String> {
        self.runner(id)?.reorder_deferred_prompts(item_ids)
    }

    pub fn send_deferred_prompt_now(&self, id: &str, item_id: &str) -> Result<(), String> {
        self.runner(id)?.send_deferred_prompt_now(item_id)
    }

    pub fn stop_task(&self, id: &str) -> Result<Value, String> {
        Ok(self.runner(id)?.stop())
    }

    fn cleanup_staged_images(&self, id: &str) {
        let legacy = legacy_staged_images_root();
        let _ = remove_staged_images(&legacy, id);
        if let Some(state) = self.app.try_state::<AppState>() {
            let durable = state.paths.staged_images_dir();
            if durable != legacy {
                let _ = remove_staged_images(&durable, id);
            }
        }
    }

    fn cleanup_browser_overlay(&self, id: &str) {
        if let Some(state) = self.app.try_state::<AppState>() {
            let _ = std::fs::remove_file(
                state
                    .paths
                    .user_data
                    .join("browser-overlays")
                    .join(format!("{id}.yml")),
            );
        }
    }

    fn cleanup_compaction_overlay(&self, id: &str) {
        if let Some(state) = self.app.try_state::<AppState>() {
            crate::tasks::auto_compact::remove_overlay(&state.paths.user_data, id);
        }
    }

    pub fn close_task(&self, id: &str) -> Result<(), String> {
        let runner = self.runner(id)?;
        if !runner.has_process_or_starting() {
            runner.clear_deferred_prompts();
            return Ok(());
        }
        runner.close();
        self.trim_snapshots();
        self.cleanup_browser_overlay(id);
        self.cleanup_compaction_overlay(id);
        Ok(())
    }

    pub fn restart_task(&self, id: &str) -> Result<(), String> {
        self.runner(id)?.restart()
    }

    pub fn rename_task(&self, id: &str, title: &str) -> Result<(), String> {
        self.runner(id)?.rename(title.to_string())
    }

    pub fn archive_task(&self, id: &str) -> Result<(), String> {
        let runner = self.runner(id)?;
        let record = runner.record();
        let current_file = runner.current_session_file();
        crate::features::terminal::close_task_terminal(id);
        runner.dispose();
        runner.set_archived(true)?;
        self.runners.lock().remove(id);
        if self.foreground.lock().as_deref() == Some(id) {
            *self.foreground.lock() = None;
        }
        self.gate.forget(id);
        // 归档可以恢复：staged images 还要给历史 `<IMG>` 用，只在任务彻底删除时清理。
        crate::features::browser::close_task(id);
        self.cleanup_browser_overlay(id);
        self.cleanup_compaction_overlay(id);
        emit_task_removed(&self.app, id);
        self.trigger_handoff_for_record(&record, current_file.as_deref(), Some(id), None);
        Ok(())
    }

    pub fn delete_task(&self, id: &str) -> Result<(), String> {
        let record = self
            .registry
            .lock()
            .find_task(id)
            .ok_or_else(|| format!("unknown task {id}"))?;
        let runner = self.runners.lock().get(id).cloned();
        let live = runner.filter(|runner| runner.has_process_or_starting());
        if let Some(runner) = &live {
            // 活进程只认它当前打开的会话；记录里的旧路径可能已经被 OSC 换掉了。
            if let Some(file) = runner.current_session_file() {
                if !session_file_missing(&file) {
                    crate::features::history::mutations::delete_session_file(
                        Path::new(&file),
                        |_| runner.delete_current_session(&file),
                    )?;
                }
            }
        } else if let Some(file) = record.session_file.clone() {
            if !session_file_missing(&file) {
                crate::features::history::mutations::delete_session_file(
                    Path::new(&file),
                    |file| {
                        self.delete_with_temporary_process(
                            file,
                            Some(&record),
                            record.cwd.as_deref(),
                        )
                    },
                )?;
            }
        }
        self.remove_task(id)
    }

    /// 精确裁剪现有会话文件前调用：如果这条会话正被一个**空闲**任务进程打开，先关闭进程拿开文件锁并返回任务 id，
    /// 调用方改写完文件后用 `restart_task` 让它重新加载裁剪后的会话；正在运行 / 等待确认的任务直接拒绝，避免打断或并发写坏。
    pub fn pause_session_file_owner_for_rewrite(
        &self,
        session_file: &str,
    ) -> Result<Option<String>, String> {
        let wanted = crate::tasks::registry::path_key(session_file);
        let existing = self
            .registry
            .lock()
            .find_task_by_session_file(session_file)
            .map(|task| task.id);
        let Some(task_id) = existing else {
            return Ok(None);
        };
        let runner = self.runners.lock().get(&task_id).cloned();
        let Some(runner) = runner else {
            return Ok(None);
        };
        if !runner.has_process_or_starting() {
            return Ok(None);
        }
        let matches = runner
            .current_session_file()
            .map(|current| crate::tasks::registry::path_key(&current) == wanted)
            .unwrap_or(true);
        if !matches {
            return Ok(None);
        }
        if !runner.restartable() {
            return Err("会话正在运行、等待确认或执行工作流，无法精确删除分支；请先停止任务，或选择整个会话彻底删除".to_string());
        }
        runner.close();
        Ok(Some(task_id))
    }

    /// 删除一条历史会话（已归档的、终端里开的）：挂在任务上的按任务删，没挂的起临时 omp 删。
    pub fn delete_session(&self, session_file: &str, cwd: &str) -> Result<(), String> {
        let existing = self.registry.lock().find_task_by_session_file(session_file);
        if let Some(existing) = existing {
            let current = self
                .runners
                .lock()
                .get(&existing.id)
                .and_then(|runner| runner.current_session_file());
            if live_session_matches(current.as_deref(), session_file) {
                return self.delete_task(&existing.id);
            }
            // 请求的是该任务的旧会话：活进程正开着另一份文件，不能拿它去执行 `/delete`
            // （omp 会删当前会话）。按文件走带租约的临时进程删除，任务本身保留。
            let owner_ids = crate::features::workflows::task_session_ids(Some(session_file), &[]);
            if session_file_missing(session_file) {
                self.schedule_handoff(cwd.to_string(), owner_ids, None, Some(existing.id.clone()));
                return Ok(());
            }
            crate::features::history::mutations::delete_session_file(
                Path::new(session_file),
                |file| self.delete_with_temporary_process(file, Some(&existing), Some(cwd)),
            )?;
            self.schedule_handoff(cwd.to_string(), owner_ids, None, Some(existing.id));
            return Ok(());
        }
        let owner_ids = crate::features::workflows::task_session_ids(Some(session_file), &[]);
        if session_file_missing(session_file) {
            self.schedule_handoff(cwd.to_string(), owner_ids, None, None);
            return Ok(());
        }
        let file = Path::new(session_file);
        crate::features::history::mutations::delete_session_file(file, |file| {
            self.delete_with_temporary_process(file, None, Some(cwd))
        })?;
        self.schedule_handoff(cwd.to_string(), owner_ids, None, None);
        Ok(())
    }

    /// 临时进程用的任务记录 / 项目：file 是它用 `--resume` 打开的那个会话。
    fn temporary_record_for_file(
        &self,
        file: &Path,
        owner: Option<&TaskRecord>,
        cwd: Option<&str>,
    ) -> (TaskRecord, Project) {
        let dir = owner
            .and_then(|record| record.cwd.clone())
            .or_else(|| cwd.map(str::to_owned))
            .or_else(|| {
                file.parent()
                    .map(|parent| parent.to_string_lossy().into_owned())
            });
        let project = owner
            .and_then(|record| self.registry.lock().find_project(&record.project_id))
            .or_else(|| {
                dir.as_deref()
                    .and_then(|dir| self.registry.lock().find_project_by_path(dir))
            })
            .unwrap_or_else(|| {
                let path = dir
                    .clone()
                    .unwrap_or_else(|| file.to_string_lossy().into_owned());
                Project {
                    id: String::new(),
                    name: Path::new(&path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                        .to_string(),
                    path,
                    hidden: true,
                    extra: Map::new(),
                }
            });
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or_default();
        let record = match owner {
            Some(owner) => owner.clone(),
            None => TaskRecord {
                id: uuid::Uuid::new_v4().to_string(),
                project_id: project.id.clone(),
                session_file: Some(file.to_string_lossy().into_owned()),
                title: String::new(),
                created_at: now,
                updated_at: now,
                archived: false,
                model: None,
                thinking_level: None,
                auto_compact_threshold: None,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                fork_from: None,
                cwd: dir,
                left_session_files: None,
                extra: Map::new(),
            },
        };
        (record, project)
    }

    /// 没有进程的会话：先问 `omp session lease`（占着就拒绝），再起一个临时 omp `--resume` 发 `/delete`；不进任务表。
    fn delete_with_temporary_process(
        &self,
        file: &Path,
        owner: Option<&TaskRecord>,
        cwd: Option<&str>,
    ) -> Result<(), String> {
        let state = self
            .app
            .try_state::<AppState>()
            .ok_or_else(|| "app state is not available".to_string())?;
        if crate::features::history::mutations::session_lease_held(&state, file)? {
            return Err("the session is open in another omp process".into());
        }
        let (record, project) = self.temporary_record_for_file(file, owner, cwd);
        let host = self.temporary_host(record.clone());
        let runner = TspRunner::new(record, project, host);
        self.temporary.lock().push(Arc::clone(&runner));
        let result = runner.delete_session(&file.to_string_lossy());
        self.temporary
            .lock()
            .retain(|entry| !Arc::ptr_eq(entry, &runner));
        runner.dispose();
        result
    }

    /// Chat Graph 压缩：对一个 Studio 刚写出的派生会话文件起临时 omp 发压缩命令（经 omp 写它自己的会话文件），
    /// 成功后进程立即退出；派生文件失败由调用方清理。
    pub fn compress_session_file(
        &self,
        file: &str,
        cwd: &str,
        command: &str,
    ) -> Result<(), String> {
        let path = Path::new(file);
        if session_file_missing(file) {
            return Err("the derived session file does not exist".into());
        }
        let (record, project) = self.temporary_record_for_file(path, None, Some(cwd));
        let host = self.temporary_host(record.clone());
        let runner = TspRunner::new(record, project, host);
        self.temporary.lock().push(Arc::clone(&runner));
        let result = runner.compact_command(command);
        self.temporary
            .lock()
            .retain(|entry| !Arc::ptr_eq(entry, &runner));
        runner.dispose();
        result
    }

    pub fn get_tsp_snapshot(&self, id: &str) -> Result<Value, String> {
        if let Some(feed) = crate::tasks::feed::tsp_feed() {
            feed.mirror(id);
        }
        Ok(self.runner(id)?.tsp_snapshot())
    }

    pub fn release_tsp_document(&self, id: &str) {
        if let Some(feed) = crate::tasks::feed::tsp_feed() {
            feed.release(id);
        }
    }

    pub fn get_tsp_seq(&self, id: &str) -> Result<Value, String> {
        let seq = self.runner(id)?.tsp_seq();
        let delivered = crate::tasks::feed::tsp_feed()
            .map(|feed| feed.delivered(id, seq))
            .unwrap_or(seq);
        Ok(json!(delivered))
    }

    pub fn get_tsp_blob(&self, id: &str, blob_id: &str) -> Result<Value, String> {
        Ok(self.runner(id)?.tsp_blob(blob_id).unwrap_or(Value::Null))
    }

    pub fn send_tsp_event(&self, id: &str, event: Value) -> Result<(), String> {
        self.runner(id)?.send_event(event)
    }

    pub fn send_tsp_keys(&self, id: &str, data: &str) -> Result<(), String> {
        self.runner(id)?.send_keys(data.to_string())
    }

    // ───── 任务级 TSP 命令（切模型 / 思考强度 / 快慢模式、压缩、斜杠命令、/context） ─────

    pub fn set_task_model(&self, id: &str, model: &Value) -> Result<(), String> {
        let provider = model
            .get("provider")
            .and_then(Value::as_str)
            .ok_or_else(|| "model.provider must be a string".to_string())?;
        let model_id = model
            .get("modelId")
            .and_then(Value::as_str)
            .ok_or_else(|| "model.modelId must be a string".to_string())?;
        self.runner(id)?.set_model(provider, model_id)
    }

    pub fn set_task_thinking_level(&self, id: &str, level: &str) -> Result<(), String> {
        self.runner(id)?.set_thinking_level(level)
    }

    pub fn set_task_fast_mode(&self, id: &str, enabled: bool) -> Result<(), String> {
        self.runner(id)?.set_fast_mode(enabled)
    }

    pub fn set_task_slow_mode(&self, id: &str, enabled: bool) -> Result<(), String> {
        self.runner(id)?.set_slow_mode(enabled)
    }

    /// 设置本会话的自动压缩阈值覆盖：写该任务的 `compaction-overlays/<id>.yml`（运行中的 omp 设置监视器会
    /// 自动重读），同时写回 tasks.json 与 TaskState；删记录失败时恢复旧覆盖层。
    pub fn set_task_auto_compact_threshold(
        &self,
        id: &str,
        threshold: Option<i64>,
    ) -> Result<(), String> {
        if let Some(value) = threshold {
            crate::tasks::auto_compact::validate(value)?;
        }
        let runner = self.runner(id)?;
        let state = self
            .app
            .try_state::<AppState>()
            .ok_or_else(|| "app state is not available".to_string())?;
        let previous = runner.record().auto_compact_threshold;
        crate::tasks::auto_compact::write_overlay(&state.paths.user_data, id, threshold)?;
        let updated = match self
            .registry
            .lock()
            .update_task(id, json!({ "autoCompactThreshold": threshold }))
        {
            Ok(record) => record,
            Err(error) => {
                let _ =
                    crate::tasks::auto_compact::write_overlay(&state.paths.user_data, id, previous);
                return Err(error);
            }
        };
        runner.apply_record(updated);
        Ok(())
    }

    pub fn compact_task(&self, id: &str) -> Result<(), String> {
        self.runner(id)?.compact()
    }

    pub fn submit_queued_messages(&self, id: &str) -> Result<(), String> {
        self.runner(id)?.submit_queued_messages()
    }

    pub fn submit_queued_message_now(&self, id: &str, item_id: &str) -> Result<(), String> {
        self.runner(id)?.submit_queued_message_now(item_id)
    }

    pub fn edit_queued_message(&self, id: &str, item_id: &str) -> Result<Value, String> {
        self.runner(id)?.edit_queued_message(item_id)
    }

    pub fn remove_queued_message(&self, id: &str, item_id: &str) -> Result<(), String> {
        self.runner(id)?.remove_queued_message(item_id)
    }

    pub fn reorder_queued_messages(&self, id: &str, ordered_ids: &[String]) -> Result<(), String> {
        self.runner(id)?.reorder_queued_messages(ordered_ids)
    }

    pub fn run_task_command(&self, id: &str, cmd: &Value) -> Result<Value, String> {
        let text = self.runner(id)?.run_task_command(cmd)?;
        Ok(json!({ "text": text }))
    }

    pub fn list_task_models(&self, id: &str) -> Result<Value, String> {
        Ok(Value::Array(self.runner(id)?.list_models()))
    }

    /// models.yml 变了（providers 设置里改了上下文窗口 / 新增模型）：现读一遍模型目录，
    /// 推给所有运行中的任务并重新发布 TaskState，旧会话的 contextUsage / 模型参数也跟着更新。
    pub fn refresh_model_catalogs(&self) {
        let Some(state) = self.app.try_state::<AppState>() else {
            return;
        };
        let catalog = crate::features::omp_config::fetch_models::handle_list(&state, true)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
        if catalog.is_empty() {
            return;
        }
        let runners: Vec<Arc<TspRunner>> = self.runners.lock().values().cloned().collect();
        for runner in runners {
            runner.apply_model_catalog(catalog.clone());
        }
    }

    pub fn task_goal(&self, id: &str, op: &Value, objective: &Value) -> Result<Value, String> {
        let op = op
            .as_str()
            .ok_or_else(|| "op must be a string".to_string())?;
        let objective = match objective {
            Value::Null => None,
            Value::String(text) if crate::commands::arg::utf16_len(text) <= 4000 => {
                Some(text.as_str())
            }
            _ => return Err("objective must be a string or null".into()),
        };
        self.runner(id)?.goal(op, objective)
    }

    pub fn read_tsp_context(&self, id: &str) -> Result<Value, String> {
        Ok(self.runner(id)?.read_context()?.unwrap_or(Value::Null))
    }

    pub fn read_tsp_context_detail(&self, id: &str) -> Result<Value, String> {
        Ok(self
            .runner(id)?
            .read_context_detail()?
            .unwrap_or(Value::Null))
    }

    pub fn resize_tsp(&self, id: &str, cols: u16) -> Result<(), String> {
        self.runner(id)?.resize(cols);
        Ok(())
    }

    pub fn set_appearance(&self, dark: bool, reduce_motion: bool) {
        for runner in self.runners.lock().values() {
            runner.set_appearance(dark, reduce_motion);
        }
    }

    pub fn project_path(&self, id: &str) -> Result<String, String> {
        self.registry
            .lock()
            .find_project(id)
            .map(|project| project.path)
            .ok_or_else(|| format!("unknown project {id}"))
    }

    pub fn task_cwd(&self, id: &str) -> Result<String, String> {
        let runner = self.runners.lock().get(id).cloned();
        if let Some(runner) = runner {
            return Ok(runner.cwd());
        }
        // 已归档的任务没有运行时：按记录回退（cwd > worktree > 项目目录）。
        let record = self
            .registry
            .lock()
            .find_task(id)
            .ok_or_else(|| "任务不存在".to_string())?;
        if let Some(cwd) = record.cwd {
            return Ok(cwd);
        }
        if let Some(worktree) = record.worktree_path {
            return Ok(worktree);
        }
        self.registry
            .lock()
            .find_project(&record.project_id)
            .map(|project| project.path)
            .ok_or_else(|| "任务不存在".to_string())
    }

    pub fn task_title(&self, id: &str) -> Result<String, String> {
        Ok(self.runner(id)?.record().title)
    }

    /// 各任务在内存里移动过的叶子位置，按会话文件路径索引：项目会话图据此算真实的活跃路径。
    pub fn leaf_overrides(&self) -> HashMap<String, LeafOverride> {
        let runners: Vec<Arc<TspRunner>> = self.runners.lock().values().cloned().collect();
        let mut out = HashMap::new();
        for runner in runners {
            if let Some((file, override_value)) = runner.leaf_override_for_file() {
                out.insert(path_key(&file), override_value);
            }
        }
        out
    }

    pub fn task_workspace_dirs(&self, id: &str) -> Result<Vec<String>, String> {
        Ok(self.runner(id)?.workspace_dirs())
    }

    /// 在任务自己的 omp 里跑 /dirs /add-dir /remove-dir，并更新 TaskState.workspaceDirs；返回 omp 原文。
    pub fn run_workspace_dirs_command(&self, id: &str, cmd: &Value) -> Result<String, String> {
        self.runner(id)?.run_task_command(cmd)
    }

    /// 面板打开时对账：没有进程时 omp 那边本来就是空列表，什么都不做。
    pub fn refresh_workspace_dirs(&self, id: &str) -> Result<(), String> {
        let runner = self.runner(id)?;
        if !runner.has_process() {
            return Ok(());
        }
        runner.run_task_command(&json!({ "kind": "dirs" }))?;
        Ok(())
    }

    /// 按下标（1..n，同文件面板的根下标）移除额外目录。
    pub fn remove_workspace_dir_at(&self, id: &str, root: i64) -> Result<String, String> {
        let runner = self.runner(id)?;
        let dirs = runner.workspace_dirs();
        if root < 1 || root as usize > dirs.len() {
            return Err("unknown workspace directory".into());
        }
        runner.run_task_command(&json!({ "kind": "removeDir", "path": dirs[root as usize - 1] }))
    }

    pub fn list_session_links(&self) -> Vec<Value> {
        self.registry.lock().session_links()
    }

    /// 某个会话文件已经挂在哪个任务上（会话列表据此填 taskId）。
    pub fn task_for_session(&self, session_file: &str) -> Option<String> {
        self.registry
            .lock()
            .find_task_by_session_file(session_file)
            .map(|task| task.id)
    }

    pub fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        // 没起过进程的任务不需要走关进程收尾：原来会把所有空闲 runner 都 dispose 一遍（每个还会 publish / emit），
        // 任务多时退出要等好几秒，Windows 会把窗口标成"未响应"。只收真正的活动进程和临时进程。
        let mut runners: Vec<Arc<TspRunner>> = self
            .runners
            .lock()
            .values()
            .filter(|runner| runner.has_process_or_starting())
            .cloned()
            .collect();
        runners.extend(std::mem::take(&mut *self.temporary.lock()));
        if runners.is_empty() {
            return;
        }
        // 并行收尾：一个任务卡在启动 / omp 不响应，不该让其它任务和退出一起等；总时长有上限，剩下的交给 Job Object。
        let (tx, rx) = std::sync::mpsc::channel();
        let pending = runners.len();
        for runner in runners {
            let tx = tx.clone();
            std::thread::spawn(move || {
                runner.dispose();
                let _ = tx.send(());
            });
        }
        drop(tx);
        let deadline = std::time::Instant::now() + Duration::from_secs(SHUTDOWN_DEADLINE_SECS);
        let mut left = pending;
        while left > 0 {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                log::warn!("shutdown: {left} task(s) are still closing; their processes are left to the Job Object");
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(()) => left -= 1,
                Err(_) => {
                    log::warn!("shutdown: {left} task(s) did not finish closing in time");
                    break;
                }
            }
        }
    }

    /// 安装更新失败后恢复进程管理：任务记录还在，但 runner 已经 dispose（不能再用）；按记录重建一遍。
    pub fn revive_after_failed_shutdown(self: &Arc<Self>) {
        self.shutting_down.store(false, Ordering::SeqCst);
        self.runners.lock().clear();
        *self.foreground.lock() = None;
        self.init();
    }

    /// 活任务当前打开的会话（omp OSC 报的优先）；树 / 压缩前历史必须和动作目标用同一份。
    pub fn current_session_file_of(&self, id: &str) -> Result<Option<String>, String> {
        if let Some(runner) = self.runners.lock().get(id).cloned() {
            if let Some(file) = runner.current_session_file() {
                return Ok(Some(file));
            }
        }
        self.session_file_of(id)
    }

    pub fn session_file_of(&self, id: &str) -> Result<Option<String>, String> {
        let record = self
            .registry
            .lock()
            .find_task(id)
            .ok_or_else(|| "任务不存在".to_string())?;
        Ok(record.session_file)
    }

    /// 给会话树里的条目打标签：必须由 omp 的 `/tree` 完成（studio 不直接改会话文件）；
    /// 进程没起时由 `label_entry` 自己 start（和回溯 / fork 一致）。
    pub fn label_tree_entry(
        &self,
        task_id: &str,
        entry_id: &str,
        label: Option<&str>,
    ) -> Result<(), String> {
        let _record = self
            .registry
            .lock()
            .find_task(task_id)
            .ok_or_else(|| "任务不存在".to_string())?;
        let runner = self
            .runners
            .lock()
            .get(task_id)
            .cloned()
            .ok_or_else(|| "这个任务已经归档，先重新打开它再改标签".to_string())?;
        runner.label_entry(entry_id, label)
    }
}

pub fn emit_task_removed(app: &AppHandle, id: &str) {
    // 任务移除的统一收尾（Electron 版 runtime.ts 的 taskRemoved 回调）：草稿和导出记录不能跟着记录一起留下。
    if let Some(feed) = crate::tasks::feed::tsp_feed() {
        feed.release(id);
    }
    if let Some(state) = app.try_state::<AppState>() {
        state.exports.lock().remove(id);
        if let Err(error) = state.drafts.forget(id) {
            log::warn!("forget draft of {id} failed: {error}");
        }
    }
    crate::pet::on_task_removed(app, id);
    let _ = app.emit("studio:event:taskRemoved", id);
}

/// 活进程当前文件与请求删除的文件是否一致；没有活进程时按记录删除。
fn live_session_matches(current: Option<&str>, requested: &str) -> bool {
    current
        .map(|current| path_key_of(current) == path_key_of(requested))
        .unwrap_or(true)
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

pub fn path_key_of(path: &str) -> String {
    path_key(path)
}

/// 历史会话建任务记录时的标题：去掉图标字形，取首条消息第一行（太长截断）。
fn history_title(title: Option<&str>) -> String {
    let Some(title) = title else {
        return String::new();
    };
    let stripped = crate::tsp::document::strip_icon_glyphs(title);
    let from_prompt = title_from_prompt(&stripped);
    if from_prompt.is_empty() {
        stripped
    } else {
        from_prompt
    }
}

/// 会话文件开头一小段的标题和首条用户消息（只读，不要求是合法会话）；文件不在时返回空。
fn session_head_title(file: &Path) -> Result<(Option<String>, Option<String>), String> {
    use std::io::Read;
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
        Err(error) => return Err(error.to_string()),
    };
    let mut handle = std::fs::File::open(file).map_err(|error| error.to_string())?;
    let mut buffer = vec![0u8; metadata.len().min(256 * 1024) as usize];
    let read = handle
        .read(&mut buffer)
        .map_err(|error| error.to_string())?;
    buffer.truncate(read);
    let text = String::from_utf8_lossy(&buffer);
    let mut title = None;
    let mut first_prompt = None;
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(object) = value.as_object() else {
            continue;
        };
        if title.is_none() && object.get("type").and_then(Value::as_str) == Some("session") {
            title = object
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if first_prompt.is_none()
            && object.get("type").and_then(Value::as_str) == Some("message")
            && object
                .get("message")
                .and_then(Value::as_object)
                .and_then(|message| message.get("role"))
                .and_then(Value::as_str)
                == Some("user")
        {
            first_prompt = crate::features::history::session_tree::user_entry_full_text(object);
        }
        if title.is_some() && first_prompt.is_some() {
            break;
        }
    }
    Ok((title, first_prompt))
}

impl TaskPool {
    pub fn resume_session(
        &self,
        session_file: &str,
        cwd: &str,
        title: Option<&str>,
        modified_at: i64,
    ) -> Result<Value, String> {
        // 先取出记录再进分支：`if let Some(x) = self.registry.lock()...` 会把临时锁活到整个分支体，
        // 分支里再 `lock` 同一把非重入锁就死锁（历史会话点开就是这么卡住的）。
        let existing = self.registry.lock().find_task_by_session_file(session_file);
        if let Some(existing) = existing {
            let live = self.runners.lock().get(&existing.id).cloned();
            if let Some(runner) = live {
                return Ok(runner.state_json());
            }
            // 任务还挂着原项目就保持归属：worktree 里、`/move` 过的会话不该被挂到会话文件所在目录的项目上。
            // 原项目记录没了（用户删掉了项目）才按参考规则回退到 cwd 对应的项目。
            let own = self.registry.lock().find_project(&existing.project_id);
            let project = match own {
                Some(own) => self.ensure_project(&own.path)?,
                None => self.ensure_project(cwd)?,
            };
            let mut patch = json!({ "archived": false });
            if project.id != existing.project_id {
                patch["projectId"] = json!(project.id);
            }
            let record = self.registry.lock().update_task(&existing.id, patch)?;
            let runner = TspRunner::new(record, project, self.host());
            self.runners
                .lock()
                .insert(runner.id.clone(), Arc::clone(&runner));
            let state = runner.state_json();
            self.emit_state(state.clone());
            // 已归档的任务恢复成未归档：不主动起进程（渲染进程打开任务时 openTask 会起），和参考版一致。
            return Ok(state);
        }
        let info = std::fs::metadata(cwd)
            .map_err(|error| format!("project directory is missing: {error}"))?;
        if !info.is_dir() {
            return Err("project directory is missing".into());
        }
        let project = self.ensure_project(cwd)?;
        let mut fields = Map::new();
        fields.insert("projectId".into(), json!(project.id));
        fields.insert("sessionFile".into(), json!(session_file));
        fields.insert("title".into(), json!(history_title(title)));
        fields.insert("model".into(), Value::Null);
        fields.insert("thinkingLevel".into(), Value::Null);
        fields.insert("updatedAt".into(), json!(modified_at));
        let record = self.registry.lock().add_task(fields)?;
        let runner = TspRunner::new(record, project, self.host());
        self.runners
            .lock()
            .insert(runner.id.clone(), Arc::clone(&runner));
        let state = runner.state_json();
        self.emit_state(state.clone());
        let start = Arc::clone(&runner);
        std::thread::spawn(move || {
            if let Err(error) = start.start() {
                log::warn!("task {} failed to start: {error}", start.id);
            }
        });
        Ok(state)
    }

    /// 归档一条还没挂在任务上的历史会话：建一条已归档的任务记录，不起进程。
    pub fn archive_session(
        &self,
        session_file: &str,
        cwd: &str,
        title: Option<&str>,
        modified_at: i64,
    ) -> Result<(), String> {
        let existing = self.registry.lock().find_task_by_session_file(session_file);
        if let Some(existing) = existing {
            if self.runners.lock().contains_key(&existing.id) {
                return self.archive_task(&existing.id);
            }
            if !existing.archived {
                self.registry
                    .lock()
                    .update_task(&existing.id, json!({ "archived": true }))?;
                self.trigger_handoff_for_record(&existing, None, Some(&existing.id), None);
            }
            return Ok(());
        }
        // 任务记录要挂在项目上：会话的目录还不是项目就加进来；已是隐藏项目时保持隐藏（归档不该把同目录的其它会话一起显示出来）。
        let known = self.registry.lock().find_project_by_path(cwd);
        let project = match known {
            Some(project) => project,
            None => self.ensure_project(cwd)?,
        };
        let mut fields = Map::new();
        fields.insert("projectId".into(), json!(project.id));
        fields.insert("sessionFile".into(), json!(session_file));
        fields.insert("title".into(), json!(history_title(title)));
        fields.insert("model".into(), Value::Null);
        fields.insert("thinkingLevel".into(), Value::Null);
        fields.insert("updatedAt".into(), json!(modified_at));
        let record = self.registry.lock().add_task(fields)?;
        self.registry
            .lock()
            .update_task(&record.id, json!({ "archived": true }))?;
        let owner_ids = crate::features::workflows::task_session_ids(Some(session_file), &[]);
        self.schedule_handoff(cwd.to_string(), owner_ids, Some(record.id.clone()), None);
        Ok(())
    }
}

impl TaskPool {
    fn record_cwd(&self, record: &TaskRecord) -> String {
        record
            .cwd
            .clone()
            .or_else(|| record.worktree_path.clone())
            .or_else(|| {
                self.registry
                    .lock()
                    .find_project(&record.project_id)
                    .map(|project| project.path)
            })
            .unwrap_or_default()
    }

    fn session_lineage_ids(&self, file: &str) -> Vec<String> {
        match crate::features::history::session_header::read_session_header(Path::new(file)) {
            Ok(Some(header)) => {
                let resolver: &dyn Fn(&str) -> Option<String> = &*self.resolve_session_file;
                crate::features::workflows::session_lineage(&header, Some(resolver))
                    .map(|lineage| lineage.ids)
                    .unwrap_or_else(|_| vec![header.id])
            }
            _ => crate::features::workflows::task_session_ids(Some(file), &[]),
        }
    }

    /// owner 会话是否已经没有活跃归属：未归档任务 / 历史会话都还算“在”，归档和已删算“消失”；
    /// 回溯旧文件（`leftSessionFiles`）由任务当前会话继承，视为旧 owner 已让位。
    fn owner_session_gone(&self, owner_id: &str) -> bool {
        let records = self.registry.lock().list_tasks();
        let mut archived_match = false;
        for record in &records {
            let ids = record_session_ids(record, None);
            if !ids.iter().any(|id| id == owner_id) {
                continue;
            }
            if record.archived {
                archived_match = true;
                continue;
            }
            let current_id = record.session_file.as_deref().and_then(|file| {
                crate::features::workflows::task_session_ids(Some(file), &[])
                    .into_iter()
                    .next()
            });
            if current_id.as_deref() == Some(owner_id) {
                // 关了标签但任务 / 文件还在：owner 仍是它，别的 fork 不能抢。
                if record
                    .session_file
                    .as_deref()
                    .is_some_and(|file| Path::new(file).exists())
                {
                    return false;
                }
            } else {
                return true;
            }
        }
        if archived_match {
            return true;
        }
        if let Some(file) = (self.resolve_session_file)(owner_id) {
            if Path::new(&file).exists() {
                return false;
            }
        }
        true
    }

    /// 在同一个项目里找 owner 的继承者（未归档、会话文件还在的后代任务）。
    /// 优先级：显式目标 → 前台 → 有活进程 → 更近的层级 → 最近活动 → task id 稳定排序。
    fn choose_successor(
        &self,
        owner_ids: &[String],
        cwd: &str,
        excluded_task: Option<&str>,
        preferred: Option<&str>,
    ) -> Option<String> {
        let target_key = crate::features::workflows::project_key(cwd);
        let records = self.registry.lock().list_tasks();
        let foreground = self.foreground.lock().clone();
        let live: HashMap<String, bool> = self
            .runners
            .lock()
            .iter()
            .map(|(id, runner)| (id.clone(), runner.has_process()))
            .collect();
        struct Candidate {
            task_id: String,
            preferred: bool,
            foreground: bool,
            live: bool,
            depth: usize,
            updated_at: i64,
        }
        let mut candidates = Vec::new();
        for record in &records {
            if record.archived || excluded_task == Some(record.id.as_str()) {
                continue;
            }
            let Some(file) = record.session_file.as_deref() else {
                continue;
            };
            if !Path::new(file).exists() {
                continue;
            }
            if crate::features::workflows::project_key(&self.record_cwd(record)) != target_key {
                continue;
            }
            let lineage = self.session_lineage_ids(file);
            let Some(own_id) = lineage.first() else {
                continue;
            };
            if owner_ids.iter().any(|id| id == own_id) {
                continue;
            }
            let Some(depth) = lineage
                .iter()
                .position(|id| owner_ids.iter().any(|owner| owner == id))
            else {
                continue;
            };
            if depth == 0 {
                continue;
            }
            candidates.push(Candidate {
                task_id: record.id.clone(),
                preferred: preferred == Some(record.id.as_str()),
                foreground: foreground.as_deref() == Some(record.id.as_str()),
                live: live.get(&record.id).copied().unwrap_or(false),
                depth,
                updated_at: record.updated_at,
            });
        }
        candidates.sort_by(|a, b| {
            b.preferred
                .cmp(&a.preferred)
                .then_with(|| b.foreground.cmp(&a.foreground))
                .then_with(|| b.live.cmp(&a.live))
                .then_with(|| a.depth.cmp(&b.depth))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        candidates
            .into_iter()
            .next()
            .map(|candidate| candidate.task_id)
    }

    /// 任务进程就绪后查询自己该接管的旧 owner run（watcher 每秒调用，内部 2s 限速）。
    fn pending_workflow_adoptions(&self, task_id: &str) -> Vec<(String, String)> {
        let record = match self.registry.lock().find_task(task_id) {
            Some(record) => record,
            None => return Vec::new(),
        };
        if record.archived {
            return Vec::new();
        }
        let Some(file) = record.session_file.clone() else {
            return Vec::new();
        };
        if !Path::new(&file).exists() {
            return Vec::new();
        }
        let lineage = self.session_lineage_ids(&file);
        if lineage.len() < 2 {
            return Vec::new();
        }
        let own_id = lineage[0].clone();
        let mut ancestors = Vec::new();
        for id in lineage.into_iter().skip(1) {
            if id != own_id && !ancestors.contains(&id) {
                ancestors.push(id);
            }
        }
        if ancestors.is_empty() {
            return Vec::new();
        }
        let Some(state) = self.app.try_state::<AppState>() else {
            return Vec::new();
        };
        let cwd = self.record_cwd(&record);
        let mut out = Vec::new();
        for owner in ancestors {
            if !self.owner_session_gone(&owner) {
                continue;
            }
            if self
                .choose_successor(std::slice::from_ref(&owner), &cwd, None, None)
                .as_deref()
                != Some(task_id)
            {
                continue;
            }
            for run in crate::features::workflows::active_runs_owned_by(
                &cwd,
                std::slice::from_ref(&owner),
                &state.paths.home,
                &state.paths.omp_agent_dir,
            ) {
                if run.owner_session_id == owner {
                    out.push((run.run_id, owner.clone()));
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn trigger_handoff_for_record(
        &self,
        record: &TaskRecord,
        extra_current_file: Option<&str>,
        excluded_task: Option<&str>,
        preferred: Option<&str>,
    ) {
        let owner_ids = record_session_ids(record, extra_current_file);
        let cwd = self.record_cwd(record);
        self.schedule_handoff(
            cwd,
            owner_ids,
            excluded_task.map(str::to_owned),
            preferred.map(str::to_owned),
        );
    }

    fn schedule_handoff(
        &self,
        cwd: String,
        owner_ids: Vec<String>,
        excluded_task: Option<String>,
        preferred: Option<String>,
    ) {
        let mut owner_ids: Vec<String> =
            owner_ids.into_iter().filter(|id| !id.is_empty()).collect();
        owner_ids.sort();
        owner_ids.dedup();
        if owner_ids.is_empty() {
            return;
        }
        let Some(pool) = self.self_weak.get().and_then(Weak::upgrade) else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("workflow-handoff".to_string())
            .spawn(move || {
                // 给被删 / 被归档的旧进程一点收尾时间；真正的互斥由插件 run lease 保证。
                std::thread::sleep(Duration::from_millis(200));
                pool.run_handoff(
                    &cwd,
                    &owner_ids,
                    excluded_task.as_deref(),
                    preferred.as_deref(),
                );
            });
        if let Err(error) = spawned {
            log::warn!("starting workflow handoff worker failed: {error}");
        }
    }

    fn run_handoff(
        &self,
        cwd: &str,
        owner_ids: &[String],
        excluded_task: Option<&str>,
        preferred: Option<&str>,
    ) {
        let gone: Vec<String> = owner_ids
            .iter()
            .filter(|id| self.owner_session_gone(id))
            .cloned()
            .collect();
        if gone.is_empty() {
            return;
        }
        let Some(state) = self.app.try_state::<AppState>() else {
            return;
        };
        for owner in gone {
            let runs = crate::features::workflows::active_runs_owned_by(
                cwd,
                std::slice::from_ref(&owner),
                &state.paths.home,
                &state.paths.omp_agent_dir,
            );
            if runs.is_empty() {
                continue;
            }
            let Some(target) =
                self.choose_successor(std::slice::from_ref(&owner), cwd, excluded_task, preferred)
            else {
                continue;
            };
            let runner = self.runners.lock().get(&target).cloned();
            let Some(runner) = runner else {
                continue;
            };
            if !runner.has_process() {
                // 目标进程还没开：它启动后由 watcher 的 pending_workflow_adoptions 接管。
                continue;
            }
            for run in runs {
                if run.owner_session_id != owner {
                    continue;
                }
                if let Err(error) = runner.adopt_workflow(&run.run_id, &owner) {
                    log::warn!(
                        "task {target} adopting workflow run {} from session {owner} failed: {error}",
                        run.run_id
                    );
                }
            }
        }
    }
}

// ---------- 会话树：分叉和就地回溯 ----------

/// 分叉的新任务字段：同项目、同 cwd / worktree / 模型；会话文件是刚裁剪出的新文件，不再记 forkFrom。
fn fork_task_fields(record: &TaskRecord, session_file: &str) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("projectId".into(), json!(record.project_id));
    fields.insert("sessionFile".into(), json!(session_file));
    fields.insert("forkFrom".into(), Value::Null);
    // 控制台标题（不是 omp 或用户起的）不沿用：留空，分叉起来后用 omp 的标题。
    fields.insert(
        "title".into(),
        json!(if looks_like_console_title(&record.title) {
            String::new()
        } else {
            record.title.clone()
        }),
    );
    fields.insert("model".into(), json!(record.model));
    fields.insert("thinkingLevel".into(), json!(record.thinking_level));
    fields.insert("worktreePath".into(), json!(record.worktree_path));
    fields.insert("worktreeBranch".into(), json!(record.worktree_branch));
    fields.insert("worktreeBase".into(), json!(record.worktree_base));
    fields.insert("cwd".into(), json!(record.cwd));
    fields
}

/// 按 `root → 分叉点` 裁剪原会话文件，写到同目录的新文件；原文件一个字节不碰。
/// 先写文件再建任务记录：写失败时不会留下指向不存在文件的任务。
fn write_fork_session_file(
    source_file: &str,
    point: &crate::features::history::session_tree::ForkPoint,
    new_id: &str,
    now: &str,
) -> Result<String, String> {
    let source_text = std::fs::read_to_string(source_file).map_err(|error| error.to_string())?;
    let pruned = crate::features::history::session_tree::prune_session_for_fork(
        &source_text,
        new_id,
        source_file,
        point.leaf_id.as_deref(),
        now,
    )?;
    let session_file =
        crate::features::history::session_tree::fork_session_file_path(source_file, new_id, now)?;
    crate::settings::write_text_atomic(Path::new(&session_file), &pruned.text)
        .map_err(|error| error.to_string())?;
    Ok(session_file)
}

impl TaskPool {
    /// 从一条用户消息 / AI Output 分叉出新任务：先按 `root → 分叉点` 裁剪出一份线性会话文件，
    /// 再用 `--resume=<新文件>` 起进程（omp 的 `--fork` 会整份复制，把父会话废弃的分支也带进来）。
    /// `before-user` 把用户消息原文返回给输入框；其它模式返回空串。原任务不动。
    pub fn fork_task(
        &self,
        id: &str,
        entry_id: Option<&str>,
        mode: &str,
    ) -> Result<(Value, String), String> {
        let source = self.runner(id)?;
        source.assert_turn_finished()?;
        let record = source.record();
        let file = source
            .current_session_file()
            .ok_or_else(|| "this task has no session file yet".to_string())?;
        let entries = crate::features::history::session_tree::read_session_entries(
            std::path::Path::new(&file),
        )?;
        let override_value = source
            .leaf_override_for_file()
            .map(|(_, override_value)| override_value);
        let point = crate::features::history::session_tree::prepare_fork(
            &entries,
            entry_id,
            mode,
            override_value.as_ref(),
        )?;
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let new_id = uuid::Uuid::new_v4().to_string();
        let session_file = write_fork_session_file(&file, &point, &new_id, &now)?;
        let project = self
            .registry
            .lock()
            .find_project(&record.project_id)
            .ok_or_else(|| "unknown project".to_string())?;
        let fields = fork_task_fields(&record, &session_file);
        let forked = self.registry.lock().add_task(fields)?;
        // 分叉出的新会话继承源会话的标签（只继承一次，之后两边独立）。
        if let Some(source_id) = session_id_of_file(&file) {
            inherit_session_tags_between(&self.app, &source_id, &new_id);
        }
        let runner = TspRunner::new(forked, project, self.host());
        self.runners
            .lock()
            .insert(runner.id.clone(), Arc::clone(&runner));
        runner.start()?;
        Ok((runner.state_json(), point.text))
    }

    /// 在同一个会话文件里把叶子移到一条消息（branchTask）；返回那条用户消息的文字。
    pub fn branch_task(
        &self,
        id: &str,
        entry_id: &str,
        include: bool,
        summarize: bool,
    ) -> Result<(String, bool), String> {
        let runner = self.runner(id)?;
        runner.rewind_at(entry_id, include, summarize)
    }
}

impl TaskPool {
    pub fn focus_subagent(&self, id: &str, name: &str) -> Result<(), String> {
        self.runner(id)?.focus_subagent(name)
    }

    pub fn steer_subagent(&self, id: &str, name: &str, text: &str) -> Result<(), String> {
        self.runner(id)?.steer_subagent(name, text)
    }

    pub fn kill_subagent(&self, id: &str, name: &str) -> Result<(), String> {
        self.runner(id)?.kill_subagent(name)
    }

    pub fn revive_subagent(&self, id: &str, name: &str) -> Result<(), String> {
        self.runner(id)?.revive_subagent(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_session_comparison_uses_path_keys() {
        assert!(live_session_matches(None, "C:\\x\\a.jsonl"));
        #[cfg(windows)]
        assert!(live_session_matches(
            Some("C:\\X\\S.JSONL"),
            "c:\\x\\s.jsonl"
        ));
        assert!(!live_session_matches(
            Some("C:\\x\\a.jsonl"),
            "C:\\x\\b.jsonl"
        ));
    }
    use crate::features::history::session_tree::{
        parse_session_entries, prepare_fork, read_session_entries,
    };
    use crate::tasks::registry::ModelKey;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("omp-studio-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn record(session_file: Option<String>) -> TaskRecord {
        TaskRecord {
            id: "task-1".into(),
            project_id: "project-1".into(),
            session_file,
            title: "keep me".into(),
            created_at: 1,
            updated_at: 2,
            archived: false,
            model: Some(ModelKey {
                provider: "deepseek".into(),
                model_id: "deepseek-v4-flash".into(),
            }),
            thinking_level: Some("high".into()),
            auto_compact_threshold: None,
            worktree_path: Some("C:/worktree".into()),
            worktree_branch: Some("omp/fork".into()),
            worktree_base: Some("main".into()),
            fork_from: Some("C:/old/gone.jsonl".into()),
            cwd: Some("C:/worktree".into()),
            left_session_files: Some(vec!["C:/left/one.jsonl".into()]),
            extra: Map::new(),
        }
    }

    #[test]
    fn fork_writes_a_pruned_chain_and_leaves_the_parent_file_untouched() {
        let dir = temp_dir("fork");
        let source = dir.join("2026-10-21T18-14-31-448Z_branched.jsonl");
        let original = include_str!("../../../fixtures/omp-session/branched.jsonl");
        std::fs::write(&source, original).unwrap();
        let source_file = source.to_string_lossy().into_owned();
        let entries = read_session_entries(&source).unwrap();
        // BETA 那条用户消息；分叉在新文件里停在它之前。
        let point = prepare_fork(&entries, Some("b772c2f5"), "before-user", None).unwrap();
        assert_eq!(point.text, "Reply with exactly: BETA. No tools.");

        let now = "2026-12-11T00:00:00.000Z";
        let new_id = "01a26aaa-1111-7000-8000-000000000000";
        let new_file = write_fork_session_file(&source_file, &point, new_id, now).unwrap();

        // 原父会话一个字节没变。
        assert_eq!(std::fs::read_to_string(&source).unwrap(), original);
        assert_eq!(
            Path::new(&new_file)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            format!("2026-12-11T00-00-00-000Z_{new_id}.jsonl")
        );

        let pruned = std::fs::read_to_string(&new_file).unwrap();
        let ids: Vec<String> = parse_session_entries(&pruned)
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(
            ids,
            ["c98d384e", "7013a55d", "beac8e08", "0ac1f5b8", "42095935", "a6b4e493",]
        );
        let header: Value = serde_json::from_str(pruned.lines().nth(1).unwrap()).unwrap();
        assert_eq!(header["type"], "session");
        assert_eq!(header["id"], new_id);
        assert_eq!(header["timestamp"], now);
        assert_eq!(header["parentSession"], source_file.as_str());
        assert_eq!(header["forkTrigger"], "edit");
        assert_eq!(header["branchOf"], "01a15fac-0518-70e8-83a4-c77fcf32657b");
        assert_eq!(header["forkedAt"], "a6b4e493");

        // 新任务用 --resume=<新文件> 起，不再用 --fork。
        let fields = fork_task_fields(&record(Some(source_file.clone())), &new_file);
        assert_eq!(fields["sessionFile"], json!(new_file.clone()));
        assert_eq!(fields["forkFrom"], Value::Null);
        assert_eq!(fields["title"], json!("keep me"));
        assert_eq!(fields["projectId"], json!("project-1"));
        assert_eq!(
            fields["model"],
            json!({ "provider": "deepseek", "modelId": "deepseek-v4-flash" })
        );
        assert_eq!(fields["thinkingLevel"], json!("high"));
        assert_eq!(fields["worktreePath"], json!("C:/worktree"));
        assert_eq!(fields["cwd"], json!("C:/worktree"));
        let forked = record(Some(new_file.clone()));
        assert_eq!(
            session_launch_args(&forked),
            vec![format!("--resume={new_file}")]
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
