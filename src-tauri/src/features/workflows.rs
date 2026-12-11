// omp-dynamic-workflows 的面板入口、Web 控制台和触发设置。
// 只读插件的登记文件；设置与插件共用 ~/.omp/workflows/settings.json 和项目覆盖文件。
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tauri::AppHandle;

use crate::settings::write_json_atomic;
use crate::state::AppState;

const PLUGIN_NAME: &str = "omp-dynamic-workflows";
const DEFAULT_WORDS: [&str; 1] = ["workflow"];
const DEFAULT_SEMANTIC_THRESHOLD: f64 = 0.65;
const DEFAULT_HEURISTIC_MIN_CHARS: u64 = 24;
const MAX_WORDS: usize = 32;

pub fn dispatch(
    _app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        "workflowsAvailable" => workflows_available(state, args.first().unwrap_or(&Value::Null)),
        "getWorkflowWebConsole" => web_console(state, args.first().unwrap_or(&Value::Null)),
        "getWorkflowSettings" => get_settings(state, args.first().unwrap_or(&Value::Null)),
        "saveWorkflowSettings" => save_settings(
            state,
            args.first().unwrap_or(&Value::Null),
            args.get(1).unwrap_or(&Value::Null),
        ),
        _ => return None,
    };
    Some(result)
}

fn pool(state: &AppState) -> Result<&crate::tasks::pool::TaskPool, String> {
    state
        .pool
        .get()
        .map(|pool| pool.as_ref())
        .ok_or_else(|| "task pool is not ready".to_string())
}

fn task_id(value: &Value) -> Result<String, String> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 200)
        .map(ToString::to_string)
        .ok_or_else(|| "taskId must be a string".to_string())
}

fn task_cwd(state: &AppState, value: &Value) -> Result<String, String> {
    pool(state)?.task_cwd(&task_id(value)?)
}

/// 对齐 Node 的 `path.resolve`：词法解析、不碰磁盘（Windows 上 canonicalize 会加 `\\?\` 前缀，
/// 和插件按 `resolve(cwd)` 算出的目录名对不上）。
pub(crate) fn lexical_resolve(path: &str) -> PathBuf {
    let path = Path::new(path);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 工作流 run 目录的 key：目录名 slug + resolve(cwd) 的 sha256 前 12 位（和插件一致）。
pub fn project_key(cwd: &str) -> String {
    let path = lexical_resolve(cwd);
    let path_text = path.to_string_lossy().to_string();
    let base = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".into());
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in base.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch);
        } else {
            pending_dash = true;
        }
    }
    let slug = slug.trim_matches('-').chars().take(48).collect::<String>();
    let slug = if slug.is_empty() {
        "project".into()
    } else {
        slug
    };
    let hash = Sha256::digest(path_text.as_bytes());
    let hex = format!("{hash:x}");
    format!("{slug}-{}", &hex[..12])
}

fn config_dir() -> String {
    std::env::var("PI_CONFIG_DIR")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ".omp".into())
}

/// run 记录和 web console 文件所在的 agent 根：`~/.omp`、`~/.pi`，Pi 自定义 agent 目录优先
/// （默认的 `<home>/<config>/agent` 不是 workflow 的写入位置，不加）。
fn workflow_roots(state: &AppState, agent_dir: &Path) -> Vec<PathBuf> {
    agent_workflow_roots(&state.paths.home, agent_dir)
}

fn plugin_roots(state: &AppState, cwd: &str) -> [PathBuf; 2] {
    let config = config_dir();
    [state.paths.home.join(&config), Path::new(cwd).join(&config)]
}

fn normalized_name(value: &str) -> String {
    let unscoped = value.rsplit('/').next().unwrap_or(value);
    unscoped.split('@').next().unwrap_or("").to_lowercase()
}

fn enabled(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|record| record.get("enabled"))
        .map(|enabled| enabled != &Value::Bool(false))
        .unwrap_or(true)
}

