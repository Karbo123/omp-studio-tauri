// 任务池：项目、任务记录和运行时（TspRunner）的集合。和 Electron 版 src/main/tasks/task-pool.ts 对齐（核心生命周期）。
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::events;
use crate::features::browser_cdp;
use crate::state::AppState;
use crate::tsp::session::LaunchSpec;

use super::registry::{path_key, Project, TaskRecord, TaskRegistry};
use super::runner::{RunnerHost, TspRunner};

pub struct TaskPool {
    app: AppHandle,
    registry: Arc<Mutex<TaskRegistry>>,
    runners: Mutex<HashMap<String, Arc<TspRunner>>>,
    foreground: Arc<Mutex<Option<String>>>,
    shutting_down: Arc<AtomicBool>,
    omp: Arc<RwLock<Value>>,
    tsp_mirrors: Arc<Mutex<HashSet<String>>>,
}

struct PoolHost {
    app: AppHandle,
    registry: Arc<Mutex<TaskRegistry>>,
    foreground: Arc<Mutex<Option<String>>>,
    shutting_down: Arc<AtomicBool>,
    omp: Arc<RwLock<Value>>,
    tsp_mirrors: Arc<Mutex<HashSet<String>>>,
}

impl RunnerHost for PoolHost {
    fn persist(&self, id: &str, patch: Value) -> Result<TaskRecord, String> {
        let registry = self.registry.lock();
        registry.update_task(id, patch)
    }

    fn is_foreground(&self, id: &str) -> bool {
        self.foreground.lock().as_deref() == Some(id)
    }

    fn on_state(&self, state: Value) {
        events::emit(&self.app, "taskState", state);
    }

    fn on_batch(&self, batch: Value) {
        if batch.get("taskId").and_then(Value::as_str).is_some_and(|id| self.tsp_mirrors.lock().contains(id)) {
            events::emit(&self.app, "tspBatch", batch);
        }
    }

    fn on_btw(&self, payload: Value) {
        events::emit(&self.app, "btw", payload);
    }

    fn on_notice(&self, notice: Value) {
        events::emit(&self.app, "taskNotice", notice);
    }

    fn on_composer_prefill(&self, draft: Value) {
        events::emit(&self.app, "composerPrefill", draft);
    }

    fn model_catalog(&self) -> Vec<Value> {
        let Some(state) = self.app.try_state::<AppState>() else {
            return Vec::new();
        };
        crate::features::omp_config::fetch_models::handle_list(&state, false)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
    }

    fn default_model(&self) -> Option<Value> {
        let state = self.app.try_state::<AppState>()?;
        crate::commands::app::get_default_model(&state).ok().filter(|model| !model.is_null())
    }

