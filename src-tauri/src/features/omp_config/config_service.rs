// 读写 omp 的全部设置：只通过 `omp config` 命令（带锁的写入，不直接碰 config.yml）。
//   读：`omp config list --json`（值）；schema（tab、枚举可选值、类型、描述、默认值）来自空 agent 目录里的
//       `list --json` + `list` 文本，按 omp 版本缓存。
//   写：`omp config set --json <key> -- <value>` / `omp config reset --json <key>`。`--` 是必须的：负数否则被当成选项。
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use parking_lot::{Condvar, Mutex};
use regex::Regex;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;

use crate::process::CommandOutput;
use crate::state::AppState;

use super::{
    agent_dir, arg_string, failure_message, omp_ready, run_omp_with_env, service_cwd, OmpReady,
};

const CONFIG_TYPES: [&str; 6] = ["boolean", "enum", "number", "string", "array", "record"];

/// 只留 omp 启动要用的系统变量；会覆盖设置的 API/代理/功能开关一概不带（和 Electron 的 cleanEnv 一致）。
const SYSTEM_VARIABLES: [&str; 25] = [
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USERPROFILE",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "COMSPEC",
    "USERNAME",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "SHELL",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "__CF_USER_TEXT_ENCODING",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaEntry {
    pub key: String,
    pub tab: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
    pub options: Option<Vec<String>>,
    pub default_value: Value,
    pub has_default: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigSchema {
    pub omp_version: String,
    pub tabs: Vec<String>,
    pub entries: Vec<SchemaEntry>,
}

#[derive(Clone, Debug)]
pub struct TextEntry {
    pub tab: String,
    pub options: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct ParsedConfigText {
    pub tabs: Vec<String>,
    pub entries: IndexMap<String, TextEntry>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OmpConfigItem {
    pub key: String,
    pub tab: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub description: String,
    pub options: Option<Vec<String>>,
    pub value: Value,
    pub has_value: bool,
    pub redacted: bool,
    pub default_value: Value,
    pub has_default: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OmpConfigSnapshot {
    pub omp_version: String,
    pub tabs: Vec<String>,
    pub items: Vec<OmpConfigItem>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OmpConfigWriteResult {
    key: String,
    value: Value,
    has_value: bool,
    redacted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    overridden_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fallback_env: Option<String>,
}

fn tab_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\[([^\]\s]+)\]\s*$").expect("tab regex"))
}

fn entry_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^ {2}(\S+) = (.*) \(([^()]*)\)$").expect("entry regex"))
}

/// 去掉终端颜色转义码（FORCE_COLOR 会让 omp 在管道里也输出颜色）。
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

/// `omp config list` 文本：`[tab]` 分组、`  key = <值> (<类型或枚举>)`。
pub fn parse_config_text(text: &str) -> ParsedConfigText {
    let mut parsed = ParsedConfigText::default();
    let mut tab = String::new();
    for raw in strip_ansi(text).split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(caps) = tab_re().captures(line) {
            tab = caps
                .get(1)
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            if !tab.is_empty() && !parsed.tabs.contains(&tab) {
                parsed.tabs.push(tab.clone());
            }
            continue;
        }
        let Some(caps) = entry_re().captures(line) else {
            continue;
        };
        if tab.is_empty() {
            continue;
        }
        let (Some(key), Some(kind)) = (caps.get(1), caps.get(3)) else {
            continue;
        };
        let kind = kind.as_str();
        let options = if ["string", "number", "boolean", "array", "record"].contains(&kind) {
            None
        } else {
            Some(kind.split('|').map(str::to_string).collect())
        };
        parsed.entries.insert(
            key.as_str().to_string(),
            TextEntry {
                tab: tab.clone(),
                options,
            },
        );
    }
    parsed
}

/// 凭据类字段：值不回显、不在界面里编辑（`omp config set` 的值走命令行参数，进程列表里看得到）。
pub fn is_credential_key(key: &str, redacted: bool) -> bool {
    if redacted {
        return true;
    }
    let lower = key.to_ascii_lowercase();
    ["token", "secret", "password", "credentials", "apikey"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

struct OrderedObject(IndexMap<String, Value>);

impl<'de> Deserialize<'de> for OrderedObject {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = OrderedObject;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut out = IndexMap::new();
                while let Some((key, value)) = map.next_entry::<String, Value>()? {
                    out.insert(key, value);
                }
                Ok(OrderedObject(out))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

fn ordered_object(text: &str) -> Result<IndexMap<String, Value>, String> {
    let parsed: Value = serde_json::from_str(text)
        .map_err(|_| "`omp config list --json` did not print JSON".to_string())?;
    if !parsed.is_object() {
        return Err("`omp config list --json` did not print an object".into());
    }
    serde_json::from_str::<OrderedObject>(text)
        .map(|ordered| ordered.0)
        .map_err(|_| "`omp config list --json` did not print JSON".to_string())
}

/// 在空的 agent 目录里读出来的 JSON + 文本，得到 schema 和 omp 自己的默认值。
pub fn build_schema(
    omp_version: &str,
    json_text: &str,
    text: &str,
) -> Result<ConfigSchema, String> {
    let ordered = ordered_object(json_text)?;
    let parsed = parse_config_text(text);
    let mut entries = Vec::new();
    for (key, raw) in ordered {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let kind = match entry.get("type").and_then(Value::as_str) {
            Some(kind) if CONFIG_TYPES.contains(&kind) => kind.to_string(),
            _ => continue,
        };
        let from_text = parsed.entries.get(&key);
        entries.push(SchemaEntry {
            key,
            tab: from_text
                .map(|entry| entry.tab.clone())
                .unwrap_or_else(|| "internal".into()),
            description: entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            options: if kind == "enum" {
                from_text.and_then(|entry| entry.options.clone())
            } else {
                None
            },
            default_value: entry.get("value").cloned().unwrap_or(Value::Null),
            has_default: entry.contains_key("value"),
            kind,
        });
    }
    Ok(ConfigSchema {
        omp_version: omp_version.to_string(),
        tabs: parsed.tabs,
        entries,
    })
}

/// 把用户当前的 `omp config list --json` 套到 schema 上。
pub fn apply_values(schema: &ConfigSchema, current: &Value) -> OmpConfigSnapshot {
    let current_map = current.as_object();
    let items = schema
        .entries
        .iter()
        .map(|entry| {
            let now = current_map.and_then(|map| map.get(&entry.key));
            let now_map = now.and_then(Value::as_object);
            let redacted = is_credential_key(
                &entry.key,
                now_map
                    .and_then(|map| map.get("redacted"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            );
            let has_value = if redacted {
                now_map
                    .and_then(|map| map.get("redacted"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            } else {
                now_map
                    .map(|map| map.contains_key("value"))
                    .unwrap_or(false)
            };
            let value = if has_value && !redacted {
                now_map
                    .and_then(|map| map.get("value"))
                    .cloned()
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            };
            OmpConfigItem {
                key: entry.key.clone(),
                tab: entry.tab.clone(),
                kind: entry.kind.clone(),
                description: entry.description.clone(),
                options: entry.options.clone(),
                value,
                has_value,
                redacted,
                default_value: if entry.has_default && !redacted {
                    entry.default_value.clone()
                } else {
                    Value::Null
                },
                has_default: entry.has_default && !redacted,
            }
        })
        .collect();
    OmpConfigSnapshot {
        omp_version: schema.omp_version.clone(),
        tabs: schema.tabs.clone(),
        items,
    }
}

static SCHEMA_CACHE: OnceLock<Mutex<Option<(String, Arc<ConfigSchema>)>>> = OnceLock::new();
static LIST_CACHE: OnceLock<Mutex<IndexMap<String, (String, Value)>>> = OnceLock::new();

fn schema_cache() -> &'static Mutex<Option<(String, Arc<ConfigSchema>)>> {
    SCHEMA_CACHE.get_or_init(|| Mutex::new(None))
}

fn list_cache() -> &'static Mutex<IndexMap<String, (String, Value)>> {
    LIST_CACHE.get_or_init(|| Mutex::new(IndexMap::new()))
}

pub fn clear_config_lists() {
    list_cache().lock().clear();
    // 已经在跑（写前开始）的读不能再被写后的调用加入，也不能把旧值写回缓存。
    list_in_flight().clear();
}

fn is_system_variable(name: &str) -> bool {
    SYSTEM_VARIABLES
        .iter()
        .any(|allowed| name.eq_ignore_ascii_case(allowed))
}

/// 干净环境只留 omp 启动要用的系统变量（名字大小写不敏感，和 Node 的 `name.toUpperCase()` 一致），
/// 其余变量一概不带；不是把继承来的变量置空。
fn build_clean_env(vars: &[(String, String)], agent_dir: &Path) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = vars
        .iter()
        .filter(|(name, _)| is_system_variable(name))
        .cloned()
        .collect();
    env.push((
        "PI_CODING_AGENT_DIR".into(),
        agent_dir.to_string_lossy().into_owned(),
    ));
    env.push(("NO_COLOR".into(), "1".into()));
    env.push(("FORCE_COLOR".into(), "0".into()));
    env
}

fn clean_env(agent_dir: &Path) -> Vec<(String, String)> {
    let vars: Vec<(String, String)> = std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    build_clean_env(&vars, agent_dir)
}

/// schema 探测用：起一次 omp 时先 `env_clear`，只留下干净环境里的变量（参考版 runOmpConfig 的 isolated 分支）。
fn run_isolated_config(
    program: &str,
    cwd: &Path,
    args: &[&str],
    env: &[(String, String)],
) -> Result<CommandOutput, String> {
    crate::startup_gate::spawns_ready();
    let mut command = Command::new(program);
    command
        .arg("config")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear();
    for (key, value) in env {
        command.env(key, value);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 自己的进程组：看门狗按组收尾，不会连带 studio 自己。
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("failed to start {program}: {error}"))?;
    #[cfg(windows)]
    let _job = crate::tsp::session::assign_to_own_job(child.id());
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = stdout.map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let stderr_reader = stderr.map(|mut stream| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stream.read_to_end(&mut bytes);
            bytes
        })
    });
    let timeout = Duration::from_secs(60);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    #[cfg(unix)]
                    crate::process::terminate_tree(child.id());
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{program} timed out after {timeout:?}"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(format!("waiting for {program} failed: {error}")),
        }
    };
    // 后代（例如 omp 的共享 daemon）可能继承 stdout/stderr 管道一直不关；收尾最多等 2 秒，不能无界 join。
    let drain_deadline = Instant::now() + Duration::from_secs(2);
    let (stdout, _) = crate::process::join_reader(stdout_reader, drain_deadline);
    let (stderr, _) = crate::process::join_reader(stderr_reader, drain_deadline);
    Ok(CommandOutput {
        code: status.code().unwrap_or(-1),
        stdout,
        stderr,
    })
}

fn run_config(
    ready: &OmpReady,
    cwd: &Path,
    args: &[&str],
    env: Vec<(String, String)>,
) -> Result<CommandOutput, String> {
    let mut all = vec!["config".to_string()];
    all.extend(args.iter().map(|arg| arg.to_string()));
    run_omp_with_env(&ready.path, cwd, all, env, Duration::from_secs(60))
}

fn remove_scratch(dir: &Path) {
    for attempt in 0..10 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(_) if attempt < 9 => std::thread::sleep(Duration::from_millis(100)),
            Err(error) => {
                log::warn!(
                    "removing the omp config scratch dir {} failed: {error}",
                    dir.display()
                );
            }
        }
    }
}

