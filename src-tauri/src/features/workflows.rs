// omp-dynamic-workflows 的面板入口、Web 控制台和触发设置。
// 只读插件的登记文件；设置与插件共用 ~/.omp/workflows/settings.json 和项目覆盖文件。
use std::path::{Path, PathBuf};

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

fn config_dir() -> String {
    std::env::var("PI_CONFIG_DIR")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ".omp".into())
}

/// 工作流 run 目录的 key：目录名 slug + cwd 的 sha256 前 12 位（和插件一致）。
pub fn project_key(cwd: &str) -> String {
    let path = std::fs::canonicalize(cwd).unwrap_or_else(|_| PathBuf::from(cwd));
    let path = path.to_string_lossy().to_string();
    let base = Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".into());
    let slug: String = base
        .to_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') { ch } else { '-' })
        .collect();
    let slug = slug.trim_matches('-').chars().take(48).collect::<String>();
    let slug = if slug.is_empty() { "project".into() } else { slug };
    let hash = Sha256::digest(path.as_bytes());
    let hex = format!("{hash:x}");
    format!("{slug}-{}", &hex[..12])
}

fn agent_roots(state: &AppState, cwd: &str) -> Vec<PathBuf> {
    let config = config_dir();
    let mut roots = Vec::new();
    if let Ok(dir) = std::env::var("PI_CODING_AGENT_DIR") {
        if !dir.is_empty() {
            roots.push(PathBuf::from(dir));
        }
    }
    roots.push(state.paths.home.join(&config));
    roots.push(state.paths.home.join(".omp"));
    roots.push(Path::new(cwd).join(&config));
    roots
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
    for root in agent_roots(state, &cwd) {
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

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => {
            let _ = unsafe { CloseHandle(handle) };
            true
        }
        Err(_) => false,
    }
}