    fn build_launch(&self, record: &TaskRecord, project: &Project) -> Result<LaunchSpec, String> {
        let status = self.omp.read().clone();
        if status.get("state").and_then(Value::as_str) != Some("ready") {
            let state = status.get("state").and_then(Value::as_str).unwrap_or("missing");
            return Err(match state {
                "missing" => "omp was not found on PATH".to_string(),
                "unusable" => "the omp on PATH is a script launcher, which omp-studio cannot start".to_string(),
                "error" => status
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("omp is not available")
                    .to_string(),
                other => format!("omp is not ready ({other})"),
            });
        }
        let path = status
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "omp is not ready".to_string())?;
        let mut args = Vec::new();
        if let Some(file) = &record.session_file {
            args.push(format!("--resume={file}"));
        } else if let Some(file) = &record.fork_from {
            args.push(format!("--fork={file}"));
        }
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
        let mut env: HashMap<String, String> = std::env::vars().collect();
        #[cfg(windows)]
        if let Ok(endpoint) = browser_cdp::endpoint(&self.app, &record.id) {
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
        if let Some(state) = self.app.try_state::<AppState>() {
            if let Some(proxy) = state.settings.get().proxy {
                for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"] {
                    env.insert(key.into(), proxy.clone());
                }
            }
        }
        env.insert("TERM_PROGRAM".into(), "tern".into());
        env.insert("TERM_PROGRAM_VERSION".into(), env!("CARGO_PKG_VERSION").into());
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        // 自管的 omp 把 bin 放到 PATH 最前（和 Electron 版一致）。
        if status
            .get("source")
            .and_then(|source| source.get("kind"))
            .and_then(Value::as_str)
            == Some("studio_managed")
        {
            if let Some(parent) = std::path::Path::new(path).parent() {
                let key = env
                    .keys()
                    .find(|key| key.eq_ignore_ascii_case("PATH"))
                    .cloned()
                    .unwrap_or_else(|| "Path".into());
                let current = env.get(&key).cloned().unwrap_or_default();
                env.insert(key, format!("{};{current}", parent.to_string_lossy()));
            }
        }
        Ok(LaunchSpec {
            command: path.to_string(),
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

    fn staged_images_dir(&self, task_id: &str) -> Option<std::path::PathBuf> {
        self.app
            .try_state::<AppState>()
            .map(|state| state.paths.user_data.join("staged-images").join(task_id))
    }

    fn workflow_runs(&self, cwd: &str, session_file: Option<&str>) -> Vec<Value> {
        let Some(state) = self.app.try_state::<AppState>() else {
            return Vec::new();
        };
        crate::features::workflows::runs_for(cwd, session_file, &state.paths.home, &state.paths.omp_agent_dir)
    }

    fn session_in_use(&self, session_file: &str) -> Result<bool, String> {
        let Some(state) = self.app.try_state::<AppState>() else {
            return Ok(false);
        };
        let header =
            crate::features::history::session_header::read_session_header(std::path::Path::new(session_file))?;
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
            .is_some_and(|held| held.iter().any(|id| id.as_str() == Some(header.id.as_str()))))
    }

    fn appearance(&self) -> (bool, bool) {
        let state = self.app.state::<AppState>();
        let settings = state.settings.get();
        let dark = match settings.theme.as_str() {
            "system" => self
                .app
                .get_webview_window("main")
                .and_then(|window| window.theme().ok())
                .map(|theme| theme == tauri::Theme::Dark)
                .unwrap_or(false),
            theme => !matches!(theme, "light" | "whale-light" | "sakura" | "catppuccin-latte" | "celadon" | "ink"),
        };
        (dark, settings.reduce_motion)
    }
}

impl TaskPool {
    pub fn new(app: AppHandle, omp: Arc<RwLock<Value>>, shutting_down: Arc<AtomicBool>) -> Arc<Self> {
        let paths = {
            let state = app.state::<AppState>();
            state.paths.clone()
        };
        let registry = match TaskRegistry::load(paths.tasks_file()) {
            Ok(registry) => registry,
            Err(error) => {
                log::error!("loading tasks.json failed: {error}");
                TaskRegistry::load(std::env::temp_dir().join("omp-studio-tauri-tasks.json"))
                    .expect("temporary registry")
            }
        };
        let registry = Arc::new(Mutex::new(registry));
        let foreground = Arc::new(Mutex::new(None));
        let pool = Arc::new(Self {
            app: app.clone(),
            registry: Arc::clone(&registry),
            runners: Mutex::new(HashMap::new()),
            foreground: Arc::clone(&foreground),
            shutting_down: Arc::clone(&shutting_down),
            omp: Arc::clone(&omp),
            tsp_mirrors: Arc::new(Mutex::new(HashSet::new())),
        });
        pool
    }

    fn host(&self) -> Arc<dyn RunnerHost> {
        Arc::new(PoolHost {
            app: self.app.clone(),
            tsp_mirrors: Arc::clone(&self.tsp_mirrors),
            registry: Arc::clone(&self.registry),
            foreground: Arc::clone(&self.foreground),
            shutting_down: Arc::clone(&self.shutting_down),
            omp: Arc::clone(&self.omp),
        })
    }

