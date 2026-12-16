// 任务和项目的持久化：userData/tasks.json（应用自己的元数据，不写 ~/.omp；重命名、归档也存这里）。
// 先写临时文件再改名；写盘串行化，避免两次保存交错。和 Electron 版 src/main/tasks/task-registry.ts 对齐。
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Number, Value};

use crate::settings::write_json_atomic;

/// JavaScript 的毫秒时间戳没有整数类型：tasks.json 里的 `updatedAt` 可能是
/// `1796975885294.2617` 这样的浮点数。Electron 的 JSON.parse 接受它，Rust 的
/// `i64` 反序列化会拒绝；这里接受整数或有限浮点，按最近的毫秒归一化。
fn deserialize_timestamp<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    let number = Number::deserialize(deserializer)?;
    number
        .as_i64()
        .or_else(|| {
            let value = number.as_f64()?.round();
            (value.is_finite() && value >= i64::MIN as f64 && value <= i64::MAX as f64)
                .then_some(value as i64)
        })
        .ok_or_else(|| serde::de::Error::custom("expected milliseconds as a number"))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelKey {
    pub provider: String,
    pub model_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub hidden: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub id: String,
    pub project_id: String,
    pub session_file: Option<String>,
    pub title: String,
    #[serde(deserialize_with = "deserialize_timestamp")]
    pub created_at: i64,
    #[serde(deserialize_with = "deserialize_timestamp")]
    pub updated_at: i64,
    pub archived: bool,
    pub model: Option<ModelKey>,
    pub thinking_level: Option<String>,
    /// 本会话的自动压缩阈值覆盖：null / 缺省 = 跟随全局；0 = 不压缩；5..=100（5 的倍数）= 自定义百分比。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_threshold: Option<i64>,
    // 老版本写的记录没有 worktree 三件套：缺字段当 null（Electron 版 task-registry.ts 的 load 同样补 null）。
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub worktree_branch: Option<String>,
    #[serde(default)]
    pub worktree_base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fork_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_session_files: Option<Vec<String>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl TaskRecord {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TasksFile {
    version: u32,
    projects: Vec<Project>,
    tasks: Vec<TaskRecord>,
}

impl TasksFile {
    fn empty() -> Self {
        Self {
            version: 1,
            projects: Vec::new(),
            tasks: Vec::new(),
        }
    }
}

/// 会话文件已经挂在另一个任务上：一个会话文件最多对应一个任务。
#[derive(Debug)]
pub struct SessionFileTakenError {
    pub session_file: String,
    pub owner: String,
}

/// `update_task` 的失败：会话文件被别的任务占着（调用方要让旧记录原样保留）或普通写盘错误。
#[derive(Debug)]
pub enum TaskPersistError {
    Taken(SessionFileTakenError),
    Message(String),
}

impl std::fmt::Display for TaskPersistError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TaskPersistError::Taken(error) => write!(
                formatter,
                "session file {} already belongs to task {}",
                error.session_file, error.owner
            ),
            TaskPersistError::Message(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for TaskPersistError {}

impl From<TaskPersistError> for String {
    fn from(error: TaskPersistError) -> Self {
        error.to_string()
    }
}

impl From<String> for TaskPersistError {
    fn from(message: String) -> Self {
        TaskPersistError::Message(message)
    }
}

pub struct TaskRegistry {
    file: PathBuf,
    data: Mutex<TasksFile>,
    saving: Mutex<()>,
    /// 载入失败的原因：有值时任何写盘都返回它，绝不把空表覆盖到用户的 tasks.json 上。
    fatal: Option<String>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

/// Windows 路径不区分大小写；比较用的键。
/// 和 Electron 版 task-registry.ts 的 pathKey 一致：词法 `path.resolve`（不碰磁盘、不加 `\\?\`）+ Windows 小写。
/// 不能 canonicalize：会话文件被删掉后 canonicalize 会失败，键就和记录里的对不上了。
pub fn path_key(path: &str) -> String {
    let resolved = crate::features::workflows::lexical_resolve(path)
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) {
        resolved.to_lowercase()
    } else {
        resolved
    }
}

impl TaskRegistry {
    /// 读 tasks.json：文件不存在 = 第一次用；损坏、版本不支持、I/O 失败都返回错误，让问题被看见——
    /// 当作空表继续会把用户的任务列表覆盖掉（Electron 版 task-registry.ts 的 load 同样抛错）。
    pub fn load(file: PathBuf) -> Result<Self, String> {
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::ready(file, TasksFile::empty()));
            }
            Err(error) => return Err(format!("读取 {} 失败: {error}", file.display())),
        };
        let raw: Value = serde_json::from_str(&text)
            .map_err(|error| format!("{}: 不是合法 JSON: {error}", file.display()))?;
        if raw.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(format!("{}: unsupported tasks.json format", file.display()));
        }
        let projects = raw
            .get("projects")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{}: projects 不是数组", file.display()))?;
        let tasks = raw
            .get("tasks")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{}: tasks 不是数组", file.display()))?;
        let projects = projects
            .iter()
            .enumerate()
            .map(|(index, value)| {
                serde_json::from_value::<Project>(value.clone())
                    .map_err(|error| format!("{}: projects[{index}] 无效: {error}", file.display()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let tasks = tasks
            .iter()
            .enumerate()
            .map(|(index, value)| {
                sanitize_task(index, value).map_err(|error| format!("{}: {error}", file.display()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::ready(
            file,
            TasksFile {
                version: 1,
                projects,
                tasks,
            },
        ))
    }

    /// 读不出来的任务表：原文件不动，读操作当空表，任何写操作都返回这条错。
    pub fn broken(file: PathBuf, error: String) -> Self {
        Self {
            file,
            data: Mutex::new(TasksFile::empty()),
            saving: Mutex::new(()),
            fatal: Some(error),
        }
    }

    fn ready(file: PathBuf, data: TasksFile) -> Self {
        Self {
            file,
            data: Mutex::new(data),
            saving: Mutex::new(()),
            fatal: None,
        }
    }

    pub fn save(&self) -> Result<(), String> {
        if let Some(error) = &self.fatal {
            return Err(error.clone());
        }
        let _guard = self.saving.lock();
        let snapshot = {
            let data = self.data.lock();
            serde_json::to_value(&*data).map_err(|error| error.to_string())?
        };
        write_json_atomic(&self.file, &snapshot).map_err(|error| error.to_string())
    }

    pub fn list_projects(&self) -> Vec<Project> {
        self.data.lock().projects.clone()
    }

    pub fn find_project(&self, id: &str) -> Option<Project> {
        self.data
            .lock()
            .projects
            .iter()
            .find(|project| project.id == id)
            .cloned()
    }

    pub fn find_project_by_path(&self, dir: &str) -> Option<Project> {
        let key = path_key(dir);
        self.data
            .lock()
            .projects
            .iter()
            .find(|project| path_key(&project.path) == key)
            .cloned()
    }

    /// 已有同路径项目就返回它；它被移出列表（hidden）的话重新显示。
    /// 查找和插入在同一把数据锁里做完：并发调用（拖放、打开历史会话）不会写进重复项目。
    pub fn add_project(&self, dir: &str) -> Result<Project, String> {
        let key = path_key(dir);
        let (project, changed) = {
            let mut data = self.data.lock();
            if let Some(index) = data
                .projects
                .iter()
                .position(|project| path_key(&project.path) == key)
            {
                if data.projects[index].hidden {
                    data.projects[index].hidden = false;
                    (data.projects[index].clone(), true)
                } else {
                    (data.projects[index].clone(), false)
                }
            } else {
                // Node 的 path.resolve：词法解析，不加 Windows 的 `\\?\` 前缀（tasks.json 和 Electron 版共用）。
                let resolved = crate::features::workflows::lexical_resolve(dir)
                    .to_string_lossy()
                    .into_owned();
                let name = Path::new(&resolved)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&resolved)
                    .to_string();
                let project = Project {
                    id: uuid::Uuid::new_v4().to_string(),
                    path: resolved,
                    name,
                    hidden: false,
                    extra: Map::new(),
                };
                data.projects.push(project.clone());
                (project, true)
            }
        };
        if changed {
            self.save()?;
        }
        Ok(project)
    }

    pub fn set_project_hidden(&self, id: &str, hidden: bool) -> Result<Project, String> {
        let mut data = self.data.lock();
        let Some(project) = data.projects.iter_mut().find(|project| project.id == id) else {
            return Err(format!("unknown project {id}"));
        };
        project.hidden = hidden;
        let next = project.clone();
        drop(data);
        self.save()?;
        Ok(next)
    }

    pub fn list_tasks(&self) -> Vec<TaskRecord> {
        self.data.lock().tasks.clone()
    }

    pub fn find_task(&self, id: &str) -> Option<TaskRecord> {
        self.data
            .lock()
            .tasks
            .iter()
            .find(|task| task.id == id)
            .cloned()
    }

    pub fn find_task_by_session_file(&self, session_file: &str) -> Option<TaskRecord> {
        let key = path_key(session_file);
        self.data
            .lock()
            .tasks
            .iter()
            .find(|task| {
                task.session_file
                    .as_deref()
                    .is_some_and(|file| path_key(file) == key)
            })
            .cloned()
    }

    fn assert_session_file_free(
        &self,
        session_file: Option<&str>,
        owner: Option<&str>,
    ) -> Result<(), SessionFileTakenError> {
        let Some(session_file) = session_file else {
            return Ok(());
        };
        let key = path_key(session_file);
        let data = self.data.lock();
        if let Some(task) = data.tasks.iter().find(|task| {
            Some(task.id.as_str()) != owner
                && task
                    .session_file
                    .as_deref()
                    .is_some_and(|file| path_key(file) == key)
        }) {
            return Err(SessionFileTakenError {
                session_file: session_file.to_string(),
                owner: task.id.clone(),
            });
        }
        Ok(())
    }

    /// 新增一条任务记录；`fields` 是 TaskRecord 的 JSON 形状（不含 id / createdAt / updatedAt / archived / worktree*）。
    pub fn add_task(&self, mut fields: Map<String, Value>) -> Result<TaskRecord, String> {
        let session_file = fields
            .get("sessionFile")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.assert_session_file_free(session_file.as_deref(), None)
            .map_err(|error| {
                format!(
                    "session file {} already belongs to task {}",
                    error.session_file, error.owner
                )
            })?;
        let now = now_ms();
        fields.insert("id".into(), json!(uuid::Uuid::new_v4().to_string()));
        fields.insert("createdAt".into(), json!(now));
        fields.insert(
            "updatedAt".into(),
            json!(fields
                .get("updatedAt")
                .and_then(Value::as_i64)
                .unwrap_or(now)),
        );
        fields.insert("archived".into(), json!(false));
        fields.insert(
            "worktreePath".into(),
            fields.get("worktreePath").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "worktreeBranch".into(),
            fields.get("worktreeBranch").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "worktreeBase".into(),
            fields.get("worktreeBase").cloned().unwrap_or(Value::Null),
        );
        let record: TaskRecord =
            serde_json::from_value(Value::Object(fields)).map_err(|error| error.to_string())?;
        {
            let mut data = self.data.lock();
            data.tasks.push(record.clone());
        }
        self.save()?;
        Ok(record)
    }

    /// 更新字段并写盘；不改 updatedAt（要改就在 patch 里显式给）。sessionFile 已挂在别的任务上时报错。
    pub fn update_task(&self, id: &str, patch: Value) -> Result<TaskRecord, String> {
        self.update_task_typed(id, patch).map_err(String::from)
    }

    /// 同 `update_task`，但把“会话文件属于别的任务”保留成类型，任务运行时据此保留旧记录、不再重试。
    pub fn update_task_typed(
        &self,
        id: &str,
        patch: Value,
    ) -> Result<TaskRecord, TaskPersistError> {
        let patch = patch.as_object().cloned().unwrap_or_default();
        let session_file = patch
            .get("sessionFile")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.assert_session_file_free(session_file.as_deref(), Some(id))
            .map_err(TaskPersistError::Taken)?;
        let mut data = self.data.lock();
        let Some(index) = data.tasks.iter().position(|task| task.id == id) else {
            return Err(TaskPersistError::Message(format!("unknown task {id}")));
        };
        let mut current = data.tasks[index].to_value();
        let Some(record) = current.as_object_mut() else {
            return Err(TaskPersistError::Message(
                "task record is not an object".into(),
            ));
        };
        for (key, value) in patch {
            record.insert(key, value);
        }
        let next: TaskRecord = serde_json::from_value(current)
            .map_err(|error| TaskPersistError::Message(error.to_string()))?;
        data.tasks[index] = next.clone();
        drop(data);
        self.save().map_err(TaskPersistError::Message)?;
        Ok(next)
    }

    pub fn remove_task(&self, id: &str) -> Result<(), String> {
        {
            let mut data = self.data.lock();
            if !data.tasks.iter().any(|task| task.id == id) {
                return Ok(());
            }
            data.tasks.retain(|task| task.id != id);
        }
        self.save()
    }

    /// 会话文件 → 任务（任务表里所有挂着的，含归档）。
    pub fn session_links(&self) -> Vec<Value> {
        self.data
            .lock()
            .tasks
            .iter()
            .map(|task| {
                json!({
                    "id": task.id,
                    "title": task.title,
                    "projectId": task.project_id,
                    "sessionFile": task.session_file,
                    "archived": task.archived,
                    "leftSessionFiles": task.left_session_files.clone().unwrap_or_default(),
                })
            })
            .collect()
    }

    /// 把某个旧会话文件从所有任务的 `leftSessionFiles` 里拿掉（恢复为历史会话或删除旧版本之后）。
    /// 返回是否真的改过；路径比较用 `path_key`（大小写、斜杠方向不敏感）。
    pub fn forget_left_session_file(&self, file: &str) -> Result<bool, String> {
        let key = path_key(file);
        let mut data = self.data.lock();
        let mut changed = false;
        for task in &mut data.tasks {
            let Some(left) = &task.left_session_files else {
                continue;
            };
            let next: Vec<String> = left
                .iter()
                .filter(|candidate| path_key(candidate) != key)
                .cloned()
                .collect();
            if next.len() == left.len() {
                continue;
            }
            task.left_session_files = if next.is_empty() { None } else { Some(next) };
            changed = true;
        }
        drop(data);
        if changed {
            self.save()?;
        }
        Ok(changed)
    }
}

fn sanitize_task(index: usize, value: &Value) -> Result<TaskRecord, String> {
    let Some(mut record) = value.as_object().cloned() else {
        return Err(format!("tasks[{index}] 不是对象"));
    };
    // rpc 引擎、"保持运行"删除之前写的字段：丢掉，不写回。
    record.remove("engine");
    record.remove("keepAlive");
    if let Some(value) = record.get("autoCompactThreshold") {
        if value.is_null() {
            record.remove("autoCompactThreshold");
        } else if let Err(error) = crate::tasks::auto_compact::parse_threshold(value) {
            return Err(format!("tasks[{index}] 无效: {error}"));
        }
    }
    if let Some(left) = record.get("leftSessionFiles") {
        let files: Vec<String> = left
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .filter(|file| !file.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if files.is_empty() {
            record.remove("leftSessionFiles");
        } else {
            record.insert("leftSessionFiles".into(), json!(files));
        }
    }
    serde_json::from_value(Value::Object(record))
        .map_err(|error| format!("tasks[{index}] 无效: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_registry() -> (TaskRegistry, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-registry-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tasks.json");
        (TaskRegistry::load(file.clone()).unwrap(), dir)
    }

    #[test]
    fn forget_left_session_file_removes_only_matching_entries() {
        let (registry, dir) = temp_registry();
        let project = registry.add_project(&dir.to_string_lossy()).unwrap();
        let task = registry
            .add_task(
                serde_json::json!({
                    "projectId": project.id,
                    "title": "task",
                })
                .as_object()
                .unwrap()
                .clone(),
            )
            .unwrap();
        registry
            .update_task(
                &task.id,
                json!({ "leftSessionFiles": ["C:\\sessions\\one.jsonl", "C:\\sessions\\two.jsonl"] }),
            )
            .unwrap();
        assert!(registry
            .forget_left_session_file("c:/sessions/ONE.jsonl")
            .unwrap());
        assert_eq!(
            registry
                .find_task(&task.id)
                .unwrap()
                .left_session_files
                .as_deref(),
            Some(["C:\\sessions\\two.jsonl".to_string()].as_slice())
        );
        assert!(!registry
            .forget_left_session_file("C:\\sessions\\absent.jsonl")
            .unwrap());
        assert!(registry
            .forget_left_session_file("C:/sessions/TWO.jsonl")
            .unwrap());
        assert!(registry
            .find_task(&task.id)
            .unwrap()
            .left_session_files
            .is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn projects_round_trip() {
        let (registry, dir) = temp_registry();
        let project = registry.add_project(&dir.to_string_lossy()).unwrap();
        assert!(!project.hidden);
        assert_eq!(registry.list_projects().len(), 1);
        let reloaded = TaskRegistry::load(dir.join("tasks.json")).unwrap();
        assert_eq!(reloaded.list_projects()[0].path, project.path);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn concurrent_add_project_creates_one_project() {
        use std::collections::HashSet;
        use std::sync::{Arc, Barrier};
        let (registry, dir) = temp_registry();
        let registry = Arc::new(registry);
        let barrier = Arc::new(Barrier::new(8));
        let path = dir.to_string_lossy().into_owned();
        let mut handles = Vec::new();
        for _ in 0..8 {
            let registry = Arc::clone(&registry);
            let barrier = Arc::clone(&barrier);
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                registry.add_project(&path).unwrap().id
            }));
        }
        let ids: Vec<String> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 1);
        assert_eq!(registry.list_projects().len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn project_paths_stay_lexical_on_windows() {
        let (registry, dir) = temp_registry();
        let project = registry.add_project(&dir.to_string_lossy()).unwrap();
        assert!(!project.path.starts_with(r"\\?\"));
        assert!(std::path::Path::new(&project.path).is_absolute());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn session_file_is_exclusive() {
        let (registry, dir) = temp_registry();
        let project = registry.add_project(&dir.to_string_lossy()).unwrap();
        let file = dir.join("session.jsonl").to_string_lossy().into_owned();
        let mut fields = Map::new();
        fields.insert("projectId".into(), json!(project.id));
        fields.insert("sessionFile".into(), json!(file));
        fields.insert("title".into(), json!("t"));
        fields.insert("model".into(), Value::Null);
        fields.insert("thinkingLevel".into(), Value::Null);
        let task = registry.add_task(fields.clone()).unwrap();
        let mut second = fields;
        second.insert("title".into(), json!("u"));
        assert!(registry.add_task(second).is_err());
        registry
            .update_task(&task.id, json!({ "title": "renamed" }))
            .unwrap();
        assert_eq!(registry.find_task(&task.id).unwrap().title, "renamed");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn corrupted_version_is_an_error() {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-registry-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tasks.json"), "{\"version\":9}").unwrap();
        assert!(TaskRegistry::load(dir.join("tasks.json")).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    fn seeded_dir() -> (PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-registry-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tasks.json");
        (dir, file)
    }

    #[test]
    fn first_use_starts_empty_and_creates_the_file_on_save() {
        let (dir, file) = seeded_dir();
        let registry = TaskRegistry::load(file.clone()).unwrap();
        assert!(registry.list_tasks().is_empty());
        assert!(registry.list_projects().is_empty());
        assert!(!file.exists());
        registry.add_project(&dir.to_string_lossy()).unwrap();
        assert!(file.exists());
        assert_eq!(
            TaskRegistry::load(file.clone())
                .unwrap()
                .list_projects()
                .len(),
            1
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn corrupt_json_is_reported_and_never_overwritten() {
        let (dir, file) = seeded_dir();
        std::fs::write(&file, "{\"version\":1,\"tasks\":[").unwrap();
        let error = TaskRegistry::load(file.clone()).err().expect("load error");
        assert!(error.contains("不是合法 JSON"), "{error}");
        let broken = TaskRegistry::broken(file.clone(), error);
        assert!(broken.list_tasks().is_empty());
        assert!(broken.save().is_err());
        assert!(broken.add_project(&dir.to_string_lossy()).is_err());
        assert!(broken.remove_task("unknown").is_ok());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{\"version\":1,\"tasks\":["
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn unsupported_version_and_missing_arrays_are_reported() {
        let (dir, file) = seeded_dir();
        std::fs::write(&file, "{\"version\":2,\"projects\":[],\"tasks\":[]}").unwrap();
        assert!(TaskRegistry::load(file.clone())
            .err()
            .expect("load error")
            .contains("unsupported tasks.json format"));
        std::fs::write(&file, "{\"version\":1}").unwrap();
        assert!(TaskRegistry::load(file.clone())
            .err()
            .expect("load error")
            .contains("projects 不是数组"));
        std::fs::write(&file, "{\"version\":1,\"projects\":[]}").unwrap();
        assert!(TaskRegistry::load(file.clone())
            .err()
            .expect("load error")
            .contains("tasks 不是数组"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn unreadable_file_is_reported() {
        let (dir, file) = seeded_dir();
        // 目录当文件读：Windows 上是 ERROR_ACCESS_DENIED / 其它 I/O 错误。
        std::fs::create_dir_all(&file).unwrap();
        let error = TaskRegistry::load(file).err().expect("load error");
        assert!(error.contains("读取"), "{error}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn old_records_get_optional_defaults_and_legacy_fields_drop() {
        let (dir, file) = seeded_dir();
        std::fs::write(
            &file,
            json!({
                "version": 1,
                "projects": [{ "id": "p", "path": dir.to_string_lossy(), "name": "p" }],
                "tasks": [{
                    "id": "t",
                    "projectId": "p",
                    "sessionFile": null,
                    "title": "t",
                    "createdAt": 1,
                    "updatedAt": 2,
                    "archived": false,
                    "model": null,
                    "thinkingLevel": null,
                    "engine": "rpc",
                    "keepAlive": true,
                    "leftSessionFiles": ["a.jsonl", 3, ""]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let registry = TaskRegistry::load(file.clone()).unwrap();
        let projects = registry.list_projects();
        assert!(!projects[0].hidden);
        let task = registry.find_task("t").unwrap();
        assert!(task.worktree_path.is_none());
        assert!(task.worktree_branch.is_none());
        assert!(task.worktree_base.is_none());
        assert!(task.auto_compact_threshold.is_none());
        assert_eq!(task.left_session_files, Some(vec!["a.jsonl".to_string()]));
        assert!(!task.extra.contains_key("engine"));
        assert!(!task.extra.contains_key("keepAlive"));
        registry.save().unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(!saved.contains("engine"), "{saved}");
        assert!(!saved.contains("keepAlive"), "{saved}");
        assert!(!saved.contains("autoCompactThreshold"), "{saved}");
        let reloaded = TaskRegistry::load(file.clone()).unwrap();
        assert_eq!(reloaded.find_task("t").unwrap().id, "t");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn path_key_is_lexical_and_case_folded() {
        let (dir, _) = seeded_dir();
        // 目录 / 文件不存在也照样能算出键：不能依赖 canonicalize（删掉的会话文件还要能对上记录）。
        let missing = dir.join("gone").join("session.jsonl");
        let key = path_key(&missing.to_string_lossy());
        assert!(!key.contains(r"\\?\"), "{key}");
        assert!(key.ends_with("session.jsonl"), "{key}");
        if cfg!(windows) {
            assert_eq!(key, path_key(&missing.to_string_lossy().to_uppercase()));
            // Unicode 大小写（JS 的 toLowerCase 也不是只折 ASCII）。
            assert_eq!(path_key("C:/tmp/Ä"), path_key("C:/tmp/ä"));
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn fractional_timestamps_are_accepted_and_normalized() {
        let (dir, file) = seeded_dir();
        std::fs::write(
            &file,
            json!({
                "version": 1,
                "projects": [],
                "tasks": [{
                    "id": "t",
                    "projectId": "p",
                    "sessionFile": null,
                    "title": "t",
                    "createdAt": 1_797_014_965_807i64,
                    "updatedAt": 1_796_975_885_294.2617f64,
                    "archived": false,
                    "model": null,
                    "thinkingLevel": null
                }]
            })
            .to_string(),
        )
        .unwrap();
        let registry = TaskRegistry::load(file.clone()).expect("float timestamp should load");
        let task = registry.find_task("t").unwrap();
        assert_eq!(task.updated_at, 1_796_975_885_294);
        registry.save().unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(!saved.contains("1796975885294.2617"), "{saved}");
        assert_eq!(
            TaskRegistry::load(file)
                .unwrap()
                .find_task("t")
                .unwrap()
                .updated_at,
            1_796_975_885_294
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn bad_record_is_reported_not_dropped() {
        let (dir, file) = seeded_dir();
        std::fs::write(
            &file,
            json!({
                "version": 1,
                "projects": [],
                "tasks": [{ "id": "t", "projectId": "p", "title": "t", "createdAt": 1, "updatedAt": 2, "archived": "yes" }]
            })
            .to_string(),
        )
        .unwrap();
        let error = TaskRegistry::load(file.clone()).err().expect("load error");
        assert!(error.contains("tasks[0] 无效"), "{error}");
        std::fs::remove_dir_all(dir).ok();
    }
}