fn load_schema(state: &AppState) -> Result<Arc<ConfigSchema>, String> {
    let ready = omp_ready(state)?;
    {
        let cache = schema_cache().lock();
        if let Some((version, schema)) = cache.as_ref() {
            if version == &ready.version {
                return Ok(Arc::clone(schema));
            }
        }
    }
    let cache_file = state.paths.user_data.join("omp-config-schema.json");
    if let Ok(text) = std::fs::read_to_string(&cache_file) {
        if let Ok(schema) = serde_json::from_str::<ConfigSchema>(&text) {
            if schema.omp_version == ready.version {
                let schema = Arc::new(schema);
                *schema_cache().lock() = Some((ready.version.clone(), Arc::clone(&schema)));
                return Ok(schema);
            }
        }
    }
    let scratch = std::env::temp_dir().join(format!("omp-studio-config-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&scratch)
        .map_err(|error| format!("creating {} failed: {error}", scratch.display()))?;
    let built = (|| -> Result<ConfigSchema, String> {
        let cwd = service_cwd(state)?;
        let env = clean_env(&scratch);
        // 参考版：两个探测互不依赖，一起跑；失败时先报 `list --json` 的错。
        let (json, text) = std::thread::scope(|scope| {
            let json =
                scope.spawn(|| run_isolated_config(&ready.path, &cwd, &["list", "--json"], &env));
            let text = scope.spawn(|| run_isolated_config(&ready.path, &cwd, &["list"], &env));
            (
                json.join()
                    .unwrap_or_else(|_| Err("the omp config schema probe panicked".into())),
                text.join()
                    .unwrap_or_else(|_| Err("the omp config schema probe panicked".into())),
            )
        });
        let json = json?;
        if json.code != 0 {
            return Err(failure_message(&json));
        }
        let text = text?;
        if text.code != 0 {
            return Err(failure_message(&text));
        }
        let schema = build_schema(&ready.version, &json.stdout_text(), &text.stdout_text())?;
        if let Err(error) = crate::settings::write_json_atomic(&cache_file, &schema) {
            log::warn!("writing the omp config schema cache failed: {error}");
        }
        Ok(schema)
    })();
    remove_scratch(&scratch);
    let schema = Arc::new(built?);
    *schema_cache().lock() = Some((ready.version.clone(), Arc::clone(&schema)));
    Ok(schema)
}

fn stamp(ready: &OmpReady, dir: &Path, agent: &Path) -> String {
    let mut out = ready.version.clone();
    let files = [
        agent.join("config.yml"),
        agent.join("config.yaml"),
        agent.join("settings.json"),
        dir.join(".omp").join("config.yml"),
        dir.join(".omp").join("settings.json"),
    ];
    for file in files {
        out.push('|');
        match std::fs::metadata(&file) {
            Ok(meta) => {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_millis())
                    .unwrap_or(0);
                out.push_str(&format!("{}:{modified}:{}", file.display(), meta.len()));
            }
            Err(_) => out.push('-'),
        }
    }
    out
}

/// 同一个目录、同一份输入指纹的 `omp config list --json` 正在跑时，后来的调用共用这一次和它的结果。
type ListSlot = (Mutex<Option<Result<Value, String>>>, Condvar);

struct InFlight {
    stamp: String,
    epoch: u64,
    slot: Arc<ListSlot>,
}

struct SingleFlight {
    entries: Mutex<IndexMap<String, InFlight>>,
    #[cfg(test)]
    followers: AtomicUsize,
    epoch: AtomicU64,
}

impl SingleFlight {
    fn new() -> Self {
        Self {
            entries: Mutex::new(IndexMap::new()),
            #[cfg(test)]
            followers: AtomicUsize::new(0),
            epoch: AtomicU64::new(0),
        }
    }

    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    fn clear(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// 返回 (结果, 是否是 leader)：只有 leader 落缓存，而且调用方要再核对 epoch，
    /// 防止写前开始的读在写后覆盖新值。
    fn run<F>(&self, key: &str, stamp: &str, run: F) -> Result<(Value, bool), String>
    where
        F: FnOnce() -> Result<Value, String>,
    {
        let epoch = self.epoch();
        let (slot, leader) = {
            let mut entries = self.entries.lock();
            let reusable = entries.get(key).map(|entry| {
                (
                    entry.stamp == stamp && entry.epoch == epoch,
                    Arc::clone(&entry.slot),
                )
            });
            match reusable {
                Some((true, slot)) => (slot, false),
                _ => {
                    let slot = Arc::new((Mutex::new(None), Condvar::new()));
                    entries.insert(
                        key.to_string(),
                        InFlight {
                            stamp: stamp.to_string(),
                            epoch,
                            slot: Arc::clone(&slot),
                        },
                    );
                    (slot, true)
                }
            }
        };
        if !leader {
            #[cfg(test)]
            self.followers.fetch_add(1, Ordering::SeqCst);
            return wait_for_slot(&slot).map(|value| (value, false));
        }
        let result = run();
        *slot.0.lock() = Some(result.clone());
        slot.1.notify_all();
        {
            let mut entries = self.entries.lock();
            let mine = entries
                .get(key)
                .map(|entry| Arc::ptr_eq(&entry.slot, &slot))
                .unwrap_or(false);
            if mine {
                entries.shift_remove(key);
            }
        }
        result.map(|value| (value, true))
    }

    #[cfg(test)]
    fn follower_count(&self) -> usize {
        self.followers.load(Ordering::SeqCst)
    }
}

fn wait_for_slot(slot: &ListSlot) -> Result<Value, String> {
    let (lock, condvar) = slot;
    let mut guard = lock.lock();
    loop {
        if let Some(result) = guard.as_ref() {
            return result.clone();
        }
        condvar.wait(&mut guard);
    }
}

fn list_in_flight() -> &'static SingleFlight {
    static IN_FLIGHT: std::sync::LazyLock<SingleFlight> =
        std::sync::LazyLock::new(SingleFlight::new);
    &IN_FLIGHT
}

/// `omp config list --json` 在 `cwd`（项目或中性目录，项目配置盖过全局）里的结果；null = 中性目录。
pub fn config_list(state: &AppState, cwd: Option<&str>) -> Result<Value, String> {
    let ready = omp_ready(state)?;
    let dir = match cwd {
        Some(dir) => PathBuf::from(dir),
        None => service_cwd(state)?,
    };
    let key = crate::tasks::registry::path_key(&dir.to_string_lossy());
    let stamp = stamp(&ready, &dir, &agent_dir(state));
    let epoch = list_in_flight().epoch();
    {
        let mut cache = list_cache().lock();
        if let Some((cached_stamp, value)) = cache.get(&key) {
            if cached_stamp == &stamp {
                let value = value.clone();
                if let Some(entry) = cache.shift_remove(&key) {
                    cache.insert(key, entry);
                }
                return Ok(value);
            }
        }
    }
    let (value, leader) = list_in_flight().run(&key, &stamp, || {
        let output = run_config(&ready, &dir, &["list", "--json"], super::standard_env())?;
        if output.code != 0 {
            return Err(failure_message(&output));
        }
        serde_json::from_str(&output.stdout_text())
            .map_err(|_| "`omp config list --json` did not print JSON".to_string())
    })?;
    // 写前开始、写后才结束的读不能把旧值写回缓存。
    if leader && list_in_flight().epoch() == epoch {
        let mut cache = list_cache().lock();
        cache.shift_remove(&key);
        cache.insert(key.clone(), (stamp.clone(), value.clone()));
        while cache.len() > 8 {
            let oldest = cache.keys().next().cloned();
            match oldest {
                Some(oldest) => {
                    cache.shift_remove(&oldest);
                }
                None => break,
            }
        }
    }
    Ok(value)
}

fn entry_for<'a>(schema: &'a ConfigSchema, key: &str) -> Result<&'a SchemaEntry, String> {
    schema
        .entries
        .iter()
        .find(|entry| entry.key == key)
        .ok_or_else(|| format!("Unknown setting: {key}"))
}