    /// 载入 tasks.json 后为未归档的任务建（还没有进程的）运行时。
    pub fn init(self: &Arc<Self>) {
        let records = self.registry.lock().list_tasks();
        let host = self.host();
        let mut runners = self.runners.lock();
        for record in records {
            if record.archived {
                continue;
            }
            let Some(project) = self.registry.lock().find_project(&record.project_id) else {
                log::error!("task {} refers to unknown project {}", record.id, record.project_id);
                continue;
            };
            let runner = TspRunner::new(record, project, Arc::clone(&host));
            runners.insert(runner.id.clone(), Arc::clone(&runner));
            let state = runner.state_json();
            drop(runners);
            events::emit(&self.app, "taskState", state);
            runners = self.runners.lock();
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
            self.registry.lock().set_project_hidden(&project.id, false)?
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
        fields.insert("model".into(), input.get("model").cloned().unwrap_or(Value::Null));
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
        let (Some(worktree_path), Some(branch)) = (record.worktree_path.clone(), record.worktree_branch.clone()) else {
            return Err("the task has no worktree".into());
        };
        let key = path_key(&worktree_path);
        let shared = self
            .registry
            .lock()
            .list_tasks()
            .into_iter()
            .any(|task| task.id != id && task.worktree_path.as_deref().is_some_and(|path| path_key(path) == key));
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
        let result = crate::features::git::worktree::cleanup_orphan_worktrees(&repo_root, &referenced)?;
        Ok(serde_json::to_value(result).map_err(|error| error.to_string())?)
    }

    /// 对账：会话文件确实没了、没归档、没 worktree、不是前台、没有进程的任务，去掉记录并通知界面。
    pub fn prune_missing_sessions(&self) -> Vec<String> {
        let candidates: Vec<String> = self
            .registry
            .lock()
            .list_tasks()
            .into_iter()
            .filter(|task| {
                !task.archived
                    && task.session_file.is_some()
                    && task.worktree_path.is_none()
                    && self.foreground.lock().as_deref() != Some(task.id.as_str())
                    && self
                        .runners
                        .lock()
                        .get(&task.id)
                        .is_none_or(|runner| !runner.has_process() && runner.status() != "starting")
            })
            .filter_map(|task| task.session_file.clone().map(|file| (task.id, file)))
            .filter(|(_, file)| session_file_missing(file))
            .map(|(id, _)| id)
            .collect();
        if candidates.is_empty() {
            return Vec::new();
        }
        std::thread::sleep(std::time::Duration::from_millis(800));
        let mut removed = Vec::new();
        for id in candidates {
            let still_missing = self
                .registry
                .lock()
                .find_task(&id)
                .and_then(|task| task.session_file.clone())
                .is_some_and(|file| session_file_missing(&file));
            if !still_missing {
                continue;
            }
            crate::features::terminal::close_task_terminal(&id);
            if let Some(runner) = self.runners.lock().remove(&id) {
                runner.dispose();
            }
            if self.registry.lock().remove_task(&id).is_ok() {
                self.tsp_mirrors.lock().remove(&id);
                if self.foreground.lock().as_deref() == Some(id.as_str()) {
                    *self.foreground.lock() = None;
                }
                events::emit(&self.app, "taskRemoved", json!(id));
                removed.push(id);
            }
        }
        removed
    }

    pub fn open_task(&self, id: &str) -> Result<(), String> {
        let runner = self.runner(id)?;
        *self.foreground.lock() = Some(id.to_string());
        runner.mark_read();
        let status = runner.status();
        if status == "stopped" || status == "starting" || status == "error" {
            runner.start()?;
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

    pub fn ask_btw(&self, id: &str, question: &str, record_id: Option<&str>) -> Result<String, String> {
        self.runner(id)?.ask_btw(question, record_id)
    }

    pub fn cancel_btw(&self, id: &str, record_id: Option<&str>) -> Result<bool, String> {
        self.runner(id)?.cancel_btw(record_id)
    }

    pub fn get_btw(&self, id: &str) -> Result<Value, String> {
        let runner = self.runner(id)?;
        let mut records = runner.btw_records();
        if let Some(file) = runner.record().session_file {
            let disk = crate::tsp::btw_history::read_history(&file);
            for record in disk {
                let record_id = record.get("id").and_then(Value::as_str).unwrap_or_default();
                if records.iter().any(|existing| existing.get("id").and_then(Value::as_str) == Some(record_id)) {
                    continue;
                }
                let question = record.get("question").and_then(Value::as_str).unwrap_or_default();
                if records.iter().any(|existing| {
                    existing
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.starts_with("live:"))
                        && existing.get("question").and_then(Value::as_str) == Some(question)
                }) {
                    continue;
                }
                records.push(record);
            }
            records.sort_by_key(|record| std::cmp::Reverse(record.get("createdAt").and_then(Value::as_i64).unwrap_or(0)));
            records.truncate(50);
        }
        Ok(json!(records))
    }

    pub fn send_prompt(&self, id: &str, text: &str) -> Result<(), String> {
        self.send_prompt_with(id, text, "steer")
    }

    pub fn send_prompt_with(&self, id: &str, text: &str, when_busy: &str) -> Result<(), String> {
        let runner = self.runner(id)?;
        let working = runner
            .state_json()
            .get("working")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let wire = if when_busy == "followUp" && working {
            crate::tasks::runner::follow_up_text(text)
        } else {
            text.to_string()
        };
        runner.send_prompt(wire)
    }

    pub fn stop_task(&self, id: &str) -> Result<Value, String> {
        Ok(self.runner(id)?.stop())
    }

    fn cleanup_staged_images(&self, id: &str) {
        if let Some(state) = self.app.try_state::<AppState>() {
            let _ = std::fs::remove_dir_all(state.paths.user_data.join("staged-images").join(id));
        }
    }

    fn cleanup_browser_overlay(&self, id: &str) {
        if let Some(state) = self.app.try_state::<AppState>() {
            let _ = std::fs::remove_file(state.paths.user_data.join("browser-overlays").join(format!("{id}.yml")));
        }
    }

    pub fn close_task(&self, id: &str) -> Result<(), String> {
        self.runner(id)?.close();
        self.cleanup_browser_overlay(id);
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
        crate::features::terminal::close_task_terminal(id);
        runner.dispose();
        self.cleanup_staged_images(id);
        runner.set_archived(true)?;
        crate::features::browser::close_task(id);
        self.cleanup_browser_overlay(id);
        self.runners.lock().remove(id);
        self.tsp_mirrors.lock().remove(id);
        if self.foreground.lock().as_deref() == Some(id) {
            *self.foreground.lock() = None;
        }
        events::emit(&self.app, "taskRemoved", json!(id));
        Ok(())
    }

    pub fn delete_task(&self, id: &str) -> Result<(), String> {
        let runner = self.runner(id)?;
        crate::features::terminal::close_task_terminal(id);
        let record = runner.record();
        if let Some(file) = record.session_file.as_deref() {
            if std::path::Path::new(file).exists() {
                runner.start()?;
                runner.delete_session(file)?;
            }
        }
        runner.dispose();
        self.cleanup_staged_images(id);
        crate::features::browser::close_task(id);
        self.cleanup_browser_overlay(id);
        self.runners.lock().remove(id);
        self.tsp_mirrors.lock().remove(id);
        self.registry.lock().remove_task(id)?;
        if self.foreground.lock().as_deref() == Some(id) {
            *self.foreground.lock() = None;
        }
        events::emit(&self.app, "taskRemoved", json!(id));
        Ok(())
    }

    pub fn get_tsp_snapshot(&self, id: &str) -> Result<Value, String> {
        self.tsp_mirrors.lock().insert(id.to_string());
        Ok(self.runner(id)?.tsp_snapshot())
    }

    pub fn release_tsp_document(&self, id: &str) {
        self.tsp_mirrors.lock().remove(id);
    }

    pub fn get_tsp_seq(&self, id: &str) -> Result<Value, String> {
        Ok(json!(self.runner(id)?.tsp_seq()))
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

    pub fn compact_task(&self, id: &str) -> Result<(), String> {
        self.runner(id)?.compact()
    }

    pub fn submit_queued_messages(&self, id: &str) -> Result<(), String> {
        self.runner(id)?.submit_queued_messages()
    }

    pub fn run_task_command(&self, id: &str, cmd: &Value) -> Result<Value, String> {
        let text = self.runner(id)?.run_task_command(cmd)?;
        Ok(json!({ "text": text }))
    }

    pub fn list_task_models(&self, id: &str) -> Result<Value, String> {
        Ok(Value::Array(self.runner(id)?.list_models()))
    }

    pub fn task_goal(&self, id: &str, op: &Value, objective: &Value) -> Result<Value, String> {
        let op = op
            .as_str()
            .ok_or_else(|| "op must be a string".to_string())?;
        let objective = match objective {
            Value::Null => None,
            Value::String(text) if text.chars().count() <= 4000 => Some(text.as_str()),
            _ => return Err("objective must be a string or null".into()),
        };
        self.runner(id)?.goal(op, objective)
    }

    pub fn read_tsp_context(&self, id: &str) -> Result<Value, String> {
        Ok(self.runner(id)?.read_context()?.unwrap_or(Value::Null))
    }

    pub fn read_tsp_context_detail(&self, id: &str) -> Result<Value, String> {
        Ok(self.runner(id)?.read_context_detail()?.unwrap_or(Value::Null))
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
        Ok(self.runner(id)?.cwd())
    }

    pub fn task_title(&self, id: &str) -> Result<String, String> {
        Ok(self.runner(id)?.record().title)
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
        let runners: Vec<Arc<TspRunner>> = self.runners.lock().values().cloned().collect();
        for runner in runners {
            runner.dispose();
        }
    }

    pub fn session_file_of(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.runner(id)?.record().session_file)
    }
}

pub fn emit_task_removed(app: &AppHandle, id: &str) {
    let _ = app.emit("studio:event:taskRemoved", id);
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

impl TaskPool {
    /// 从一条历史会话恢复任务（侧栏历史点开）：已有任务就复用（归档的恢复成未归档），没有就新建并 `--resume`。
    pub fn resume_session(
        &self,
        session_file: &str,
        cwd: &str,
        title: Option<&str>,
        modified_at: i64,
    ) -> Result<Value, String> {
        let project = self.ensure_project(cwd)?;
        if let Some(existing) = self.registry.lock().find_task_by_session_file(session_file) {
            if let Some(runner) = self.runners.lock().get(&existing.id).cloned() {
                return Ok(runner.state_json());
            }
            let record = self.registry.lock().update_task(
                &existing.id,
                json!({ "archived": false, "projectId": project.id }),
            )?;
            let runner = TspRunner::new(record, project, self.host());
            self.runners
                .lock()
                .insert(runner.id.clone(), Arc::clone(&runner));
            let state = runner.state_json();
            events::emit(&self.app, "taskState", state.clone());
            let start = Arc::clone(&runner);
            std::thread::spawn(move || {
                if let Err(error) = start.start() {
                    log::warn!("task {} failed to start: {error}", start.id);
                }
            });
            return Ok(state);
        }
        std::fs::metadata(cwd).map_err(|error| format!("project directory is missing: {error}"))?;
        let mut fields = Map::new();
        fields.insert("projectId".into(), json!(project.id));
        fields.insert("sessionFile".into(), json!(session_file));
        fields.insert("title".into(), json!(title.unwrap_or("")));
        fields.insert("model".into(), Value::Null);
        fields.insert("thinkingLevel".into(), Value::Null);
        fields.insert("updatedAt".into(), json!(modified_at));
        let record = self.registry.lock().add_task(fields)?;
        let runner = TspRunner::new(record, project, self.host());
        self.runners
            .lock()
            .insert(runner.id.clone(), Arc::clone(&runner));
        let state = runner.state_json();
        events::emit(&self.app, "taskState", state.clone());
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
        if let Some(existing) = self.registry.lock().find_task_by_session_file(session_file) {
            if self.runners.lock().contains_key(&existing.id) {
                return self.archive_task(&existing.id);
            }
            if !existing.archived {
                self.registry.lock().update_task(&existing.id, json!({ "archived": true }))?;
            }
            return Ok(());
        }
        let project = self.ensure_project(cwd)?;
        let mut fields = Map::new();
        fields.insert("projectId".into(), json!(project.id));
        fields.insert("sessionFile".into(), json!(session_file));
        fields.insert("title".into(), json!(title.unwrap_or("")));
        fields.insert("model".into(), Value::Null);
        fields.insert("thinkingLevel".into(), Value::Null);
        fields.insert("updatedAt".into(), json!(modified_at));
        let record = self.registry.lock().add_task(fields)?;
        self.registry.lock().update_task(&record.id, json!({ "archived": true }))?;
        Ok(())
    }
}

// ---------- 会话树：分叉和就地回溯 ----------

impl TaskPool {
    /// 从任务会话的一条用户消息分叉出新任务（omp --fork），再在新进程里把叶子移过去。
    pub fn fork_task(&self, id: &str, entry_id: Option<&str>, mode: &str) -> Result<(Value, String), String> {
        let source = self.runner(id)?;
        let record = source.record();
        if source.status() != "idle" {
            return Err("the session is busy; wait for the current turn to finish".into());
        }
        let file = record
            .session_file
            .clone()
            .ok_or_else(|| "this task has no session file yet".to_string())?;
        let entries = crate::features::history::session_tree::read_session_entries(std::path::Path::new(&file))?;
        let leaf = crate::features::history::session_tree::file_leaf_id(&entries, None)
            .ok_or_else(|| "this session has no messages yet".to_string())?;
        let point = crate::features::history::session_tree::prepare_fork(&entries, entry_id, mode, &leaf)?;
        let project = self
            .registry
            .lock()
            .find_project(&record.project_id)
            .ok_or_else(|| "unknown project".to_string())?;
        let mut fields = Map::new();
        fields.insert("projectId".into(), json!(record.project_id));
        fields.insert("sessionFile".into(), Value::Null);
        fields.insert("forkFrom".into(), json!(file));
        fields.insert("title".into(), json!(record.title));
        fields.insert("model".into(), json!(record.model));
        fields.insert("thinkingLevel".into(), json!(record.thinking_level));
        fields.insert("worktreePath".into(), json!(record.worktree_path));
        fields.insert("worktreeBranch".into(), json!(record.worktree_branch));
        fields.insert("worktreeBase".into(), json!(record.worktree_base));
        fields.insert("cwd".into(), json!(record.cwd));
        let forked = self.registry.lock().add_task(fields)?;
        let runner = TspRunner::new(forked, project, self.host());
        self.runners
            .lock()
            .insert(runner.id.clone(), Arc::clone(&runner));
        runner.start()?;
        if point.target != leaf {
            runner.rewind_to(&point.target, false)?;
        }
        Ok((runner.state_json(), point.text))
    }

    /// 在同一个会话文件里把叶子移到一条消息（branchTask）；返回那条用户消息的文字。
    pub fn branch_task(&self, id: &str, entry_id: &str, include: bool, summarize: bool) -> Result<(String, bool), String> {
        let runner = self.runner(id)?;
        let file = runner
            .record()
            .session_file
            .ok_or_else(|| "this task has no session file yet".to_string())?;
        let entries = crate::features::history::session_tree::read_session_entries(std::path::Path::new(&file))?;
        let (target, text) =
            crate::features::history::session_tree::entry_target(&entries, entry_id, include)?;
        runner.rewind_to(&target, summarize)?;
        Ok((text, summarize))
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