#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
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
    for root in agent_roots(state, &cwd) {
        let path = root
            .join("workflows")
            .join("projects")
            .join(&key)
            .join("web")
            .join(format!("{session}.json"));
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let url = value.get("url").and_then(Value::as_str).unwrap_or_default();
        let pid = value.get("pid").and_then(Value::as_u64).unwrap_or_default();
        let owner = value.get("sessionId").and_then(Value::as_str).unwrap_or_default();
        if owner != session || pid == 0 || !process_alive(pid as u32) {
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
    value.and_then(Value::as_f64).filter(|number| number.is_finite())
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
        if matches!(mode, "keyword" | "semantic" | "heuristic" | "always") {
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
        out.heuristic_min_chars = finite(heuristic.get("minChars"))
            .map(|value| value.floor().clamp(1.0, 2000.0) as u64);
    }
    if let Some(semantic) = record.get("semanticTrigger").and_then(Value::as_object) {
        if let Some(model) = semantic.get("model") {
            out.semantic_model = Some(if model.is_null() {
                None
            } else {
                model.as_str().map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
            });
        }
        out.semantic_threshold = finite(semantic.get("threshold")).map(|value| value.clamp(0.1, 0.95));
    }
    out
}

fn merge(global: TriggerFile, project: TriggerFile) -> Value {
    fn pick<T>(project: Option<T>, global: Option<T>) -> Option<T> { project.or(global) }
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
    let record = value.as_object().ok_or_else(|| "patch must be an object".to_string())?;
    let mut patch = Map::new();
    if let Some(enabled) = record.get("enabled") {
        patch.insert(
            "enabled".into(),
            Value::Bool(enabled.as_bool().ok_or_else(|| "enabled must be a boolean".to_string())?),
        );
    }
    if let Some(mode) = record.get("mode") {
        let mode = mode.as_str().ok_or_else(|| "mode must be a string".to_string())?;
        if !matches!(mode, "keyword" | "semantic" | "heuristic" | "always") {
            return Err("unknown workflow trigger mode".into());
        }
        patch.insert("mode".into(), json!(mode));
    }
    if let Some(words) = record.get("words") {
        let items = words.as_array().ok_or_else(|| "words must be an array".to_string())?;
        if items.len() > MAX_WORDS {
            return Err(format!("at most {MAX_WORDS} words"));
        }
        for item in items {
            let word = item.as_str().ok_or_else(|| "words must be strings".to_string())?;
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
            let text = model.as_str().ok_or_else(|| "semanticModel must be a string or null".to_string())?;
            if text.len() > 500 {
                return Err("semanticModel is too long".into());
            }
            patch.insert("semanticModel".into(), json!(text));
        }
    }
    if let Some(threshold) = record.get("semanticThreshold") {
        patch.insert(
            "semanticThreshold".into(),
            json!(finite(Some(threshold)).ok_or_else(|| "semanticThreshold must be a number".to_string())?),
        );
    }
    if let Some(min_chars) = record.get("heuristicMinChars") {
        patch.insert(
            "heuristicMinChars".into(),
            json!(finite(Some(min_chars)).ok_or_else(|| "heuristicMinChars must be a number".to_string())?),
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
    }
    if let Some(min_chars) = patch.get("heuristicMinChars").and_then(Value::as_f64) {
        let mut heuristic = raw
            .get("heuristicTrigger")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        heuristic.insert("minChars".into(), json!(min_chars.floor().clamp(1.0, 2000.0) as u64));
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
        let project = normalize_file(Some(&json!({"triggerMode": "always"})));
        let merged = merge(global, project);
        assert_eq!(merged["enabled"], false);
        assert_eq!(merged["mode"], "always");
        assert_eq!(merged["words"], json!(["flow"]));
        assert_eq!(merged["semanticThreshold"], 0.8);
        assert_eq!(merged["heuristicMinChars"], 40);
    }

    #[test]
    fn patch_preserves_unknown_keys_and_syncs_singular() {
        let raw = serde_json::from_value(json!({
            "keywordTriggerWords": ["a", "b"],
            "unknown": {"keep": true},
            "heuristicTrigger": {"minActionSignals": 2}
        }))
        .unwrap();
        let patch = serde_json::from_value(json!({"words": ["x", "y"], "heuristicMinChars": 10})).unwrap();
        let next = apply_patch(raw, &patch);
        assert_eq!(next["keywordTriggerWords"], json!(["x", "y"]));
        assert_eq!(next["keywordTriggerWord"], "x");
        assert_eq!(next["unknown"]["keep"], true);
        assert_eq!(next["heuristicTrigger"]["minActionSignals"], 2);
        assert_eq!(next["heuristicTrigger"]["minChars"], 10);
    }
}

/// 一个任务会话（含 fork 的父会话链）的 workflow run 记录；面板数据源。
pub fn runs_for(cwd: &str, session_file: Option<&str>, home: &Path, agent_dir: &Path) -> Vec<Value> {
    let Some(file) = session_file else {
        return Vec::new();
    };
    let Ok(Some(header)) = crate::features::history::session_header::read_session_header(Path::new(file)) else {
        return Vec::new();
    };
    let mut ids = vec![header.id.clone()];
    let mut parent = header.parent_session.clone();
    for _ in 0..8 {
        let Some(path) = parent else { break };
        let Ok(Some(next)) = crate::features::history::session_header::read_session_header(Path::new(&path)) else {
            break;
        };
        if ids.contains(&next.id) {
            break;
        }
        ids.push(next.id.clone());
        parent = next.parent_session.clone();
    }
    let key = project_key(cwd);
    let dirs = [
        agent_dir.join("workflows").join("projects").join(&key).join("runs"),
        home.join(".omp").join("workflows").join("projects").join(&key).join("runs"),
        home.join(".pi").join("workflows").join("projects").join(&key).join("runs"),
    ];
    let mut runs = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if value
                .get("sessionId")
                .and_then(Value::as_str)
                .is_some_and(|id| ids.iter().any(|candidate| candidate == id))
            {
                if let Some(view) = run_view(&value) {
                    runs.push(view);
                }
            }
        }
    }
    runs.sort_by(|a, b| {
        b.get("startedAt")
            .and_then(Value::as_str)
            .cmp(&a.get("startedAt").and_then(Value::as_str))
    });
    runs
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned)
}

fn number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|number| number.is_finite())
}