fn value_argument(entry: &SchemaEntry, value: &Value) -> Result<String, String> {
    match entry.kind.as_str() {
        "boolean" => match value.as_bool() {
            Some(flag) => Ok(if flag { "true".into() } else { "false".into() }),
            None => Err("Invalid boolean: expected true or false".into()),
        },
        "number" => match value.as_f64() {
            Some(number) if number.is_finite() => Ok(format_number(value, number)),
            _ => Err("Invalid number".into()),
        },
        "string" | "enum" => match value.as_str() {
            Some(text) => Ok(text.to_string()),
            None => Err("Invalid value: expected text".into()),
        },
        "array" => match value {
            Value::Array(_) => serde_json::to_string(value)
                .map_err(|_| "Invalid value: expected a JSON array".to_string()),
            _ => Err("Invalid value: expected a JSON array".into()),
        },
        "record" => match value {
            Value::Object(_) => serde_json::to_string(value)
                .map_err(|_| "Invalid value: expected a JSON object".to_string()),
            _ => Err("Invalid value: expected a JSON object".into()),
        },
        _ => Err("Invalid setting type".into()),
    }
}

fn format_number(value: &Value, number: f64) -> String {
    match value {
        Value::Number(raw) => raw.to_string(),
        _ => {
            if number.fract() == 0.0 && number.abs() < 9.0e15 {
                format!("{}", number as i64)
            } else {
                number.to_string()
            }
        }
    }
}

