// omp-dynamic-workflows 的面板入口、Web 控制台和触发设置。
// 只读插件的登记文件；设置与插件共用 ~/.omp/workflows/settings.json 和项目覆盖文件。
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
        "resumeWorkflow" => resume_workflow(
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

fn resume_workflow(state: &AppState, task: &Value, run_id: &Value) -> Result<Value, String> {
    let id = task_id(task)?;
    let run_id = run_id
        .as_str()
        .map(str::trim)
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 200
                && value
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        })
        .ok_or_else(|| "runId must contain only letters, digits, '.', '_' or '-'".to_string())?;
    let pool = pool(state)?;
    let runner = pool.runner(&id)?;
    let current_file = runner.current_session_file();
    let current_id = crate::features::workflows::task_session_ids(current_file.as_deref(), &[])
        .into_iter()
        .next();
    if let Some(owner) = run_owner_session(
        &runner.cwd(),
        run_id,
        &state.paths.home,
        &state.paths.omp_agent_dir,
    ) {
        match current_id.as_deref() {
            Some(current) if current == owner => {}
            Some(_) => return Err("this workflow belongs to another session".into()),
            None => return Err("this task has no session file".into()),
        }
    }
    runner.resume_workflow(run_id)?;
    Ok(Value::Null)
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

pub(crate) fn config_dir() -> String {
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

/// omp 的插件加载器只在 `<plugins>/package.json` 声明了依赖时才加载锁文件里的
/// 插件；`package.json` 不存在或解析失败时加载器退回按锁文件加载。
fn manifest_declares(manifest: Option<&str>) -> bool {
    let Some(text) = manifest else {
        return true;
    };
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(record)) => record
            .get("dependencies")
            .and_then(Value::as_object)
            .is_some_and(|dependencies| dependencies.contains_key(PLUGIN_NAME)),
        _ => true,
    }
}

fn workflows_available(state: &AppState, task: &Value) -> Result<Value, String> {
    if !state.settings.get().dynamic_workflow_enabled {
        return Ok(json!(false));
    }
    let cwd = task_cwd(state, task)?;
    for root in plugin_roots(state, &cwd) {
        let plugins = root.join("plugins");
        let manifest = std::fs::read_to_string(plugins.join("package.json")).ok();
        if !manifest_declares(manifest.as_deref()) {
            continue;
        }
        for file in ["omp-plugins.lock.json", "installed_plugins.json"] {
            let path = plugins.join(file);
            if let Ok(text) = std::fs::read_to_string(&path) {
                if registry_installs(&text) {
                    return Ok(json!(true));
                }
            }
        }
    }
    Ok(json!(false))
}

/// 会话 id：和会话信息对话框用同一个读取器（只读文件前缀、跳过 256 字节标题槽那一行）。
fn session_id(file: &Path) -> Option<String> {
    match crate::features::history::session_header::read_session_header(file) {
        Ok(header) => header.map(|header| header.id),
        Err(error) => {
            log::warn!(
                "reading the session header of {} failed: {error}",
                file.display()
            );
            None
        }
    }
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

fn process_alive(pid: i64) -> bool {
    if pid <= 0 || pid > u32::MAX as i64 {
        return false;
    }
    crate::process::process_alive(pid as u32)
}

/// Web 控制台是 omp 插件在任务进程里起的临时 HTTP 服务；任务退出后端口就关了，
/// Windows 又会复用 PID，只判断 pid 会把旧地址当成活的。回环地址再探一次端口。
fn console_reachable(url: &url::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false);
    if !loopback {
        return true;
    }
    let Some(port) = url.port_or_known_default() else {
        return false;
    };
    let Ok(addresses) = (host, port).to_socket_addrs() else {
        return false;
    };
    addresses
        .into_iter()
        .any(|address| TcpStream::connect_timeout(&address, Duration::from_millis(150)).is_ok())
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
        if !console_reachable(&parsed) {
            continue;
        }
        return Ok(json!(parsed.to_string()));
    }
    Ok(Value::Null)
}

// ---------- 触发设置 ----------

#[derive(Default, Clone)]
struct HeuristicBlock {
    min_chars: Option<u64>,
    /// 项目文件只写了 minActionSignals 时也算"写了这个块"（合并时整块盖掉全局）；值本身不回给界面。
    has_action_signals: bool,
}

#[derive(Default, Clone)]
struct SemanticBlock {
    model: Option<Option<String>>,
    threshold: Option<f64>,
}

#[derive(Default, Clone)]
struct TriggerFile {
    enabled: Option<bool>,
    mode: Option<String>,
    words: Option<Vec<String>>,
    /// 整块替换：项目文件里有这个块就盖掉全局那份（插件是 `{...global, ...project}`）。
    heuristic: Option<HeuristicBlock>,
    semantic: Option<SemanticBlock>,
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

/// 一个文件里认得出的字段；嵌套块整体记录（`Some` = 这个文件写了这个块，哪怕只有一个子字段）。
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
        let mut block = HeuristicBlock::default();
        block.min_chars =
            finite(heuristic.get("minChars")).map(|value| value.floor().clamp(1.0, 2000.0) as u64);
        // 参考版 clamp 到 1..10 后保留；它不影响返回值，只在合并时决定这个块算不算写过。
        block.has_action_signals = finite(heuristic.get("minActionSignals")).is_some();
        if block.min_chars.is_some() || block.has_action_signals {
            out.heuristic = Some(block);
        }
    }
    if let Some(semantic) = record.get("semanticTrigger").and_then(Value::as_object) {
        let mut block = SemanticBlock::default();
        if let Some(model) = semantic.get("model") {
            // 参考版只认 null / string；其它类型当没写，让全局的 model 漏下来。
            match model {
                Value::Null => block.model = Some(None),
                Value::String(text) => {
                    let text = text.trim();
                    block.model = Some(if text.is_empty() {
                        None
                    } else {
                        Some(text.to_string())
                    });
                }
                _ => {}
            }
        }
        block.threshold = finite(semantic.get("threshold")).map(|value| value.clamp(0.1, 0.95));
        if block.model.is_some() || block.threshold.is_some() {
            out.semantic = Some(block);
        }
    }
    out
}

/// 全局 + 项目：顶层键整个替换（项目写了就盖掉全局，包括嵌套块），插件就是 `{...global, ...project}`。
fn merge(global: TriggerFile, project: TriggerFile) -> Value {
    fn pick<T>(project: Option<T>, global: Option<T>) -> Option<T> {
        project.or(global)
    }
    let heuristic = pick(project.heuristic.clone(), global.heuristic.clone());
    let semantic = pick(project.semantic.clone(), global.semantic.clone());
    json!({
        "enabled": pick(project.enabled, global.enabled).unwrap_or(true),
        "mode": pick(project.mode, global.mode).unwrap_or_else(|| "keyword".into()),
        "words": pick(project.words, global.words).unwrap_or_else(|| DEFAULT_WORDS.iter().map(|word| word.to_string()).collect()),
        "semanticModel": semantic.as_ref().and_then(|block| block.model.clone()).flatten(),
        "semanticThreshold": semantic.as_ref().and_then(|block| block.threshold).unwrap_or(DEFAULT_SEMANTIC_THRESHOLD),
        "heuristicMinChars": heuristic.as_ref().and_then(|block| block.min_chars).unwrap_or(DEFAULT_HEURISTIC_MIN_CHARS),
    })
}