fn run_view(value: &Value) -> Option<Value> {
    let run_id = text(value.get("runId"))?;
    let name = text(value.get("workflowName"))?;
    let started_at = text(value.get("startedAt"))?;
    let status = match value.get("status").and_then(Value::as_str) {
        Some(status @ ("pending" | "running" | "paused" | "completed" | "failed" | "aborted")) => status,
        _ => "pending",
    };
    let agents: Vec<Value> = value
        .get("agents")
        .and_then(Value::as_array)
        .map(|agents| {
            agents
                .iter()
                .enumerate()
                .filter_map(|(index, agent)| {
                    let label = text(agent.get("label"))?;
                    let status = match agent.get("status").and_then(Value::as_str) {
                        Some(status @ ("queued" | "running" | "done" | "error" | "skipped")) => status,
                        _ => "queued",
                    };
                    Some(json!({
                        "id": number(agent.get("id")).unwrap_or(index as f64) as i64,
                        "label": label,
                        "phase": text(agent.get("phase")),
                        "graphId": text(agent.get("graphId")),
                        "prompt": text(agent.get("prompt")).unwrap_or_default(),
                        "status": status,
                        "model": text(agent.get("model")),
                        "tokens": number(agent.get("tokens")),
                        "startedAt": text(agent.get("startedAt")),
                        "endedAt": text(agent.get("endedAt")),
                        "error": text(agent.get("error")),
                        "resultPreview": text(agent.get("resultPreview")),
                        "history": [],
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    let tokens = number(value.get("tokenUsage").and_then(|usage| usage.get("total")))
        .or_else(|| {
            let sum: f64 = agents
                .iter()
                .filter_map(|agent| agent.get("tokens").and_then(Value::as_f64))
                .sum();
            (sum > 0.0).then_some(sum)
        })
        .unwrap_or(0.0);
    let updated_at = text(value.get("updatedAt")).unwrap_or_else(|| started_at.clone());
    let completed_at = text(value.get("completedAt"));
    let graph = value.get("graph").and_then(|graph| {
        let nodes: Vec<Value> = graph
            .get("nodes")
            .and_then(Value::as_array)
            .map(|nodes| {
                nodes
                    .iter()
                    .filter_map(|node| {
                        let id = text(node.get("id"))?;
                        Some(json!({
                            "id": id,
                            "label": text(node.get("label")).unwrap_or_else(|| id.clone()),
                            "kind": if node.get("kind").and_then(Value::as_str) == Some("decision") { "decision" } else { "work" },
                            "phase": text(node.get("phase")),
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if nodes.is_empty() {
            return None;
        }
        let ids: Vec<&str> = nodes.iter().filter_map(|node| node.get("id").and_then(Value::as_str)).collect();
        let edges: Vec<Value> = graph
            .get("edges")
            .and_then(Value::as_array)
            .map(|edges| {
                edges
                    .iter()
                    .enumerate()
                    .filter_map(|(index, edge)| {
                        let from = text(edge.get("from"))?;
                        let to = text(edge.get("to"))?;
                        if !ids.contains(&from.as_str()) || !ids.contains(&to.as_str()) {
                            return None;
                        }
                        Some(json!({
                            "id": format!("{from}->{to}#{index}"),
                            "from": from,
                            "to": to,
                            "label": text(edge.get("label")),
                            "kind": if edge.get("kind").and_then(Value::as_str) == Some("loop") { "loop" } else { "flow" },
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(json!({ "nodes": nodes, "edges": edges }))
    });
    Some(json!({
        "runId": run_id,
        "name": name,
        "status": status,
        "phase": text(value.get("currentPhase")),
        "phases": value.get("phases").and_then(Value::as_array).cloned().unwrap_or_default(),
        "graph": graph,
        "agents": agents,
        "startedAt": started_at,
        "updatedAt": updated_at,
        "completedAt": completed_at,
        "durationMs": number(value.get("durationMs")),
        "tokens": tokens,
        "cost": number(value.get("tokenUsage").and_then(|usage| usage.get("cost"))).unwrap_or(0.0),
    }))
}