fn parse_write_result(output: &CommandOutput, verb: &str) -> Result<Value, String> {
    if output.code != 0 {
        return Err(failure_message(output));
    }
    let parsed: Value = serde_json::from_str(&output.stdout_text())
        .map_err(|_| format!("`omp config {verb}` did not print JSON"))?;
    let key = parsed
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let parsed_redacted = parsed
        .get("redacted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let redacted = parsed_redacted || is_credential_key(&key, false);
    // 参考版 config-service 的 #write：hasValue = "value" in json && !redacted。
    let has_value = !redacted
        && parsed
            .as_object()
            .map(|map| map.contains_key("value"))
            .unwrap_or(false);
    let result = OmpConfigWriteResult {
        key,
        value: if has_value {
            parsed.get("value").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        },
        has_value,
        redacted,
        overridden_by: parsed
            .get("overriddenBy")
            .and_then(Value::as_str)
            .map(str::to_string),
        fallback_env: parsed
            .get("fallbackEnv")
            .and_then(Value::as_str)
            .map(str::to_string),
    };
    serde_json::to_value(result).map_err(|error| error.to_string())
}

/// 快照里的 tools.approvalMode：有当前值用当前值，否则用 omp 默认值（和参考版 recordSnapshot 一致）。
fn snapshot_approval_mode(snapshot: &OmpConfigSnapshot) -> Option<&'static str> {
    let item = snapshot
        .items
        .iter()
        .find(|item| item.key == "tools.approvalMode")?;
    let value = if item.has_value {
        &item.value
    } else {
        &item.default_value
    };
    super::model_roles::to_approval_mode(Some(value))
}