fn mentions(value: &Value, wanted: &str, depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    match value {
        Value::Array(items) => items.iter().any(|item| mentions(item, wanted, depth + 1)),
        Value::Object(record) => {
            if record
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| normalized_name(name) == wanted && enabled(value))
            {
                return true;
            }
            for (key, child) in record {
                if normalized_name(key) == wanted && enabled(child) {
                    return true;
                }
                if mentions(child, wanted, depth + 1) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn registry_installs(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .map(|value| mentions(&value, PLUGIN_NAME, 0))
        .unwrap_or(false)
}

fn workflows_available(state: &AppState, task: &Value) -> Result<Value, String> {
    let cwd = task_cwd(state, task)?;
    for root in plugin_roots(state, &cwd) {
        for file in ["omp-plugins.lock.json", "installed_plugins.json"] {
            let path = root.join("plugins").join(file);
            if let Ok(text) = std::fs::read_to_string(&path) {
                if registry_installs(&text) {
                    return Ok(json!(true));
                }
            }
        }
    }
    Ok(json!(false))
}

fn session_id(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let first = text.lines().next()?;
    let value: Value = serde_json::from_str(first).ok()?;
    value
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(ToString::to_string)
}

/// web console 文件名里的会话 id：只留 `[A-Za-z0-9._-]`，最长 128，空时用 `session`（和插件一致）。
fn safe_session_file_name(session_id: &str) -> String {
    let mut name: String = session_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .take(128)
        .collect();
    if name.is_empty() {
        name.push_str("session");
    }
    name
}

#[cfg(windows)]
fn process_alive(pid: i64) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid <= 0 || pid > u32::MAX as i64 {
        return false;
    }
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32) } {
        Ok(handle) => {
            let _ = unsafe { CloseHandle(handle) };
            true
        }
        // ERROR_ACCESS_DENIED 也说明进程还在（Windows 上对某些进程只能问到这个）。
        Err(_) => std::io::Error::last_os_error().raw_os_error() == Some(5),
    }
}

#[cfg(not(windows))]
fn process_alive(pid: i64) -> bool {
    pid > 0 && Path::new(&format!("/proc/{pid}")).exists()
}

fn web_console(state: &AppState, task: &Value) -> Result<Value, String> {
    let id = task_id(task)?;
    let Some(file) = pool(state)?.session_file_of(&id)? else {
        return Ok(Value::Null);
    };
    let Some(session) = session_id(Path::new(&file)) else {
        return Ok(Value::Null);
    };
    let cwd = pool(state)?.task_cwd(&id)?;
    let key = project_key(&cwd);
    let name = safe_session_file_name(&session);
    for root in workflow_roots(state, &state.paths.omp_agent_dir) {
        let path = root
            .join("workflows")
            .join("projects")
            .join(&key)
            .join("web")
            .join(format!("{name}.json"));
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let url = value.get("url").and_then(Value::as_str).unwrap_or_default();
        let Some(pid) = value.get("pid").and_then(Value::as_i64) else {
            continue;
        };
        let owner = value
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if owner != session || !process_alive(pid) {
            continue;
        }
        let parsed = match url::Url::parse(url) {
            Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => parsed,
            _ => continue,
        };
        return Ok(json!(parsed.to_string()));
    }
    Ok(Value::Null)
}

// ---------- 触发设置 ----------