fn read_object(file: &Path) -> Option<Map<String, Value>> {
    serde_json::from_str::<Value>(&std::fs::read_to_string(file).ok()?)
        .ok()?
        .as_object()
        .cloned()
}

fn settings_path(home: &Path) -> PathBuf {
    // 插件自己把设置写在 <home>/.omp/workflows（workflow-paths.js 的 workflowHomeDir），不看 PI_CONFIG_DIR；
    // 这里跟着它，两边读同一份（和 Electron 版一致）。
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
            if word.encode_utf16().count() > 64 {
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
            if text.encode_utf16().count() > 500 {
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
        // 参考版 workflow-settings.ts:trim() || null —— 空串 / 全空白也归 null，
        // 否则插件读到的是非 null 的空 model id。
        let trimmed = model.as_str().unwrap_or_default().trim();
        semantic.insert(
            "model".into(),
            if model.is_null() || trimmed.is_empty() {
                Value::Null
            } else {
                json!(trimmed)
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

/// run 是否还在占着任务：pending / running 都算在跑（与重启判断一致）。
pub fn run_is_active(run: &Value) -> bool {
    // 继承来的只读历史（owned: false）从不占着任务。
    if run.get("owned").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    matches!(
        run.get("status").and_then(Value::as_str),
        Some("running") | Some("pending")
    )
}

/// TaskState（JSON）里是否还有在跑的 dynamic workflow。
pub fn has_running_workflow(task: &Value) -> bool {
    task.get("workflows")
        .and_then(Value::as_array)
        .is_some_and(|runs| runs.iter().any(run_is_active))
}

/// 托盘 / 任务栏口径：omp 在跑（running / starting），或有 workflow 在跑。
/// 等用户确认（needs_you）由调用方先判成等待，不在这里排除。
pub fn task_running_for_shell(task: &Value) -> bool {
    let status = task.get("status").and_then(Value::as_str);
    matches!(status, Some("running") | Some("starting"))
        // 进程已经退出（stopped / error）时，磁盘上残留的 running 记录不再算数：
        // 参考版的托盘 / 任务栏本来不看 workflows，这道门是加宽之后才需要的。
        || (status != Some("stopped") && status != Some("error") && has_running_workflow(task))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_probe_requires_a_listening_loopback_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = url::Url::parse(&format!("http://127.0.0.1:{port}/?token=x")).unwrap();
        assert!(console_reachable(&url));
        drop(listener);
        assert!(!console_reachable(&url));
    }

    #[test]
    fn console_probe_leaves_non_loopback_urls_alone() {
        let url = url::Url::parse("https://example.com/").unwrap();
        assert!(console_reachable(&url));
    }

    #[test]
    fn running_workflow_counts_as_task_running() {
        let task = json!({
            "status": "idle",
            "workflows": [{ "status": "running" }]
        });
        assert!(run_is_active(&task["workflows"][0]));
        assert!(has_running_workflow(&task));
        assert!(task_running_for_shell(&task));
        // 继承来的只读历史即便状态陈旧也不占任务。
        assert!(!run_is_active(
            &json!({ "status": "running", "owned": false })
        ));
        assert!(!has_running_workflow(&json!({
            "status": "idle",
            "workflows": [{ "status": "running", "owned": false }]
        })));
        assert!(task_running_for_shell(&json!({
            "status": "running",
            "workflows": []
        })));
        // needs_you 优先算等待；这个函数只回答"omp 或 workflow 在不在跑"。
        assert!(task_running_for_shell(&json!({
            "status": "needs_you",
            "workflows": [{ "status": "running" }]
        })));
    }

    #[test]
    fn terminal_tasks_ignore_stale_running_workflows() {
        for status in ["stopped", "error"] {
            let task = json!({
                "status": status,
                "workflows": [{ "status": "running" }]
            });
            assert!(has_running_workflow(&task), "{status}");
            assert!(!task_running_for_shell(&task), "{status}");
        }
    }

    #[test]
    fn paused_or_finished_workflow_is_not_running() {
        for status in ["paused", "completed", "failed", "aborted"] {
            let task = json!({
                "status": "idle",
                "workflows": [{ "status": status }]
            });
            assert!(!has_running_workflow(&task), "{status}");
            assert!(!task_running_for_shell(&task), "{status}");
        }
    }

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
                "model": "local/flash",
                "thinkingLevel": "high",
                "tokenUsage": { "total": 7 },
                "history": [
                    { "role": "user", "kind": "text", "text": "hi", "isError": true },
                    { "role": "nope", "kind": "text", "text": "x" }
                ]
            }],
            "graph": {
                "nodes": [
                    { "id": "n1", "label": "N", "kind": "decision", "model": "local/flash", "thinkingLevel": "high" },
                    { "id": "n1", "label": "dup" }
                ],
                "edges": [{ "from": "n1", "to": "n1", "kind": "loop" }]
            }
        }))
        .unwrap();
        assert_eq!(view["status"], "running");
        assert_eq!(view["phases"], json!(["one"]));
        assert_eq!(view["agents"][0]["status"], "queued");
        assert_eq!(view["agents"][0]["model"], "local/flash");
        assert_eq!(view["agents"][0]["thinkingLevel"], "high");
        assert_eq!(view["agents"][0]["tokens"], 7);
        assert_eq!(view["agents"][0]["history"].as_array().unwrap().len(), 1);
        assert_eq!(view["agents"][0]["history"][0]["isError"], true);
        assert_eq!(view["durationMs"], 2500.0);
        assert_eq!(view["graph"]["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(view["graph"]["nodes"][0]["model"], "local/flash");
        assert_eq!(view["graph"]["nodes"][0]["thinkingLevel"], "high");
        assert_eq!(view["graph"]["edges"][0]["id"], "n1->n1#0");
    }

    #[test]
    fn running_run_without_duration_stays_unknown() {
        let base = json!({
            "runId": "r2",
            "workflowName": "flow",
            "startedAt": "2026-12-11T00:00:00.000Z",
            "updatedAt": "2026-12-11T00:00:05.000Z",
            "status": "running"
        });
        assert!(run_view(&base).unwrap()["durationMs"].is_null());
        let done = json!({
            "runId": "r2",
            "workflowName": "flow",
            "startedAt": "2026-12-11T00:00:00.000Z",
            "updatedAt": "2026-12-11T00:00:05.000Z",
            "completedAt": "2026-12-11T00:00:05.000Z",
            "status": "completed"
        });
        assert_eq!(run_view(&done).unwrap()["durationMs"], 5000.0);
        let explicit = json!({
            "runId": "r2",
            "workflowName": "flow",
            "startedAt": "2026-12-11T00:00:00.000Z",
            "updatedAt": "2026-12-11T00:00:05.000Z",
            "completedAt": "2026-12-11T00:00:05.000Z",
            "durationMs": 0,
            "status": "completed"
        });
        assert_eq!(run_view(&explicit).unwrap()["durationMs"], 0.0);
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
    fn manifest_must_declare_plugin_unless_missing_or_unreadable() {
        assert!(manifest_declares(Some(
            r#"{"dependencies":{"omp-dynamic-workflows":"0.1.0"}}"#
        )));
        assert!(!manifest_declares(Some(r#"{"dependencies":{}}"#)));
        assert!(!manifest_declares(Some(r#"{"name":"omp-plugins"}"#)));
        assert!(manifest_declares(None));
        assert!(manifest_declares(Some("not json")));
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

static RUN_FILES: LazyLock<Mutex<HashMap<String, Arc<RunFileCache>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 终态 run 文件超过这么久没变，就不再每次 stat（改成每 10 轮看一次）。
const STALE_TERMINAL: Duration = Duration::from_secs(5 * 60);
const STALE_CHECK_EVERY: u32 = 10;
const MAX_SESSION_STATES: usize = 64;

/// 一个任务会话的 watcher 状态（参考版 WorkflowWatch 的 #sessionId / #sessionIds / #staleSkips / #last）。
#[derive(Default)]
struct SessionRuns {
    /// 上一次读到的会话头 id；换了就清掉旧链路、run 缓存和 stale 表。
    session_id: Option<String>,
    /// 自己 + `branchOf` + `parentSession` 会话链（最多 64 层）。只用于继承已经结束的历史 run；
    /// 进行中 / paused 的 run 只认精确 owner。
    lineage: Vec<String>,
    /// 链路断在哪个父引用；父文件之后出现时重新解析一次。
    lineage_unresolved: Option<String>,
    /// 终态且长时间没变的 run 文件还剩几轮不 stat。
    stale_skips: HashMap<String, u32>,
    /// 上一次发布出去的列表；会话文件暂时读不出来时沿用，不发布空列表。
    last: Vec<Value>,
    /// 最近一次被任务查询的时间：超过上限时按它淘汰最久没用的（参考版是每个 runner 自己的 Map）。
    last_used: Option<std::time::Instant>,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, SessionRuns>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 同一个会话文件的并发轮询串行化；不同的会话文件按哈希槽位并行，不占全局 SESSIONS 锁。
static SESSION_GATES: [Mutex<()>; 16] = [
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
    Mutex::new(()),
];

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

fn mtime_nanos(metadata: &std::fs::Metadata) -> u128 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}

fn is_terminal_run(view: &Value) -> bool {
    matches!(
        view.get("status").and_then(Value::as_str),
        Some("completed" | "failed" | "aborted")
    )
}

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

/// 会话链：自己 + `branchOf` + `parentSession` 一路往上（最多 64 层，带环检测）。
/// `parentSession` 是路径时直接读；是会话 id（omp 的整会话分叉）时用 resolver 换成文件。
/// 父文件已经被删时，Studio 分叉头的 `branchOf` 仍保留来源会话 id；路径 / 纯 id 形态的
/// `parentSession` 也会从文件名或本身推出 id 留下，供「继承已结束 run 的历史」判断。
/// 读头失败返回 Err，调用方沿用上一次的链路。
pub(crate) struct SessionLineage {
    pub ids: Vec<String>,
    pub unresolved: Option<String>,
}

pub(crate) fn session_lineage(
    header: &crate::features::history::session_header::SessionHeader,
    resolve_session_file: Option<&dyn Fn(&str) -> Option<String>>,
) -> Result<SessionLineage, String> {
    use crate::features::history::session_header::read_session_header;
    let mut ids = vec![header.id.clone()];
    if let Some(branch) = header
        .branch_of
        .as_deref()
        .filter(|branch| !branch.is_empty() && *branch != header.id)
    {
        if !ids.iter().any(|id| id == branch) {
            ids.push(branch.to_string());
        }
    }
    let mut parent = header.parent_session.clone();
    let mut unresolved = None;
    for _ in 0..64 {
        let Some(current) = parent else { break };
        let mut next = read_session_header(Path::new(&current))?;
        if next.is_none() {
            if let Some(resolve) = resolve_session_file {
                if let Some(file) = resolve(&current) {
                    next = read_session_header(Path::new(&file))?;
                }
            }
        }
        let Some(next) = next else {
            let derived = if looks_like_session_id(&current) {
                Some(current.clone())
            } else {
                session_id_from_file_name(Path::new(&current))
            };
            if let Some(id) = derived {
                if !ids.iter().any(|existing| existing == &id) {
                    ids.push(id);
                }
            }
            unresolved = Some(current);
            break;
        };
        if ids.contains(&next.id) {
            break;
        }
        ids.push(next.id.clone());
        parent = next.parent_session.clone();
    }
    Ok(SessionLineage { ids, unresolved })
}

fn missing_parent_is_available(
    reference: &str,
    resolve_session_file: Option<&dyn Fn(&str) -> Option<String>>,
) -> bool {
    use crate::features::history::session_header::read_session_header;
    if read_session_header(Path::new(reference))
        .ok()
        .flatten()
        .is_some()
    {
        return true;
    }
    resolve_session_file
        .and_then(|resolve| resolve(reference))
        .is_some_and(|file| {
            read_session_header(Path::new(&file))
                .ok()
                .flatten()
                .is_some()
        })
}

fn looks_like_session_id(text: &str) -> bool {
    text.len() >= 8 && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn session_id_for_file(file: &str) -> Option<String> {
    match crate::features::history::session_header::read_session_header(Path::new(file)) {
        Ok(Some(header)) => Some(header.id),
        _ => session_id_from_file_name(Path::new(file)),
    }
}

/// 一个任务自己的会话 id：当前会话文件 + 回溯留下的旧文件（`leftSessionFiles`）。
/// 文件已被删时退回文件名尾段的会话 id。
pub fn task_session_ids(current: Option<&str>, left_files: &[String]) -> Vec<String> {
    let mut ids = Vec::new();
    let mut add = |file: &str| {
        if let Some(id) = session_id_for_file(file) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    };
    if let Some(current) = current {
        add(current);
    }
    for file in left_files {
        add(file);
    }
    ids
}

fn is_inheritable_history_run(view: &Value) -> bool {
    matches!(
        view.get("status").and_then(Value::as_str),
        Some("completed" | "failed" | "aborted")
    )
}

/// 这条 run 对当前 task 是否可见：
/// - owner 就是本任务当前的精确会话 id：始终可见，`owned: true`；
/// - owner 是祖先会话：只继承已经结束的历史，`owned: false`；进行中 / paused 的 run
///   只归真正负责它的那个会话，绝不因 fork 出现在子会话里。
fn run_visible(owner: &str, view: &Value, exact_owner: &str, lineage: &[String]) -> bool {
    owner == exact_owner
        || (lineage.iter().any(|id| id == owner) && is_inheritable_history_run(view))
}

/// 输出给界面的 run 视图：按当前精确 owner 标 `owned`，并把没有活租约的陈旧
/// `running` 记录按 paused/interrupted 展示，避免死进程的 run 继续算“运行中”。
fn decorate_run_view(mut view: Value, owned: bool, path: &Path) -> Value {
    if let Some(object) = view.as_object_mut() {
        object.insert("owned".into(), Value::Bool(owned));
        if object.get("status").and_then(Value::as_str) == Some("running")
            && !run_lock_is_live(path)
        {
            object.insert("status".into(), json!("paused"));
            object.insert("pauseReason".into(), json!("interrupted"));
        }
    }
    view
}

fn insert_cached_run(
    runs: &mut HashMap<String, Value>,
    cached: &RunFileCache,
    exact_owner: &str,
    path: &Path,
) {
    let owned = cached.owner == exact_owner;
    runs.insert(
        cached.run_id.clone(),
        decorate_run_view(cached.view.clone(), owned, path),
    );
}

fn workflow_run_session_id(value: &Value) -> Option<&str> {
    value.get("sessionId").and_then(Value::as_str)
}

/// omp 的会话文件在第一条回复落盘前还不存在（`read_session_header` 返回 None），
/// 但 runner 已经拿到 `<时间戳>_<会话 id>.jsonl` 路径；文件名尾段就是会话 id，
/// 用它先把刚开始的后台 workflow run 接上，别等第一次落盘后右栏才出现。
fn session_id_from_file_name(file: &Path) -> Option<String> {
    let stem = file.file_stem()?.to_str()?;
    let (_, id) = stem.rsplit_once('_')?;
    (id.len() >= 8 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| id.to_string())
}

/// 一个任务会话（含 fork 的父会话链）的 workflow run 记录；面板数据源。
/// 精确 owner 的活动 run + 祖先终态历史（`owned: false`）。
pub fn runs_for(
    cwd: &str,
    session_file: Option<&str>,
    resolve_session_file: Option<&dyn Fn(&str) -> Option<String>>,
    home: &Path,
    agent_dir: &Path,
) -> Vec<Value> {
    let Some(file) = session_file else {
        return Vec::new();
    };
    let gate_slot = {
        let mut hasher = DefaultHasher::new();
        file.hash(&mut hasher);
        (hasher.finish() as usize) % SESSION_GATES.len()
    };
    let _session_gate = SESSION_GATES[gate_slot].lock();
    let mut state = SESSIONS.lock().remove(file).unwrap_or_default();
    let views = runs_for_session(cwd, file, resolve_session_file, home, agent_dir, &mut state);
    state.last = views.clone();
    state.last_used = Some(std::time::Instant::now());
    let mut sessions = SESSIONS.lock();
    if sessions.len() >= MAX_SESSION_STATES {
        let mut by_age: Vec<(String, Option<std::time::Instant>)> = sessions
            .iter()
            .map(|(key, value)| (key.clone(), value.last_used))
            .collect();
        by_age.sort_by_key(|(_, at)| *at);
        for (key, _) in by_age
            .into_iter()
            .take(sessions.len() - MAX_SESSION_STATES + 1)
        {
            sessions.remove(&key);
        }
    }
    sessions.insert(file.to_string(), state);
    views
}

fn runs_for_session(
    cwd: &str,
    file: &str,
    resolve_session_file: Option<&dyn Fn(&str) -> Option<String>>,
    home: &Path,
    agent_dir: &Path,
    state: &mut SessionRuns,
) -> Vec<Value> {
    match crate::features::history::session_header::read_session_header(Path::new(file)) {
        Ok(Some(header)) => {
            if state.session_id.as_deref() != Some(header.id.as_str()) {
                // 换了会话（回溯 / 恢复 / 分叉）：上一段的链路和 run 都不算数。
                state.session_id = Some(header.id.clone());
                state.lineage.clear();
                state.lineage_unresolved = None;
                state.stale_skips.clear();
                state.last.clear();
            }
            // `parentSession` 在分叉时写一次：同一个会话文件只解析一次（和参考版一样），
            // 不在每秒的轮询里重复扫会话索引；之前缺失的父文件恢复后再解析一次。
            let lineage_available = state
                .lineage_unresolved
                .as_deref()
                .is_some_and(|reference| {
                    missing_parent_is_available(reference, resolve_session_file)
                });
            if state.lineage.is_empty() || lineage_available {
                match session_lineage(&header, resolve_session_file) {
                    Ok(lineage) => {
                        state.lineage = lineage.ids;
                        state.lineage_unresolved = lineage.unresolved;
                    }
                    Err(error) => {
                        log::warn!("reading the workflow session lineage failed: {error}");
                        return state.last.clone();
                    }
                }
            }
        }
        Ok(None) => {
            let Some(id) = session_id_from_file_name(Path::new(file)) else {
                // 会话文件没了 / 还没有头：清空面板，别把上一段会话的 run 一直挂着。
                state.session_id = None;
                state.lineage.clear();
                state.lineage_unresolved = None;
                state.stale_skips.clear();
                state.last.clear();
                return Vec::new();
            };
            if state.session_id.as_deref() != Some(id.as_str()) {
                state.session_id = Some(id.clone());
                state.lineage.clear();
                state.lineage_unresolved = None;
                state.stale_skips.clear();
                state.last.clear();
            }
            if state.lineage.is_empty() {
                state.lineage.push(id);
            }
        }
        Err(error) => {
            log::warn!("reading session header for workflow runs failed: {error}");
            if state.lineage.is_empty() {
                return state.last.clone();
            }
        }
    }
    let ids = state.lineage.clone();
    let exact_owner = state.session_id.clone().unwrap_or_default();
    let stale = &mut state.stale_skips;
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
    let now = now_nanos();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut listed: Vec<PathBuf> = Vec::new();
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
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
            candidates.push((path.to_string_lossy().to_string(), path));
        }
    }
    // 全局 run 缓存只在锁内做瞬时快照和更新；目录遍历、stat、读文件和 JSON 解析全在锁外，
    // 避免一个慢项目阻塞所有任务的 workflow 轮询。
    let cached_entries: Vec<Option<Arc<RunFileCache>>> = {
        let cache = RUN_FILES.lock();
        candidates
            .iter()
            .map(|(file_key, _)| cache.get(file_key).cloned())
            .collect()
    };
    let mut runs: HashMap<String, Value> = HashMap::new();
    let mut updates: Vec<(String, Option<Arc<RunFileCache>>)> = Vec::new();
    for ((file_key, path), cached) in candidates.into_iter().zip(cached_entries) {
        let cached_visible = cached
            .as_ref()
            .is_some_and(|cached| run_visible(&cached.owner, &cached.view, &exact_owner, &ids));
        let stale_terminal = cached_visible
            && cached.as_ref().is_some_and(|cached| {
                is_terminal_run(&cached.view)
                    && now.saturating_sub(cached.mtime_nanos) > STALE_TERMINAL.as_nanos()
            });
        if stale_terminal {
            // 终态且长时间没变：连 stat 都省掉，每 10 轮才看一次。
            let skips = stale.get(&file_key).copied().unwrap_or(0);
            if skips > 0 {
                stale.insert(file_key.clone(), skips - 1);
                if let Some(cached) = &cached {
                    insert_cached_run(&mut runs, cached, &exact_owner, &path);
                }
                continue;
            }
        }
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                // stat 失败：这一轮跳过，下一次重试；有旧快照就继续显示。
                if cached_visible {
                    if let Some(cached) = &cached {
                        insert_cached_run(&mut runs, cached, &exact_owner, &path);
                    }
                }
                continue;
            }
        };
        let mtime = mtime_nanos(&metadata);
        let size = metadata.len();
        if let Some(cached) = &cached {
            if cached.mtime_nanos == mtime && cached.size == size {
                if cached_visible {
                    insert_cached_run(&mut runs, cached, &exact_owner, &path);
                    if is_terminal_run(&cached.view)
                        && now.saturating_sub(mtime) > STALE_TERMINAL.as_nanos()
                    {
                        stale.insert(file_key.clone(), STALE_CHECK_EVERY - 1);
                    } else {
                        stale.remove(&file_key);
                    }
                } else {
                    // 其他会话的 run（或不属于本会话的活动 run）继续留在全局缓存里，只清理本会话的 stale 标记。
                    stale.remove(&file_key);
                }
                continue;
            }
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => {
                if cached_visible {
                    if let Some(cached) = &cached {
                        insert_cached_run(&mut runs, cached, &exact_owner, &path);
                    }
                }
                continue;
            }
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => {
                // 写到一半：保留上一次的好快照，下一轮（mtime 变了）再试。
                if cached_visible {
                    if let Some(cached) = &cached {
                        insert_cached_run(&mut runs, cached, &exact_owner, &path);
                    }
                }
                continue;
            }
        };
        let owner = match workflow_run_session_id(&value) {
            Some(owner) => owner.to_string(),
            None => {
                updates.push((file_key.clone(), None));
                stale.remove(&file_key);
                continue;
            }
        };
        match run_view(&value) {
            Some(view) => {
                let run_id = view
                    .get("runId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let visible = run_visible(&owner, &view, &exact_owner, &ids);
                let owned = owner == exact_owner;
                let terminal =
                    is_terminal_run(&view) && now.saturating_sub(mtime) > STALE_TERMINAL.as_nanos();
                updates.push((
                    file_key.clone(),
                    Some(Arc::new(RunFileCache {
                        mtime_nanos: mtime,
                        size,
                        owner,
                        run_id: run_id.clone(),
                        view: view.clone(),
                    })),
                ));
                if visible {
                    if terminal {
                        stale.insert(file_key, STALE_CHECK_EVERY - 1);
                    } else {
                        stale.remove(&file_key);
                    }
                    runs.insert(run_id, decorate_run_view(view, owned, &path));
                } else {
                    stale.remove(&file_key);
                }
            }
            None => {
                // 合法 JSON 但不是 run 记录（可能是半写形状）：保留旧快照，mtime 不留，下一次重读。
                if cached_visible {
                    if let Some(cached) = &cached {
                        insert_cached_run(&mut runs, cached, &exact_owner, &path);
                    }
                }
            }
        }
    }
    {
        let mut cache = RUN_FILES.lock();
        for (file_key, update) in updates {
            match update {
                Some(entry) => {
                    cache.insert(file_key, entry);
                }
                None => {
                    cache.remove(&file_key);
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
            // 只淘汰最旧的，不整体清空：清空会让下一轮把所有 run 文件重读一遍。
            let mut by_age: Vec<(String, u128)> = cache
                .iter()
                .map(|(key, value)| (key.clone(), value.mtime_nanos))
                .collect();
            by_age.sort_by_key(|(_, mtime)| *mtime);
            for (key, _) in by_age.into_iter().take(cache.len() - 4096) {
                cache.remove(&key);
            }
        }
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
    views
}

/// run 的跨进程租约文件（`<runId>.lock`）里是不是还记着一个活着的进程。
/// 只做只读检查：陈旧 `running` 记录不能继续算“运行中”。
fn run_lock_is_live(file: &Path) -> bool {
    let lock = file.with_extension("lock");
    let Ok(text) = std::fs::read_to_string(lock) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    value
        .get("pid")
        .and_then(Value::as_i64)
        .is_some_and(process_alive)
}

fn project_run_dirs(cwd: &str, home: &Path, agent_dir: &Path) -> Vec<PathBuf> {
    let key = project_key(cwd);
    agent_workflow_roots(home, agent_dir)
        .into_iter()
        .map(|root| {
            root.join("workflows")
                .join("projects")
                .join(&key)
                .join("runs")
        })
        .collect()
}

/// 一个仍在对旧 owner 负责的活动 run（只读扫描；Rust 绝不改写 `~/.omp` 的 run 记录）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedActiveRun {
    pub run_id: String,
    pub owner_session_id: String,
    pub status: String,
}

/// 扫描项目 run 目录里属于 `owner_ids` 且状态为 running / pending / paused 的记录。
/// 归属转移由插件 `/workflows adopt` 落盘，这里只负责发现候选。
pub fn active_runs_owned_by(
    cwd: &str,
    owner_ids: &[String],
    home: &Path,
    agent_dir: &Path,
) -> Vec<OwnedActiveRun> {
    if owner_ids.is_empty() {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in project_run_dirs(cwd, home, agent_dir) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let key = path.to_string_lossy().to_string();
            if !seen.insert(key) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let Some(owner) = workflow_run_session_id(&value) else {
                continue;
            };
            if !owner_ids.iter().any(|id| id == owner) {
                continue;
            }
            let Some(status) = value.get("status").and_then(Value::as_str) else {
                continue;
            };
            if !matches!(status, "running" | "pending" | "paused") {
                continue;
            }
            let Some(run_id) = value.get("runId").and_then(Value::as_str) else {
                continue;
            };
            if run_id.is_empty() {
                continue;
            }
            out.push(OwnedActiveRun {
                run_id: run_id.to_string(),
                owner_session_id: owner.to_string(),
                status: status.to_string(),
            });
        }
    }
    out.sort_by(|a, b| {
        a.run_id
            .cmp(&b.run_id)
            .then_with(|| a.owner_session_id.cmp(&b.owner_session_id))
    });
    out.dedup_by(|a, b| a.run_id == b.run_id && a.owner_session_id == b.owner_session_id);
    out
}

/// 一个 run 记录当前的 owner 会话 id（只读；旧记录没有 sessionId 时返回 None）。
pub fn run_owner_session(cwd: &str, run_id: &str, home: &Path, agent_dir: &Path) -> Option<String> {
    if run_id.is_empty()
        || run_id.len() > 200
        || !run_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return None;
    }
    let file_name = format!("{run_id}.json");
    for dir in project_run_dirs(cwd, home, agent_dir) {
        let path = dir.join(&file_name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if value.get("runId").and_then(Value::as_str) != Some(run_id) {
            continue;
        }
        if let Some(owner) = workflow_run_session_id(&value) {
            return Some(owner.to_string());
        }
        return None;
    }
    None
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
                        "thinkingLevel": text(agent.get("thinkingLevel")),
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
        // 和 shared/workflows.ts 一致：只有已完成（completedAt）才用 updatedAt - startedAt；
        // 进行中的 run 没有显式时长时是 null，不是“已经跑了多久”。
        value.get("completedAt").and_then(Value::as_str)?;
        let start = chrono::DateTime::parse_from_rfc3339(&started_at)
            .ok()?
            .timestamp_millis();
        let end = chrono::DateTime::parse_from_rfc3339(&updated_at)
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
                "model": text(node.get("model")),
                "thinkingLevel": text(node.get("thinkingLevel")),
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

#[cfg(test)]
mod run_tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn scratch() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-workflows-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn session_line(id: &str, cwd: &str, parent: Option<&str>) -> String {
        let mut value = json!({
            "type": "session",
            "version": 3,
            "id": id,
            "cwd": cwd,
            "timestamp": "2026-01-01T00:00:00.000Z",
        });
        if let Some(parent) = parent {
            value["parentSession"] = json!(parent);
        }
        format!("{value}\n")
    }

    fn run_record(run_id: &str, session_id: Option<&str>, status: &str) -> String {
        let mut value = json!({
            "runId": run_id,
            "workflowName": "demo",
            "startedAt": "2026-01-01T00:00:00.000Z",
            "status": status,
        });
        if let Some(session_id) = session_id {
            value["sessionId"] = json!(session_id);
        }
        value.to_string()
    }

    fn runs_dir(home: &Path, cwd: &str) -> PathBuf {
        home.join(".omp")
            .join("workflows")
            .join("projects")
            .join(project_key(cwd))
            .join("runs")
    }

    fn run_ids(runs: &[Value]) -> Vec<String> {
        let mut ids: Vec<String> = runs
            .iter()
            .filter_map(|run| run.get("runId").and_then(Value::as_str).map(str::to_owned))
            .collect();
        ids.sort();
        ids
    }

    fn run_by_id<'a>(runs: &'a [Value], id: &str) -> &'a Value {
        runs.iter()
            .find(|run| run.get("runId").and_then(Value::as_str) == Some(id))
            .unwrap_or_else(|| panic!("missing run {id}"))
    }

    fn write_live_lock(runs: &Path, run_id: &str, pid: u32) {
        let path = runs.join(format!("{run_id}.lock"));
        std::fs::write(
            path,
            json!({ "runId": run_id, "pid": pid, "runPath": runs.join(format!("{run_id}.json")) })
                .to_string(),
        )
        .unwrap();
    }

    fn age_file(file: &Path, duration: Duration) {
        let when = SystemTime::now().checked_sub(duration).unwrap();
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    /// 一个会话文件 + 工作流 run 目录；`runs` 里已经写好记录。
    fn setup(dir: &Path, cwd: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let home = dir.join("home");
        let agent = dir.join("agent");
        std::fs::create_dir_all(&home).unwrap();
        let sessions = agent.join("sessions").join("bucket");
        std::fs::create_dir_all(&sessions).unwrap();
        let runs = runs_dir(&home, cwd);
        std::fs::create_dir_all(&runs).unwrap();
        (home, agent, sessions, runs)
    }

    #[test]
    fn parents_terminal_runs_are_followed_through_session_ids() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let parent = sessions.join("parent.jsonl");
        let child = sessions.join("child.jsonl");
        std::fs::write(&parent, session_line("parent", cwd, None)).unwrap();
        // 整会话分叉把 parentSession 写成会话 id，而不是文件路径。
        std::fs::write(&child, session_line("child", cwd, Some("parent"))).unwrap();
        std::fs::write(
            runs.join("parent-done.json"),
            run_record("parent-done", Some("parent"), "completed"),
        )
        .unwrap();
        // 父会话进行中的 workflow 只归父会话负责，fork 出来的子会话不能同时负责。
        std::fs::write(
            runs.join("parent-active.json"),
            run_record("parent-active", Some("parent"), "running"),
        )
        .unwrap();
        std::fs::write(
            runs.join("child.json"),
            run_record("child-run", Some("child"), "running"),
        )
        .unwrap();
        std::fs::write(
            runs.join("stranger.json"),
            run_record("stranger-run", Some("stranger"), "running"),
        )
        .unwrap();
        std::fs::write(
            runs.join("legacy.json"),
            run_record("legacy-run", None, "running"),
        )
        .unwrap();

        let child = child.to_string_lossy().into_owned();
        let parent_file = parent.to_string_lossy().into_owned();
        let resolve =
            |id: &str| -> Option<String> { (id == "parent").then(|| parent_file.clone()) };
        let resolver: &dyn Fn(&str) -> Option<String> = &resolve;
        let visible = runs_for(cwd, Some(child.as_str()), Some(resolver), &home, &agent);
        assert_eq!(run_ids(&visible), ["child-run", "parent-done"]);
        assert_eq!(run_by_id(&visible, "child-run")["owned"], true);
        assert_eq!(run_by_id(&visible, "parent-done")["owned"], false);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parents_terminal_runs_are_followed_through_session_paths() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let parent = sessions.join("parent.jsonl");
        let child = sessions.join("child.jsonl");
        std::fs::write(&parent, session_line("parent", cwd, None)).unwrap();
        let parent_path = parent.to_string_lossy().into_owned();
        std::fs::write(
            &child,
            session_line("child", cwd, Some(parent_path.as_str())),
        )
        .unwrap();
        std::fs::write(
            runs.join("parent-done.json"),
            run_record("parent-done", Some("parent"), "completed"),
        )
        .unwrap();
        std::fs::write(
            runs.join("parent-active.json"),
            run_record("parent-active", Some("parent"), "running"),
        )
        .unwrap();
        std::fs::write(
            runs.join("child.json"),
            run_record("child-run", Some("child"), "running"),
        )
        .unwrap();
        std::fs::write(
            runs.join("stranger.json"),
            run_record("stranger-run", Some("stranger"), "running"),
        )
        .unwrap();
        std::fs::write(
            runs.join("legacy.json"),
            run_record("legacy-run", None, "running"),
        )
        .unwrap();

        let child = child.to_string_lossy().into_owned();
        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["child-run", "parent-done"]);
        assert_eq!(run_by_id(&visible, "child-run")["owned"], true);
        assert_eq!(run_by_id(&visible, "parent-done")["owned"], false);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rewind_does_not_make_the_old_session_a_co_owner() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let old = sessions.join("old.jsonl");
        let current = sessions.join("current.jsonl");
        let old_path = old.to_string_lossy().into_owned();
        std::fs::write(&old, session_line("old-session", cwd, None)).unwrap();
        // omp 19.2 回溯换文件：新文件的 parentSession 是旧文件路径。
        std::fs::write(
            &current,
            session_line("current-session", cwd, Some(old_path.as_str())),
        )
        .unwrap();
        std::fs::write(
            runs.join("old-run.json"),
            run_record("old-run", Some("old-session"), "running"),
        )
        .unwrap();
        let old_done = runs.join("old-done.json");
        std::fs::write(
            &old_done,
            run_record("old-done", Some("old-session"), "failed"),
        )
        .unwrap();
        write_live_lock(&runs, "old-run", std::process::id());
        let current_path = current.to_string_lossy().into_owned();
        // 旧文件的进行中 run 不再由当前会话假称拥有；终态历史（包括 failed）只读继承。
        let visible = runs_for(cwd, Some(current_path.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["old-done"]);
        assert_eq!(run_by_id(&visible, "old-done")["owned"], false);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn branch_of_keeps_terminal_parent_history_visible_after_parent_file_is_deleted() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let child = sessions.join("child.jsonl");
        let parent_path = sessions.join("deleted-parent.jsonl");
        let parent_path = parent_path.to_string_lossy().into_owned();
        let mut header = json!({
            "type": "session",
            "version": 3,
            "id": "child",
            "cwd": cwd,
            "timestamp": "2026-01-01T00:00:00.000Z",
            "parentSession": parent_path,
            "branchOf": "deleted-parent",
        });
        std::fs::write(&child, format!("{header}\n")).unwrap();
        header["id"] = json!("unused");
        std::fs::write(
            runs.join("parent-done.json"),
            run_record("parent-done", Some("deleted-parent"), "completed"),
        )
        .unwrap();
        std::fs::write(
            runs.join("parent-running.json"),
            run_record("parent-running", Some("deleted-parent"), "running"),
        )
        .unwrap();
        let child = child.to_string_lossy().into_owned();
        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["parent-done"]);
        assert_eq!(run_by_id(&visible, "parent-done")["owned"], false);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_parent_path_and_live_lease_are_handled() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let child = sessions.join("child.jsonl");
        let parent_path = "2026-01-01T00-00-00-000Z_parent-session-id.jsonl";
        std::fs::write(
            &child,
            session_line("child-session-id", cwd, Some(parent_path)),
        )
        .unwrap();
        std::fs::write(
            runs.join("parent-done.json"),
            run_record("parent-done", Some("parent-session-id"), "completed"),
        )
        .unwrap();
        std::fs::write(
            runs.join("child-live.json"),
            run_record("child-live", Some("child-session-id"), "running"),
        )
        .unwrap();
        let child = child.to_string_lossy().into_owned();
        // 没有 lock 的 running 记录视为陈旧暂停，不算运行中。
        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["child-live", "parent-done"]);
        assert_eq!(run_by_id(&visible, "child-live")["status"], "paused");
        assert_eq!(run_by_id(&visible, "child-live")["owned"], true);
        assert_eq!(run_by_id(&visible, "parent-done")["owned"], false);

        write_live_lock(&runs, "child-live", std::process::id());
        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_by_id(&visible, "child-live")["status"], "running");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn active_runs_scan_is_read_only_and_skips_terminal_history() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, _sessions, runs) = setup(&dir, cwd);
        let running = runs.join("run-a.json");
        std::fs::write(&running, run_record("run-a", Some("owner-a"), "running")).unwrap();
        let before = std::fs::read_to_string(&running).unwrap();
        std::fs::write(
            runs.join("run-b.json"),
            run_record("run-b", Some("owner-a"), "paused"),
        )
        .unwrap();
        std::fs::write(
            runs.join("run-done.json"),
            run_record("run-done", Some("owner-a"), "completed"),
        )
        .unwrap();
        std::fs::write(
            runs.join("run-other.json"),
            run_record("run-other", Some("owner-b"), "running"),
        )
        .unwrap();
        let active = active_runs_owned_by(cwd, &["owner-a".to_string()], &home, &agent);
        assert_eq!(
            active
                .iter()
                .map(|run| run.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-a", "run-b"]
        );
        assert_eq!(active[0].owner_session_id, "owner-a");
        // 只读扫描绝不改写插件拥有的 run JSON。
        assert_eq!(std::fs::read_to_string(&running).unwrap(), before);
        assert_eq!(
            run_owner_session(cwd, "run-a", &home, &agent).as_deref(),
            Some("owner-a")
        );
        assert_eq!(run_owner_session(cwd, "missing", &home, &agent), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restored_parent_file_refreshes_lineage_for_grandparent_history() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let middle = sessions.join("2026-01-01T00-00-00-000Z_middle-session-id.jsonl");
        let middle_path = middle.to_string_lossy().into_owned();
        let child = sessions.join("child.jsonl");
        std::fs::write(
            &child,
            session_line("child-id", cwd, Some(middle_path.as_str())),
        )
        .unwrap();
        std::fs::write(
            runs.join("grand.json"),
            run_record("grand-run", Some("grand-session-id"), "completed"),
        )
        .unwrap();
        let child = child.to_string_lossy().into_owned();
        // 中间父文件还缺失：链路只能推出 middle-session-id，看不到祖父终态历史。
        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert!(visible.is_empty());
        // 父文件恢复后重新解析链路，祖父终态 run 以只读历史出现。
        std::fs::write(
            &middle,
            session_line("middle-session-id", cwd, Some("grand-session-id")),
        )
        .unwrap();
        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["grand-run"]);
        assert_eq!(run_by_id(&visible, "grand-run")["owned"], false);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clears_the_snapshot_when_the_session_disappears_or_loses_its_header() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let child = sessions.join("child.jsonl");
        std::fs::write(&child, session_line("child", cwd, None)).unwrap();
        std::fs::write(
            runs.join("child.json"),
            run_record("child-run", Some("child"), "running"),
        )
        .unwrap();
        let child = child.to_string_lossy().into_owned();

        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["child-run"]);
        // 会话没了：不发布旧列表。
        assert!(runs_for(cwd, None, None, &home, &agent).is_empty());
        // 文件还在但头没了：面板清空，别把上一段会话的 run 挂着。
        std::fs::write(&child, "").unwrap();
        assert!(runs_for(cwd, Some(child.as_str()), None, &home, &agent).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn run_cache_keeps_other_sessions_entries() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let session_a = sessions.join("a.jsonl");
        let session_b = sessions.join("b.jsonl");
        std::fs::write(&session_a, session_line("session-a", cwd, None)).unwrap();
        std::fs::write(&session_b, session_line("session-b", cwd, None)).unwrap();
        let run_a = runs.join("a.json");
        let run_b = runs.join("b.json");
        std::fs::write(&run_a, run_record("run-a", Some("session-a"), "running")).unwrap();
        std::fs::write(&run_b, run_record("run-b", Some("session-b"), "running")).unwrap();
        let a = session_a.to_string_lossy().into_owned();
        let b = session_b.to_string_lossy().into_owned();
        let b_key = run_b.to_string_lossy().into_owned();

        assert_eq!(
            run_ids(&runs_for(cwd, Some(a.as_str()), None, &home, &agent)),
            ["run-a"]
        );
        assert_eq!(
            run_ids(&runs_for(cwd, Some(b.as_str()), None, &home, &agent)),
            ["run-b"]
        );
        assert!(RUN_FILES.lock().contains_key(&b_key));
        // 再轮询会话 A 不能把会话 B 的缓存删掉，否则每次轮询都要重读/重解析 B 的 run 文件。
        assert_eq!(
            run_ids(&runs_for(cwd, Some(a.as_str()), None, &home, &agent)),
            ["run-a"]
        );
        assert!(RUN_FILES.lock().contains_key(&b_key));
        assert_eq!(
            run_ids(&runs_for(cwd, Some(b.as_str()), None, &home, &agent)),
            ["run-b"]
        );
        RUN_FILES.lock().remove(&b_key);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stale_terminal_runs_skip_stat_until_the_next_check() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let child_file = sessions.join("child.jsonl");
        std::fs::write(&child_file, session_line("child", cwd, None)).unwrap();
        let run = runs.join("run.json");
        std::fs::write(&run, run_record("r1", Some("child"), "completed")).unwrap();
        age_file(&run, Duration::from_secs(10 * 60));
        let child = child_file.to_string_lossy().into_owned();
        let file_key = run.to_string_lossy().into_owned();

        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["r1"]);
        assert_eq!(
            SESSIONS
                .lock()
                .get(&child)
                .and_then(|state| state.stale_skips.get(&file_key).copied()),
            Some(STALE_CHECK_EVERY - 1)
        );

        // 文件换了内容但终态文件还在跳过期：前 9 轮拿缓存，第 10 轮才重新 stat。
        std::fs::write(&run, run_record("r2-long", Some("child"), "completed")).unwrap();
        for _ in 0..(STALE_CHECK_EVERY - 1) {
            let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
            assert_eq!(run_ids(&visible), ["r1"]);
        }
        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["r2-long"]);
        // 新 mtime 不旧：又回到每次 stat。
        assert_eq!(
            SESSIONS
                .lock()
                .get(&child)
                .and_then(|state| state.stale_skips.get(&file_key).copied()),
            None
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn running_runs_are_reread_without_stale_skips() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let child_file = sessions.join("child.jsonl");
        std::fs::write(&child_file, session_line("child", cwd, None)).unwrap();
        let run = runs.join("run.json");
        std::fs::write(&run, run_record("r1", Some("child"), "running")).unwrap();
        age_file(&run, Duration::from_secs(10 * 60));
        let child = child_file.to_string_lossy().into_owned();

        assert_eq!(
            run_ids(&runs_for(cwd, Some(child.as_str()), None, &home, &agent)),
            ["r1"]
        );
        std::fs::write(&run, run_record("r2-long", Some("child"), "running")).unwrap();
        // 非终态不跳过 stat：下一轮就换成新快照。
        assert_eq!(
            run_ids(&runs_for(cwd, Some(child.as_str()), None, &home, &agent)),
            ["r2-long"]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn session_id_changes_reset_lineage_and_stale_maps() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let child_file = sessions.join("child.jsonl");
        std::fs::write(&child_file, session_line("child", cwd, None)).unwrap();
        std::fs::write(
            runs.join("child.json"),
            run_record("child-run", Some("child"), "completed"),
        )
        .unwrap();
        age_file(&runs.join("child.json"), Duration::from_secs(10 * 60));
        let child = child_file.to_string_lossy().into_owned();
        assert_eq!(
            run_ids(&runs_for(cwd, Some(child.as_str()), None, &home, &agent)),
            ["child-run"]
        );

        // 同一个文件换成了另一个会话：上一段的 run、链路和 stale 表都不算数。
        std::fs::write(&child_file, session_line("other", cwd, None)).unwrap();
        std::fs::write(
            runs.join("other.json"),
            run_record("other-run", Some("other"), "running"),
        )
        .unwrap();
        let visible = runs_for(cwd, Some(child.as_str()), None, &home, &agent);
        assert_eq!(run_ids(&visible), ["other-run"]);
        let sessions = SESSIONS.lock();
        let state = sessions.get(&child).unwrap();
        assert_eq!(state.session_id.as_deref(), Some("other"));
        assert_eq!(state.lineage, vec!["other".to_string()]);
        assert!(state.stale_skips.is_empty());
        drop(sessions);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_session_file_matches_the_filename_session_id() {
        let dir = scratch();
        let cwd = "C:/work/project";
        let (home, agent, sessions, runs) = setup(&dir, cwd);
        let id = "01a27a24-4ba1-7694-9986-4c936b4c56b7";
        // 后台 workflow 在第一轮回复落盘前就启动：会话文件还不存在。
        let pending = sessions.join(format!("2026-12-15T14-38-48-737Z_{id}.jsonl"));
        assert!(!pending.exists());
        std::fs::write(
            runs.join("pending.json"),
            run_record("pending-run", Some(id), "running"),
        )
        .unwrap();
        let visible = runs_for(
            cwd,
            Some(pending.to_string_lossy().as_ref()),
            None,
            &home,
            &agent,
        );
        assert_eq!(run_ids(&visible), ["pending-run"]);
        let sessions = SESSIONS.lock();
        let state = sessions
            .get(&pending.to_string_lossy().to_string())
            .unwrap();
        assert_eq!(state.session_id.as_deref(), Some(id));
        assert_eq!(state.lineage, vec![id.to_string()]);
        drop(sessions);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn session_id_reads_past_the_title_slot() {
        let dir = scratch();
        let file = dir.join("title-first.jsonl");
        std::fs::write(
            &file,
            format!(
                "{{\"type\":\"title\",\"v\":1,\"title\":\"\",\"pad\":\"\"}}\n{}",
                session_line(
                    "01a1696b-1d2c-73af-bcda-19c01b3c44e3",
                    "C:/work/project",
                    None
                )
            ),
        )
        .unwrap();
        assert_eq!(
            session_id(&file).as_deref(),
            Some("01a1696b-1d2c-73af-bcda-19c01b3c44e3")
        );
        std::fs::write(&file, "{\"type\":\"title\"}\n").unwrap();
        assert!(session_id(&file).is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn project_semantic_block_replaces_the_global_one() {
        let global = normalize_file(Some(
            &json!({"semanticTrigger": {"model": "m", "threshold": 0.5}}),
        ));
        let project = normalize_file(Some(&json!({"semanticTrigger": {"threshold": 0.7}})));
        let merged = merge(global, project);
        assert!(merged["semanticModel"].is_null());
        assert_eq!(merged["semanticThreshold"], 0.7);
    }

    #[test]
    fn project_without_a_block_keeps_the_global_one() {
        let global = normalize_file(Some(&json!({
            "semanticTrigger": {"model": "m", "threshold": 0.5},
            "keywordTriggerEnabled": false,
        })));
        let project = normalize_file(Some(&json!({"triggerMode": "hybrid"})));
        let merged = merge(global, project);
        assert_eq!(merged["semanticModel"], "m");
        assert_eq!(merged["semanticThreshold"], 0.5);
        assert_eq!(merged["enabled"], false);
        assert_eq!(merged["mode"], "hybrid");
    }

    #[test]
    fn project_heuristic_block_with_only_action_signals_shadows_the_global_min_chars() {
        let global = normalize_file(Some(&json!({"heuristicTrigger": {"minChars": 123}})));
        let project = normalize_file(Some(&json!({"heuristicTrigger": {"minActionSignals": 5}})));
        let merged = merge(global, project);
        assert_eq!(merged["heuristicMinChars"], DEFAULT_HEURISTIC_MIN_CHARS);
    }

    #[test]
    fn non_string_project_semantic_model_keeps_the_global_one() {
        let global = normalize_file(Some(&json!({"semanticTrigger": {"model": "m"}})));
        let project = normalize_file(Some(&json!({"semanticTrigger": {"model": 3}})));
        let merged = merge(global, project);
        assert_eq!(merged["semanticModel"], "m");
    }

    #[test]
    fn empty_semantic_model_patch_writes_null() {
        let raw = serde_json::from_value(json!({})).unwrap();
        let patch = json!({ "semanticModel": "  " });
        let merged = apply_patch(raw, patch.as_object().unwrap());
        assert!(merged["semanticTrigger"]["model"].is_null());
    }

    #[test]
    fn trigger_settings_length_uses_utf16_units() {
        assert!(validate_patch(&json!({"words": ["字".repeat(64)]})).is_ok());
        assert!(validate_patch(&json!({"words": ["字".repeat(65)]})).is_err());
        assert!(validate_patch(&json!({"semanticModel": "模".repeat(500)})).is_ok());
        assert!(validate_patch(&json!({"semanticModel": "模".repeat(501)})).is_err());
    }
}