pub fn get_omp_config(state: &AppState) -> Result<Value, String> {
    let schema = load_schema(state)?;
    let current = config_list(state, None)?;
    let snapshot = apply_values(&schema, &current);
    // 启动缓存只存全局模式字符串（中性目录读的就是全局；项目覆盖的值不记，别的项目会读错）。
    super::model_roles::record_approval_mode(snapshot_approval_mode(&snapshot));
    serde_json::to_value(snapshot).map_err(|error| error.to_string())
}

/// 按 schema 校验并写一个值（`omp config set`）。
pub fn set_config_value(state: &AppState, key: &str, value: &Value) -> Result<Value, String> {
    let schema = load_schema(state)?;
    let entry = entry_for(&schema, key)?;
    if is_credential_key(key, false) {
        return Err(format!(
            "{key} is a credential: set it with `omp config set` in a terminal, not through the command line of omp-studio"
        ));
    }
    let argument = value_argument(entry, value)?;
    let ready = omp_ready(state)?;
    let cwd = service_cwd(state)?;
    clear_config_lists();
    let result = run_config(
        &ready,
        &cwd,
        &["set", "--json", key, "--", &argument],
        super::standard_env(),
    );
    clear_config_lists();
    parse_write_result(&result?, "set")
}

pub fn reset_config(state: &AppState, key: &str) -> Result<Value, String> {
    let schema = load_schema(state)?;
    entry_for(&schema, key)?;
    let ready = omp_ready(state)?;
    let cwd = service_cwd(state)?;
    clear_config_lists();
    let result = run_config(
        &ready,
        &cwd,
        &["reset", "--json", key],
        super::standard_env(),
    );
    clear_config_lists();
    parse_write_result(&result?, "reset")
}