#[derive(Default, Clone)]
struct TriggerFile {
    enabled: Option<bool>,
    mode: Option<String>,
    words: Option<Vec<String>>,
    heuristic_min_chars: Option<u64>,
    semantic_model: Option<Option<String>>,
    semantic_threshold: Option<f64>,
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn normalize_words(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut words = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in items {
        let word = item.as_str().unwrap_or_default().trim();
        if word.is_empty() || word.starts_with('/') || word.chars().any(char::is_whitespace) {
            continue;
        }
        if seen.insert(word.to_lowercase()) {
            words.push(word.to_string());
            if words.len() >= MAX_WORDS {
                break;
            }
        }
    }
    words
}

fn normalize_file(raw: Option<&Value>) -> TriggerFile {
    let Some(record) = raw.and_then(Value::as_object) else {
        return TriggerFile::default();
    };
    let mut out = TriggerFile::default();
    out.enabled = record.get("keywordTriggerEnabled").and_then(Value::as_bool);
    if let Some(mode) = record.get("triggerMode").and_then(Value::as_str) {
        if matches!(mode, "keyword" | "semantic" | "heuristic" | "hybrid") {
            out.mode = Some(mode.to_string());
        }
    }
    let words = normalize_words(record.get("keywordTriggerWords"));
    if !words.is_empty() {
        out.words = Some(words);
    } else if let Some(word) = record.get("keywordTriggerWord").and_then(Value::as_str) {
        let single = normalize_words(Some(&Value::Array(vec![json!(word)])));
        if !single.is_empty() {
            out.words = Some(single);
        }
    }
    if let Some(heuristic) = record.get("heuristicTrigger").and_then(Value::as_object) {
        out.heuristic_min_chars =
            finite(heuristic.get("minChars")).map(|value| value.floor().clamp(1.0, 2000.0) as u64);
    }
    if let Some(semantic) = record.get("semanticTrigger").and_then(Value::as_object) {
        if let Some(model) = semantic.get("model") {
            out.semantic_model = Some(if model.is_null() {
                None
            } else {
                model
                    .as_str()
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
            });
        }
        out.semantic_threshold =
            finite(semantic.get("threshold")).map(|value| value.clamp(0.1, 0.95));
    }
    out
}

fn merge(global: TriggerFile, project: TriggerFile) -> Value {
    fn pick<T>(project: Option<T>, global: Option<T>) -> Option<T> {
        project.or(global)
    }
    json!({
        "enabled": pick(project.enabled, global.enabled).unwrap_or(true),
        "mode": pick(project.mode, global.mode).unwrap_or_else(|| "keyword".into()),
        "words": pick(project.words, global.words).unwrap_or_else(|| DEFAULT_WORDS.iter().map(|word| word.to_string()).collect()),
        "semanticModel": project.semantic_model.or(global.semantic_model).flatten(),
        "semanticThreshold": pick(project.semantic_threshold, global.semantic_threshold).unwrap_or(DEFAULT_SEMANTIC_THRESHOLD),
        "heuristicMinChars": pick(project.heuristic_min_chars, global.heuristic_min_chars).unwrap_or(DEFAULT_HEURISTIC_MIN_CHARS),
    })
}

fn read_object(file: &Path) -> Option<Map<String, Value>> {
    serde_json::from_str::<Value>(&std::fs::read_to_string(file).ok()?)
        .ok()?
        .as_object()
        .cloned()
}

fn settings_path(home: &Path) -> PathBuf {
    home.join(".omp").join("workflows").join("settings.json")
}

fn project_settings_path(home: &Path, cwd: &str) -> PathBuf {
    home.join(".omp")
        .join("workflows")
        .join("projects")
        .join(project_key(cwd))
        .join("settings.json")
}

fn read_settings(state: &AppState, cwd: &str) -> Value {
    let global = normalize_file(
        read_object(&settings_path(&state.paths.home))
            .map(Value::Object)
            .as_ref(),
    );
    let project = normalize_file(
        read_object(&project_settings_path(&state.paths.home, cwd))
            .map(Value::Object)
            .as_ref(),
    );
    merge(global, project)
}

fn get_settings(state: &AppState, task: &Value) -> Result<Value, String> {
    let cwd = task_cwd(state, task)?;
    Ok(read_settings(state, &cwd))
}

fn validate_patch(value: &Value) -> Result<Value, String> {
    let record = value
        .as_object()
        .ok_or_else(|| "patch must be an object".to_string())?;
    let mut patch = Map::new();
    if let Some(enabled) = record.get("enabled") {
        patch.insert(
            "enabled".into(),
            Value::Bool(
                enabled
                    .as_bool()
                    .ok_or_else(|| "enabled must be a boolean".to_string())?,
            ),
        );
    }
    if let Some(mode) = record.get("mode") {
        let mode = mode
            .as_str()
            .ok_or_else(|| "mode must be a string".to_string())?;
        if !matches!(mode, "keyword" | "semantic" | "heuristic" | "hybrid") {
            return Err("unknown workflow trigger mode".into());
        }
        patch.insert("mode".into(), json!(mode));
    }
    if let Some(words) = record.get("words") {
        let items = words
            .as_array()
            .ok_or_else(|| "words must be an array".to_string())?;
        for item in items {
            let word = item
                .as_str()
                .ok_or_else(|| "words must be strings".to_string())?;
            if word.is_empty() {
                return Err("a trigger word is empty".into());
            }
            if word.len() > 64 {
                return Err("a trigger word is too long".into());
            }
        }
        patch.insert("words".into(), words.clone());
    }
    if let Some(model) = record.get("semanticModel") {
        if model.is_null() {
            patch.insert("semanticModel".into(), Value::Null);
        } else {
            let text = model
                .as_str()
                .ok_or_else(|| "semanticModel must be a string or null".to_string())?;
            if text.len() > 500 {
                return Err("semanticModel is too long".into());
            }
            patch.insert("semanticModel".into(), json!(text));
        }
    }
    if let Some(threshold) = record.get("semanticThreshold") {
        patch.insert(
            "semanticThreshold".into(),
            json!(finite(Some(threshold))
                .ok_or_else(|| "semanticThreshold must be a number".to_string())?),
        );
    }
    if let Some(min_chars) = record.get("heuristicMinChars") {
        patch.insert(
            "heuristicMinChars".into(),
            json!(finite(Some(min_chars))
                .ok_or_else(|| "heuristicMinChars must be a number".to_string())?),
        );
    }
    Ok(Value::Object(patch))
}

fn apply_patch(mut raw: Map<String, Value>, patch: &Map<String, Value>) -> Map<String, Value> {
    if let Some(enabled) = patch.get("enabled").and_then(Value::as_bool) {
        raw.insert("keywordTriggerEnabled".into(), json!(enabled));
    }
    if let Some(mode) = patch.get("mode").and_then(Value::as_str) {
        raw.insert("triggerMode".into(), json!(mode));
    }
    if let Some(words) = patch.get("words") {
        let words = normalize_words(Some(words));
        if !words.is_empty() {
            raw.insert("keywordTriggerWords".into(), json!(words));
            raw.insert("keywordTriggerWord".into(), json!(words[0]));
        }
    }
    let current = normalize_words(raw.get("keywordTriggerWords"));
    if !current.is_empty() {
        raw.insert("keywordTriggerWords".into(), json!(current));
        raw.insert("keywordTriggerWord".into(), json!(current[0]));
    } else if let Some(single) = raw.get("keywordTriggerWord").and_then(Value::as_str) {
        let single = normalize_words(Some(&Value::Array(vec![json!(single)])));
        if let Some(first) = single.first() {
            raw.insert("keywordTriggerWords".into(), json!(single));
            raw.insert("keywordTriggerWord".into(), json!(first));
        }
    }
    if let Some(min_chars) = patch.get("heuristicMinChars").and_then(Value::as_f64) {
        let mut heuristic = raw
            .get("heuristicTrigger")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        heuristic.insert(
            "minChars".into(),
            json!(min_chars.floor().clamp(1.0, 2000.0) as u64),
        );
        raw.insert("heuristicTrigger".into(), Value::Object(heuristic));
    }
    let mut semantic = raw
        .get("semanticTrigger")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut semantic_changed = false;
    if let Some(model) = patch.get("semanticModel") {
        semantic.insert(
            "model".into(),
            if model.is_null() {
                Value::Null
            } else {
                json!(model.as_str().unwrap_or_default().trim())
            },
        );
        semantic_changed = true;
    }
    if let Some(threshold) = patch.get("semanticThreshold").and_then(Value::as_f64) {
        semantic.insert("threshold".into(), json!(threshold.clamp(0.1, 0.95)));
        semantic_changed = true;
    }
    if semantic_changed {
        raw.insert("semanticTrigger".into(), Value::Object(semantic));
    }
    raw
}

fn save_settings(state: &AppState, task: &Value, patch: &Value) -> Result<Value, String> {
    let cwd = task_cwd(state, task)?;
    let patch = validate_patch(patch)?;
    let patch = patch.as_object().expect("validated object");
    let global_file = settings_path(&state.paths.home);
    let global = apply_patch(read_object(&global_file).unwrap_or_default(), patch);
    write_json_atomic(&global_file, &global).map_err(|error| error.to_string())?;
    let project_file = project_settings_path(&state.paths.home, &cwd);
    if project_file.exists() {
        let project = apply_patch(read_object(&project_file).unwrap_or_default(), patch);
        write_json_atomic(&project_file, &project).map_err(|error| error.to_string())?;
    }
    Ok(read_settings(state, &cwd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_key_is_slug_and_hash() {
        let key = project_key("C:/work/My Project");
        assert!(key.starts_with("my-project-"));
        assert_eq!(key.len(), "my-project-".len() + 12);
    }

    #[test]
    fn project_key_collapses_invalid_runs_and_trims() {
        let key = project_key("C:/work//a   b-- c__");
        let hash_at = key.rfind('-').unwrap();
        assert_eq!(&key[..hash_at], "a-b---c__");
        #[cfg(windows)]
        assert_eq!(
            project_key("C:/work/My Project"),
            project_key(r"C:\work\My Project")
        );
    }

    #[test]
    fn run_view_maps_history_durations_and_defaults() {
        let view = run_view(&json!({
            "runId": "r1",
            "workflowName": "flow",
            "startedAt": "2026-12-11T00:00:00.000Z",
            "updatedAt": "2026-12-11T00:00:02.500Z",
            "completedAt": "2026-12-11T00:00:02.500Z",
            "status": "wat",
            "phases": ["one", "", 3],
            "agents": [{
                "id": 1,
                "label": "a",
                "status": "bogus",
                "tokenUsage": { "total": 7 },
                "history": [
                    { "role": "user", "kind": "text", "text": "hi", "isError": true },
                    { "role": "nope", "kind": "text", "text": "x" }
                ]
            }],
            "graph": {
                "nodes": [
                    { "id": "n1", "label": "N", "kind": "decision" },
                    { "id": "n1", "label": "dup" }
                ],
                "edges": [{ "from": "n1", "to": "n1", "kind": "loop" }]
            }
        }))
        .unwrap();
        assert_eq!(view["status"], "running");
        assert_eq!(view["phases"], json!(["one"]));
        assert_eq!(view["agents"][0]["status"], "queued");
        assert_eq!(view["agents"][0]["tokens"], 7);
        assert_eq!(view["agents"][0]["history"].as_array().unwrap().len(), 1);
        assert_eq!(view["agents"][0]["history"][0]["isError"], true);
        assert_eq!(view["durationMs"], 2500.0);
        assert_eq!(view["graph"]["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(view["graph"]["edges"][0]["id"], "n1->n1#0");
    }

    #[test]
    fn registry_detects_enabled_plugin() {
        assert!(registry_installs(
            r#"{"plugins":{"omp-dynamic-workflows":{"enabled":true}}}"#
        ));
        assert!(!registry_installs(
            r#"{"plugins":{"omp-dynamic-workflows":{"enabled":false}}}"#
        ));
        assert!(registry_installs(
            r#"{"installed":[{"name":"@scope/omp-dynamic-workflows","version":"1"}]}"#
        ));
        assert!(!registry_installs("not json"));
    }

    #[test]
    fn merges_defaults_and_project_overrides() {
        let global = normalize_file(Some(&json!({
            "keywordTriggerEnabled": false,
            "triggerMode": "semantic",
            "keywordTriggerWords": ["flow"],
            "semanticTrigger": {"threshold": 0.8},
            "heuristicTrigger": {"minChars": 40}
        })));
        let project = normalize_file(Some(&json!({"triggerMode": "hybrid"})));
        let merged = merge(global, project);
        assert_eq!(merged["enabled"], false);
        assert_eq!(merged["mode"], "hybrid");
        assert_eq!(merged["words"], json!(["flow"]));
        assert_eq!(merged["semanticThreshold"], 0.8);
        assert_eq!(merged["heuristicMinChars"], 40);
        // 参考版只认 keyword / heuristic / semantic / hybrid；旧的 always 被忽略。
        assert_eq!(
            merge(
                normalize_file(None),
                normalize_file(Some(&json!({"triggerMode": "always"})))
            )["mode"],
            "keyword"
        );
    }

    #[test]
    fn patch_preserves_unknown_keys_and_syncs_singular() {
        let raw = serde_json::from_value(json!({
            "keywordTriggerWords": ["a", "b"],
            "unknown": {"keep": true},
            "heuristicTrigger": {"minActionSignals": 2}
        }))
        .unwrap();
        let patch =
            serde_json::from_value(json!({"words": ["x", "y"], "heuristicMinChars": 10})).unwrap();
        let next = apply_patch(raw, &patch);
        assert_eq!(next["keywordTriggerWords"], json!(["x", "y"]));
        assert_eq!(next["keywordTriggerWord"], "x");
        assert_eq!(next["unknown"]["keep"], true);
        assert_eq!(next["heuristicTrigger"]["minActionSignals"], 2);
        assert_eq!(next["heuristicTrigger"]["minChars"], 10);
    }
}

// ---------- run 记录（workflow-watch.ts） ----------

/// 一个 run 文件的解析缓存：mtime/size 没变就不重读；写到一半的文件保留上一次的好快照。
#[derive(Clone)]
struct RunFileCache {
    mtime_nanos: u128,
    size: u64,
    owner: String,
    run_id: String,
    view: Value,
}

static RUN_FILES: LazyLock<Mutex<HashMap<String, RunFileCache>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LINEAGE: LazyLock<Mutex<HashMap<String, Vec<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LAST_RUNS: LazyLock<Mutex<HashMap<String, Vec<Value>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn agent_workflow_roots(home: &Path, agent_dir: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    match std::env::var("PI_CODING_AGENT_DIR") {
        Ok(dir) if !dir.is_empty() => roots.push(PathBuf::from(dir)),
        _ => {
            let default = home.join(config_dir()).join("agent");
            if agent_dir != default {
                roots.push(agent_dir.to_path_buf());
            }
        }
    }
    roots.push(home.join(".omp"));
    roots.push(home.join(".pi"));
    roots
}

/// 会话链：自己 + `parentSession` 一路往上（最多 8 层）；读头失败时沿用这个文件上一次的链路。
fn session_lineage(file: &str) -> Option<Vec<String>> {
    match crate::features::history::session_header::read_session_header(Path::new(file)) {
        Ok(Some(header)) => {
            let mut ids = vec![header.id.clone()];
            let mut parent = header.parent_session.clone();
            for _ in 0..8 {
                let Some(path) = parent else { break };
                let Ok(Some(next)) =
                    crate::features::history::session_header::read_session_header(Path::new(&path))
                else {
                    break;
                };
                if ids.contains(&next.id) {
                    break;
                }
                ids.push(next.id.clone());
                parent = next.parent_session.clone();
            }
            let mut cache = LINEAGE.lock();
            if cache.len() > 256 {
                cache.clear();
            }
            cache.insert(file.to_string(), ids.clone());
            Some(ids)
        }
        Ok(None) => None,
        Err(error) => {
            log::warn!("reading session header for workflow runs failed: {error}");
            LINEAGE.lock().get(file).cloned()
        }
    }
}

fn workflow_run_session_id(value: &Value) -> Option<&str> {
    value.get("sessionId").and_then(Value::as_str)
}

/// 一个任务会话（含 fork 的父会话链）的 workflow run 记录；面板数据源。
pub fn runs_for(
    cwd: &str,
    session_file: Option<&str>,
    home: &Path,
    agent_dir: &Path,
) -> Vec<Value> {
    let Some(file) = session_file else {
        return Vec::new();
    };
    let Some(ids) = session_lineage(file) else {
        // 会话文件刚没了或头部读不出来：保留上一次的列表（等同参考版 watcher 不发布空列表）。
        return LAST_RUNS.lock().get(file).cloned().unwrap_or_default();
    };
    if ids.is_empty() {
        return Vec::new();
    }
    let key = project_key(cwd);
    let dirs: Vec<PathBuf> = agent_workflow_roots(home, agent_dir)
        .into_iter()
        .map(|root| {
            root.join("workflows")
                .join("projects")
                .join(&key)
                .join("runs")
        })
        .collect();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut listed: Vec<PathBuf> = Vec::new();
    let mut runs: HashMap<String, Value> = HashMap::new();
    let mut cache = RUN_FILES.lock();
    for dir in dirs {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        listed.push(dir.clone());
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(_) => {
                    // stat 失败：这一轮跳过，下一次重试；有旧快照就继续显示。
                    if let Some(cached) = cache.get(&path.to_string_lossy().to_string()) {
                        if ids.contains(&cached.owner) {
                            runs.insert(cached.run_id.clone(), cached.view.clone());
                        }
                    }
                    continue;
                }
            };
            let mtime_nanos = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            let size = metadata.len();
            let file_key = path.to_string_lossy().to_string();
            let cached = cache.get(&file_key).cloned();
            if let Some(cached) = &cached {
                if cached.mtime_nanos == mtime_nanos && cached.size == size {
                    if ids.iter().any(|id| id == &cached.owner) {
                        runs.insert(cached.run_id.clone(), cached.view.clone());
                    } else {
                        cache.remove(&file_key);
                    }
                    continue;
                }
            }
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(_) => {
                    if let Some(cached) = cached {
                        if ids.iter().any(|id| id == &cached.owner) {
                            runs.insert(cached.run_id.clone(), cached.view.clone());
                        }
                    }
                    continue;
                }
            };
            let value: Value = match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(_) => {
                    // 写到一半：保留上一次的好快照，下一轮（mtime 变了）再试。
                    if let Some(cached) = cached {
                        if ids.iter().any(|id| id == &cached.owner) {
                            runs.insert(cached.run_id.clone(), cached.view.clone());
                        }
                    }
                    continue;
                }
            };
            let owner = match workflow_run_session_id(&value) {
                Some(owner) => owner.to_string(),
                None => {
                    cache.remove(&file_key);
                    continue;
                }
            };
            if !ids.iter().any(|id| id == &owner) {
                cache.remove(&file_key);
                continue;
            }
            match run_view(&value) {
                Some(view) => {
                    let run_id = view
                        .get("runId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    cache.insert(
                        file_key,
                        RunFileCache {
                            mtime_nanos,
                            size,
                            owner,
                            run_id: run_id.clone(),
                            view: view.clone(),
                        },
                    );
                    runs.insert(run_id, view);
                }
                None => {
                    // 合法 JSON 但不是 run 记录（可能是半写形状）：保留旧快照，mtime 不留，下一次重读。
                    if let Some(cached) = cached {
                        if ids.iter().any(|id| id == &cached.owner) {
                            runs.insert(cached.run_id.clone(), cached.view.clone());
                        }
                    }
                }
            }
        }
    }
    // 只清掉成功列出过的目录里已经不存在的文件；目录读失败不能抹掉已知 run。
    cache.retain(|file, _| {
        let path = Path::new(file);
        let Some(parent) = path.parent() else {
            return true;
        };
        !listed.iter().any(|dir| dir.as_path() == parent) || seen.contains(path)
    });
    if cache.len() > 4096 {
        cache.clear();
    }
    let mut views: Vec<Value> = runs.into_values().collect();
    views.sort_by(|a, b| {
        let time = |value: &Value| {
            value
                .get("startedAt")
                .and_then(Value::as_str)
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                .map(|time| time.timestamp_millis())
                .unwrap_or(0)
        };
        time(b).cmp(&time(a))
    });
    let mut last = LAST_RUNS.lock();
    if last.len() > 64 {
        last.clear();
    }
    last.insert(file.to_string(), views.clone());
    views
}

fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// JS 的 `JSON.stringify`：整数不带 `.0`，其余保持浮点。
fn number_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn history_entry(value: &Value) -> Option<Value> {
    let record = value.as_object()?;
    let role = record.get("role")?.as_str()?;
    if !matches!(role, "user" | "assistant" | "tool") {
        return None;
    }
    let kind = record.get("kind")?.as_str()?;
    if !matches!(
        kind,
        "text" | "thinking" | "toolCall" | "toolResult" | "error"
    ) {
        return None;
    }
    let body = text(record.get("text"))?;
    Some(json!({
        "role": role,
        "kind": kind,
        "text": body,
        "toolName": text(record.get("toolName")),
        "toolCallId": text(record.get("toolCallId")),
        "arguments": record.get("arguments").filter(|value| value.is_object()).cloned(),
        "details": record.get("details").filter(|value| value.is_object()).cloned(),
        "path": text(record.get("path")),
        "diff": text(record.get("diff")),
        "isError": record.get("isError") == Some(&Value::Bool(true)),
        "timestamp": number(record.get("timestamp")),
    }))
}

fn run_view(value: &Value) -> Option<Value> {
    let run_id = text(value.get("runId"))?;
    let name = text(value.get("workflowName"))?;
    let started_at = text(value.get("startedAt"))?;
    let status = match value.get("status").and_then(Value::as_str) {
        Some(status @ ("pending" | "running" | "paused" | "completed" | "failed" | "aborted")) => {
            status
        }
        _ => "running",
    };
    let agents: Vec<Value> = value
        .get("agents")
        .and_then(Value::as_array)
        .map(|agents| {
            agents
                .iter()
                .enumerate()
                .filter_map(|(index, agent)| {
                    let agent = agent.as_object()?;
                    let label = text(agent.get("label"))?;
                    let status = match agent.get("status").and_then(Value::as_str) {
                        Some(status @ ("queued" | "running" | "done" | "error" | "skipped")) => status,
                        _ => "queued",
                    };
                    let usage_total = agent.get("tokenUsage").and_then(|usage| usage.get("total"));
                    let tokens = number(agent.get("tokens")).or_else(|| number(usage_total));
                    let history: Vec<Value> = agent
                        .get("history")
                        .and_then(Value::as_array)
                        .map(|entries| entries.iter().filter_map(history_entry).collect())
                        .unwrap_or_default();
                    Some(json!({
                        "id": agent.get("id").filter(|id| id.is_number()).cloned().unwrap_or_else(|| json!(index)),
                        "label": label,
                        "phase": text(agent.get("phase")),
                        "graphId": text(agent.get("graphId")),
                        "prompt": text(agent.get("prompt")).unwrap_or_default(),
                        "status": status,
                        "model": text(agent.get("model")),
                        "tokens": tokens.map(number_value).unwrap_or(Value::Null),
                        "startedAt": text(agent.get("startedAt")),
                        "endedAt": text(agent.get("endedAt")),
                        "error": text(agent.get("error")),
                        "resultPreview": text(agent.get("resultPreview")),
                        "history": history,
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let usage = value.get("tokenUsage");
    let tokens = number(usage.and_then(|usage| usage.get("total"))).unwrap_or_else(|| {
        agents
            .iter()
            .filter_map(|agent| agent.get("tokens").and_then(Value::as_f64))
            .sum()
    });
    let updated_at = text(value.get("updatedAt")).unwrap_or_else(|| started_at.clone());
    let completed_at = text(value.get("completedAt"));
    let duration_ms = number(value.get("durationMs")).or_else(|| {
        let completed = completed_at.as_deref()?;
        let start = chrono::DateTime::parse_from_rfc3339(&started_at)
            .ok()?
            .timestamp_millis();
        let end = chrono::DateTime::parse_from_rfc3339(completed)
            .ok()?
            .timestamp_millis();
        Some((end - start).max(0) as f64)
    });
    let phases: Vec<String> = value
        .get("phases")
        .and_then(Value::as_array)
        .map(|phases| {
            phases
                .iter()
                .filter_map(Value::as_str)
                .filter(|phase| !phase.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let graph = value.get("graph").and_then(|graph| {
        let raw_nodes = graph.get("nodes")?.as_array()?;
        let mut nodes = Vec::new();
        let mut ids = HashSet::new();
        for raw in raw_nodes {
            let Some(node) = raw.as_object() else { continue };
            let Some(id) = text(node.get("id")) else { continue };
            if !ids.insert(id.clone()) {
                continue;
            }
            nodes.push(json!({
                "id": id,
                "label": text(node.get("label")).unwrap_or_else(|| id.clone()),
                "kind": if node.get("kind").and_then(Value::as_str) == Some("decision") { "decision" } else { "work" },
                "phase": text(node.get("phase")),
            }));
        }
        if nodes.is_empty() {
            return None;
        }
        let mut edges: Vec<Value> = Vec::new();
        if let Some(raw_edges) = graph.get("edges").and_then(Value::as_array) {
            for raw in raw_edges {
                let Some(edge) = raw.as_object() else { continue };
                let Some(from) = text(edge.get("from")) else { continue };
                let Some(to) = text(edge.get("to")) else { continue };
                if !ids.contains(&from) || !ids.contains(&to) {
                    continue;
                }
                edges.push(json!({
                    "id": format!("{from}->{to}#{}", edges.len()),
                    "from": from,
                    "to": to,
                    "label": text(edge.get("label")),
                    "kind": if edge.get("kind").and_then(Value::as_str) == Some("loop") { "loop" } else { "flow" },
                }));
            }
        }
        Some(json!({ "nodes": nodes, "edges": edges }))
    });
    Some(json!({
        "runId": run_id,
        "name": name,
        "status": status,
        "phase": text(value.get("currentPhase")),
        "phases": phases,
        "graph": graph,
        "agents": agents,
        "startedAt": started_at,
        "updatedAt": updated_at,
        "completedAt": completed_at,
        "durationMs": duration_ms,
        "tokens": number_value(tokens),
        "cost": number(usage.and_then(|usage| usage.get("cost"))).unwrap_or(0.0),
    }))
}