/// 命令入口：getOmpConfig / setOmpConfig / resetOmpConfig。
pub fn handle_get(state: &AppState) -> Result<Value, String> {
    get_omp_config(state)
}

pub fn handle_set(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let key = arg_string(args.first().unwrap_or(&Value::Null), "key", 200, false)?;
    let value_json = arg_string(
        args.get(1).unwrap_or(&Value::Null),
        "value",
        1024 * 1024,
        true,
    )?;
    let value: Value = serde_json::from_str(&value_json)
        .map_err(|_| "the value did not print JSON".to_string())?;
    set_config_value(state, &key, &value)
}

pub fn handle_reset(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let key = arg_string(args.first().unwrap_or(&Value::Null), "key", 200, false)?;
    reset_config(state, &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Settings:\n\n[appearance]\n  theme.dark = titanium (string)\n  symbolPreset = unicode (unicode|nerd|ascii)\n  colorBlindMode = false (boolean)\n\n[context]\n  compaction.thresholdPercent = -1 (number)\n";

    #[test]
    fn parses_text_tabs_and_options() {
        let parsed = parse_config_text(TEXT);
        assert_eq!(parsed.tabs, vec!["appearance", "context"]);
        assert_eq!(parsed.entries["theme.dark"].tab, "appearance");
        assert!(parsed.entries["theme.dark"].options.is_none());
        assert_eq!(
            parsed.entries["symbolPreset"].options,
            Some(vec!["unicode".into(), "nerd".into(), "ascii".into()])
        );
        assert_eq!(parsed.entries["colorBlindMode"].tab, "appearance");
    }

    #[test]
    fn strips_ansi_and_keeps_last_parentheses() {
        let text = "\u{1b}[32m[appearance]\u{1b}[0m\n  theme.dark = (a) titanium (string)\n  other = [x] (array)\n";
        let parsed = parse_config_text(text);
        assert_eq!(parsed.tabs, vec!["appearance"]);
        assert!(parsed.entries.contains_key("theme.dark"));
        assert!(parsed.entries["other"].options.is_none());
    }

    #[test]
    fn builds_schema_in_json_order_and_applies_values() {
        let json = r#"{
            "auth.token": {"type":"string","description":"Token","value":"secret"},
            "modelRoles": {"type":"record","description":"Roles","value":{"default":"a/b"}},
            "tools.approvalMode": {"type":"enum","description":"Mode","value":"write"},
            "unknown": {"type":"nope"}
        }"#;
        let text = "[model]\n  modelRoles = {} (record)\n\n[tools]\n  tools.approvalMode = write (always-ask|write|yolo)\n";
        let schema = build_schema("18.0.0", json, text).expect("schema");
        assert_eq!(schema.entries.len(), 3);
        assert_eq!(schema.entries[0].key, "auth.token");
        assert_eq!(schema.entries[1].tab, "model");
        assert_eq!(
            schema.entries[2].options,
            Some(vec!["always-ask".into(), "write".into(), "yolo".into()])
        );

        let current: Value = serde_json::from_str(
            r#"{"auth.token":{"type":"string","redacted":true},"modelRoles":{"value":{"default":"x/y"}},"tools.approvalMode":{"value":"yolo"}}"#,
        )
        .unwrap();
        let snapshot = apply_values(&schema, &current);
        let token = &snapshot.items[0];
        assert!(token.redacted);
        assert!(token.has_value);
        assert_eq!(token.value, Value::Null);
        assert_eq!(token.default_value, Value::Null);
        assert!(!token.has_default);
        let roles = &snapshot.items[1];
        assert_eq!(roles.value, json!({"default": "x/y"}));
        assert_eq!(roles.default_value, json!({"default": "a/b"}));
        assert!(roles.has_default);
        assert_eq!(snapshot.items[2].value, json!("yolo"));
    }

    #[test]
    fn credential_keys_are_recognized() {
        assert!(is_credential_key("auth.broker.token", false));
        assert!(is_credential_key("providers.x.apiKey", false));
        assert!(is_credential_key("foo.password", false));
        assert!(is_credential_key("harmless", true));
        assert!(!is_credential_key("modelRoles", false));
    }

    #[test]
    fn validates_values_by_type() {
        let schema = build_schema(
            "18.0.0",
            r#"{"a":{"type":"boolean"},"b":{"type":"number"},"c":{"type":"string"},"d":{"type":"array"},"e":{"type":"record"}}"#,
            "",
        )
        .unwrap();
        let entry = |key: &str| {
            schema
                .entries
                .iter()
                .find(|entry| entry.key == key)
                .unwrap()
        };
        assert_eq!(value_argument(entry("a"), &json!(true)).unwrap(), "true");
        assert!(value_argument(entry("a"), &json!("true")).is_err());
        assert_eq!(value_argument(entry("b"), &json!(-1)).unwrap(), "-1");
        assert_eq!(value_argument(entry("b"), &json!(1.5)).unwrap(), "1.5");
        assert_eq!(value_argument(entry("c"), &json!("x")).unwrap(), "x");
        assert_eq!(value_argument(entry("d"), &json!([1, 2])).unwrap(), "[1,2]");
        assert_eq!(
            value_argument(entry("e"), &json!({"k": 1})).unwrap(),
            r#"{"k":1}"#
        );
        assert!(value_argument(entry("e"), &json!([])).is_err());
    }

    #[test]
    fn rejects_non_object_json() {
        assert!(build_schema("18", "[]", "").is_err());
        assert!(build_schema("18", "not json", "").is_err());
    }

    #[test]
    fn schema_probe_env_keeps_only_system_variables() {
        let vars = vec![
            ("Path".to_string(), "C:/bin".to_string()),
            ("TEMP".to_string(), "C:/tmp".to_string()),
            ("OPENAI_API_KEY".to_string(), "sk-secret".to_string()),
            ("http_proxy".to_string(), "http://proxy".to_string()),
            ("TERM".to_string(), "xterm".to_string()),
            ("PI_CODING_AGENT_DIR".to_string(), "inherited".to_string()),
        ];
        let env = build_clean_env(&vars, Path::new("C:/scratch"));
        // 系统变量按名字大小写不敏感保留；其余一概不带（不是留空值）。
        assert!(env.contains(&("Path".to_string(), "C:/bin".to_string())));
        assert!(env.contains(&("TEMP".to_string(), "C:/tmp".to_string())));
        assert!(!env.iter().any(|(name, _)| name == "OPENAI_API_KEY"));
        assert!(!env
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("http_proxy")));
        assert!(!env.iter().any(|(name, _)| name == "TERM"));
        assert!(!env.iter().any(|(_, value)| value.is_empty()));
        // agent 目录用探测用的临时目录，继承值被覆盖。
        assert_eq!(
            env.iter()
                .filter(|(name, _)| name == "PI_CODING_AGENT_DIR")
                .count(),
            1
        );
        assert!(env.contains(&("PI_CODING_AGENT_DIR".to_string(), "C:/scratch".to_string())));
        assert!(env.contains(&("NO_COLOR".to_string(), "1".to_string())));
        assert!(env.contains(&("FORCE_COLOR".to_string(), "0".to_string())));
    }

    #[test]
    fn single_flight_shares_one_invocation_between_concurrent_callers() {
        let flight = Arc::new(SingleFlight::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let leader_flight = Arc::clone(&flight);
            let leader_calls = Arc::clone(&calls);
            let leader = scope.spawn(move || {
                leader_flight.run("key", "stamp", || {
                    leader_calls.fetch_add(1, Ordering::SeqCst);
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(json!({"ok": true}))
                })
            });
            started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("leader starts");
            let follower_flight = Arc::clone(&flight);
            let follower = scope.spawn(move || {
                follower_flight.run("key", "stamp", || {
                    panic!("follower must reuse the in-flight result")
                })
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while flight.follower_count() == 0 {
                assert!(Instant::now() < deadline, "follower never joined");
                std::thread::sleep(Duration::from_millis(2));
            }
            release_tx.send(()).unwrap();
            let (leader_value, leader_owned) = leader
                .join()
                .expect("leader thread")
                .expect("leader result");
            let (follower_value, follower_owned) = follower
                .join()
                .expect("follower thread")
                .expect("follower result");
            assert_eq!(leader_value, follower_value);
            assert!(leader_owned);
            assert!(!follower_owned);
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(flight.follower_count(), 1);
    }

    #[test]
    fn clearing_the_cache_detaches_an_in_flight_read() {
        let flight = Arc::new(SingleFlight::new());
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let leader_flight = Arc::clone(&flight);
            let leader = scope.spawn(move || {
                leader_flight.run("key", "stamp", || {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(json!({ "value": "before" }))
                })
            });
            started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("leader starts");
            flight.clear();
            let (value, owned) = flight
                .run("key", "stamp", || Ok(json!({ "value": "after" })))
                .expect("post-clear read");
            assert!(owned, "a write must not join the pre-write read");
            assert_eq!(value["value"], "after");
            release_tx.send(()).unwrap();
            let (old, old_owned) = leader
                .join()
                .expect("leader thread")
                .expect("leader result");
            assert_eq!(old["value"], "before");
            assert!(old_owned);
        });
    }

    #[test]
    fn single_flight_restarts_after_a_new_stamp() {
        let flight = SingleFlight::new();
        let calls = AtomicUsize::new(0);
        let first = flight.run("key", "stamp-1", || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!(1))
        });
        let second = flight.run("key", "stamp-2", || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!(2))
        });
        assert_eq!(first.unwrap().0, json!(1));
        assert_eq!(second.unwrap().0, json!(2));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn snapshot_approval_mode_prefers_current_value_then_default() {
        let item = |key: &str, value: Value, has_value: bool, default_value: Value| OmpConfigItem {
            key: key.into(),
            tab: "tools".into(),
            kind: "enum".into(),
            description: String::new(),
            options: None,
            value,
            has_value,
            redacted: false,
            default_value,
            has_default: true,
        };
        let snapshot = |items: Vec<OmpConfigItem>| OmpConfigSnapshot {
            omp_version: "18".into(),
            tabs: vec!["tools".into()],
            items,
        };
        assert_eq!(
            snapshot_approval_mode(&snapshot(vec![item(
                "tools.approvalMode",
                json!("yolo"),
                true,
                json!("write")
            )])),
            Some("yolo")
        );
        assert_eq!(
            snapshot_approval_mode(&snapshot(vec![item(
                "tools.approvalMode",
                Value::Null,
                false,
                json!("write")
            )])),
            Some("write")
        );
        assert_eq!(
            snapshot_approval_mode(&snapshot(vec![item(
                "tools.approvalMode",
                Value::Null,
                false,
                Value::Null
            )])),
            None
        );
        assert_eq!(snapshot_approval_mode(&snapshot(Vec::new())), None);
        assert_eq!(
            snapshot_approval_mode(&snapshot(vec![item(
                "other",
                json!("yolo"),
                true,
                Value::Null
            )])),
            None
        );
    }
}
