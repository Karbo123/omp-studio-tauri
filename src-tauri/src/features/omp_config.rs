// omp 设置、模型角色、自定义模型和集成（MCP / Skills / SSH / 插件）的命令分发。
// 读取 `~/.omp` 为主；写入只经 omp 命令，例外见 docs/architecture/omp-boundaries.md（models.yml、.env、mcp.json、skill 文件夹）。
pub mod config_service;
pub mod env_file;
pub mod fetch_models;
pub mod keybindings;
pub mod mcp_file;
pub mod model_perf;
pub mod model_roles;
pub mod models_file;
pub mod plugins;
pub mod skills;
pub mod ssh;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::process::{self, CommandOutput, CommandSpec};
use crate::state::AppState;

/// 当前就绪的 omp 可执行文件和版本。
pub struct OmpReady {
    pub path: String,
    pub version: String,
}

/// 等 omp 就绪：发现、问接管、下载安装期间一直等（和 Electron 版 ensureReady 一样）。
/// error / unusable 立即报错；missing 也等用户点安装（调用方在后台线程里等）。
pub fn wait_omp_ready(state: &AppState) -> Result<OmpReady, String> {
    loop {
        // 退出 / 安装更新时不能再等发现流程：service.close() 会拿连接锁，
        // 等 omp 的线程必须立刻放手，否则整个关机卡在 service.close。
        if state
            .shutting_down
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err("the application is quitting".into());
        }
        let status = state.omp.read().clone();
        match status.get("state").and_then(Value::as_str) {
            Some("ready") => return omp_ready(state),
            Some("error") => {
                return Err(status
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("omp is not ready")
                    .to_string())
            }
            Some("unusable") => {
                return Err("omp on PATH is a script launcher that omp-studio cannot start".into())
            }
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// 有界、可中断的就绪等待：用量 / stats 这类用户主动触发的读数，冷启动时等一小会儿，
/// 但 omp 缺失或应用正在退出时必须返回错误，不能永远挂在发现流程上。
pub fn wait_omp_ready_bounded(
    state: &AppState,
    timeout: std::time::Duration,
) -> Result<OmpReady, String> {
    use std::sync::atomic::Ordering;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if state.shutting_down.load(Ordering::SeqCst) {
            return Err("the application is quitting".into());
        }
        let status = state.omp.read().clone();
        match status.get("state").and_then(Value::as_str) {
            Some("ready") => return omp_ready(state),
            Some("error") => {
                return Err(status
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("omp is not ready")
                    .to_string())
            }
            Some("unusable") => {
                return Err("omp on PATH is a script launcher that omp-studio cannot start".into())
            }
            Some("missing") => return Err("omp is not installed".into()),
            _ => {}
        }
        if std::time::Instant::now() >= deadline {
            return Err("omp did not become ready in time".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

// ---------- 启动默认的等待闸门 ----------

struct StartupDefaultsGate {
    pending: bool,
    done: bool,
}

static STARTUP_DEFAULTS_GATE: std::sync::LazyLock<(
    parking_lot::Mutex<StartupDefaultsGate>,
    parking_lot::Condvar,
)> = std::sync::LazyLock::new(|| {
    (
        parking_lot::Mutex::new(StartupDefaultsGate {
            pending: false,
            done: false,
        }),
        parking_lot::Condvar::new(),
    )
});
static STARTUP_DEFAULTS_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn startup_gate() -> &'static (
    parking_lot::Mutex<StartupDefaultsGate>,
    parking_lot::Condvar,
) {
    &STARTUP_DEFAULTS_GATE
}

/// 登记启动默认还没做完：TSP 任务启动前等它（最多 15 秒）。
pub fn register_startup_defaults() {
    let (state, _) = startup_gate();
    let mut gate = state.lock();
    if !gate.done {
        gate.pending = true;
    }
}

/// 在任何任务可能启动之前登记闸门（只登记，不起工作线程）。
/// 参考版 applyOmpStartupDefaults 在 omp ready 时写默认值；不提前登记的话，
/// discovering 期间启动的任务会以为没有闸门，直接起进程、看到重复的首次引导。
pub fn prepare_startup_defaults_gate() {
    register_startup_defaults();
}

/// 启动默认做完了（成功或放弃）：放行等在闸门上的任务。
pub fn complete_startup_defaults() {
    let (state, cvar) = startup_gate();
    let mut gate = state.lock();
    gate.pending = false;
    gate.done = true;
    cvar.notify_all();
}

/// 等启动默认做完，最多 `timeout`；没登记就立即返回（和 Electron 版 awaitStartupDefaults 一样）。
pub fn await_startup_defaults(timeout: Duration) {
    let (state, cvar) = startup_gate();
    let mut gate = state.lock();
    if !gate.pending {
        return;
    }
    let deadline = Instant::now() + timeout;
    while gate.pending {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        cvar.wait_for(&mut gate, remaining);
    }
}

/// 应用启动时调用：等 omp 就绪后写启动默认（goal 自动推进、关首次引导），写完放行 TSP 任务。
/// omp 没就绪（missing / error）时一直等，安装或重试就绪后自然接上。
pub fn start_startup_defaults(app: &AppHandle) {
    use std::sync::atomic::Ordering;
    if STARTUP_DEFAULTS_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    register_startup_defaults();
    let handle = app.clone();
    std::thread::spawn(move || {
        let Some(state) = handle.try_state::<AppState>() else {
            complete_startup_defaults();
            return;
        };
        while wait_omp_ready(&state).is_err() {
            if state.shutting_down.load(Ordering::SeqCst) {
                complete_startup_defaults();
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        for key in apply_startup_defaults(&state) {
            crate::events::emit(
                &handle,
                "ompConfigChanged",
                serde_json::json!({ "key": key }),
            );
        }
        complete_startup_defaults();
    });
}

/// omp 就绪时返回可执行文件；否则和 Electron 版一样报 "omp is not ready"。
pub fn omp_ready(state: &AppState) -> Result<OmpReady, String> {
    let status = state.omp.read().clone();
    if status.get("state").and_then(Value::as_str) != Some("ready") {
        return Err("omp is not ready".into());
    }
    let path = status
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "omp is not ready".to_string())?
        .to_string();
    let version = status
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(OmpReady { path, version })
}

/// omp 的 agent 目录：PI_CODING_AGENT_DIR，否则 `<家目录>/<PI_CONFIG_DIR 或 .omp>/agent`（和 Electron 的 resolveAgentDir 一致）。
pub fn agent_dir(state: &AppState) -> PathBuf {
    if let Ok(dir) = std::env::var("PI_CODING_AGENT_DIR") {
        if !dir.is_empty() {
            let path = PathBuf::from(&dir);
            return if path.is_absolute() {
                path
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&path))
                    .unwrap_or(path)
            };
        }
    }
    let config_dir = std::env::var("PI_CONFIG_DIR")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ".omp".into());
    state.paths.home.join(config_dir).join("agent")
}

/// 中性目录 userData/service：不让任何项目层配置混进来。
pub fn service_cwd(state: &AppState) -> Result<PathBuf, String> {
    let dir = state.paths.user_data.join("service");
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("creating {} failed: {error}", dir.display()))?;
    Ok(dir)
}

/// 渲染进程传来的 projectId：null = 没有项目；否则按主进程的项目记录找目录。
pub fn project_path(state: &AppState, value: &Value) -> Result<Option<String>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let id = arg_string(value, "projectId", 200, false)?;
    let pool = state
        .pool
        .get()
        .ok_or_else(|| "task pool is not ready".to_string())?;
    match pool
        .list_projects()
        .into_iter()
        .find(|project| project.id == id)
    {
        Some(project) => Ok(Some(project.path)),
        None => Err(format!("unknown project {id}")),
    }
}

/// `omp config` / `omp ssh` 等子命令的执行者。
#[derive(Clone)]
pub struct OmpRunner {
    pub path: String,
    pub cwd: String,
    pub timeout: Duration,
}

impl OmpRunner {
    pub fn new(state: &AppState, cwd: &Path, timeout: Duration) -> Result<Self, String> {
        let ready = omp_ready(state)?;
        Ok(Self {
            path: ready.path,
            cwd: cwd.to_string_lossy().into_owned(),
            timeout,
        })
    }

    pub fn run(&self, args: Vec<String>) -> Result<CommandOutput, String> {
        run_omp(&self.path, Path::new(&self.cwd), args, self.timeout)
    }
}

/// 起一次 omp（隐藏控制台、带超时、NO_COLOR）。
pub fn run_omp(
    program: &str,
    cwd: &Path,
    args: Vec<String>,
    timeout: Duration,
) -> Result<CommandOutput, String> {
    let mut spec = CommandSpec::new(program, args);
    spec.cwd = cwd.to_str();
    spec.env = standard_env();
    spec.timeout = timeout;
    process::run(spec)
}

/// 起一次 omp，使用给定环境（schema 探测用干净环境）。
pub fn run_omp_with_env(
    program: &str,
    cwd: &Path,
    args: Vec<String>,
    env: Vec<(String, String)>,
    timeout: Duration,
) -> Result<CommandOutput, String> {
    let mut spec = CommandSpec::new(program, args);
    spec.cwd = cwd.to_str();
    spec.env = env;
    spec.timeout = timeout;
    process::run(spec)
}

pub fn standard_env() -> Vec<(String, String)> {
    vec![
        ("NO_COLOR".into(), "1".into()),
        ("FORCE_COLOR".into(), "0".into()),
    ]
}

/// stderr 末尾几行有内容的行（空行和 Node 崩溃末尾的 `Node.js vX` 不算）。
pub fn stderr_tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("Node.js v"))
        .collect();
    let start = lines.len().saturating_sub(3);
    let tail = lines[start..].join(" | ");
    let chars: Vec<char> = tail.chars().collect();
    let start = chars.len().saturating_sub(400);
    chars[start..].iter().collect()
}

/// 退出码非 0 就报错，带 omp 的 stderr 末尾。
pub fn require_success(what: &str, output: &CommandOutput) -> Result<(), String> {
    if output.code == 0 {
        return Ok(());
    }
    let tail = stderr_tail(&output.stderr_text());
    if tail.is_empty() {
        Err(format!("{what} exited with code {}", output.code))
    } else {
        Err(format!("{what} exited with code {}: {tail}", output.code))
    }
}

/// omp 子命令失败时的原话：stderr 第一行，其次 stdout，去掉 `Error: ` 前缀。
pub fn failure_message(output: &CommandOutput) -> String {
    let stderr = output.stderr_text();
    let stdout = output.stdout_text();
    let text = if !stderr.trim().is_empty() {
        stderr
    } else if !stdout.trim().is_empty() {
        stdout
    } else {
        format!("omp exited with code {}", output.code)
    };
    let first = text.trim().lines().next().unwrap_or("").trim();
    first
        .strip_prefix("Error:")
        .map(str::trim_start)
        .unwrap_or(first)
        .to_string()
}

/// 参数校验：字符串、长度上限、可否为空（和 Electron 的 parseString 一致）。
pub fn arg_string(
    value: &Value,
    name: &str,
    max_chars: usize,
    allow_empty: bool,
) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{name} 必须是字符串"))?;
    if crate::commands::arg::utf16_len(text) > max_chars {
        return Err(format!("{name} 超过 {max_chars} 个字符"));
    }
    if !allow_empty && text.is_empty() {
        return Err(format!("{name} 不能为空"));
    }
    Ok(text.to_string())
}

pub fn arg_bool(value: &Value, name: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{name} 必须是布尔值"))
}

pub fn arg_integer(value: &Value, name: &str, min: i64, max: i64) -> Result<i64, String> {
    match value.as_i64() {
        Some(number) if number >= min && number <= max => Ok(number),
        _ => Err(format!("{name} 必须是 {min}–{max} 的整数")),
    }
}

pub fn arg_record<'a>(
    value: &'a Value,
    name: &str,
) -> Result<&'a serde_json::Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{name} 必须是对象"))
}

pub fn arg_array<'a>(value: &'a Value, name: &str) -> Result<&'a Vec<Value>, String> {
    value.as_array().ok_or_else(|| format!("{name} 必须是数组"))
}

pub fn arg_one_of(value: &Value, name: &str, allowed: &[&str]) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{name} 必须是 {} 之一", allowed.join(" | ")))?;
    if allowed.contains(&text) {
        Ok(text.to_string())
    } else {
        Err(format!("{name} 必须是 {} 之一", allowed.join(" | ")))
    }
}

/// 模型目录 / 默认模型的输入指纹（同 Electron 的 catalogStamp）：studio 版本 + omp 版本 +
/// 内置 provider key 变量的摘要 + agent 目录 config.yml / config.yaml / models.yml / .env 的修改时间。
pub(crate) fn catalog_stamp(state: &AppState) -> String {
    let agent_dir = agent_dir(state);
    let mut keys: Vec<String> = std::env::vars()
        .filter(|(name, _)| models_file::is_provider_key_env(name))
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    keys.sort();
    let hash = {
        use sha2::Digest;
        let mut digest = sha2::Sha256::new();
        digest.update(keys.join("\n"));
        let hex = format!("{:x}", digest.finalize());
        hex[..16].to_string()
    };
    let omp_version = state
        .omp
        .read()
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut stamp = format!("{}+{}+{}", state.app_version, omp_version, hash);
    for name in ["config.yml", "config.yaml", "models.yml", ".env"] {
        stamp.push('|');
        let path = agent_dir.join(name);
        match std::fs::metadata(&path) {
            Ok(meta) => {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_millis())
                    .unwrap_or(0);
                stamp.push_str(&format!("{modified}:{}", meta.len()));
            }
            Err(_) => stamp.push('-'),
        }
    }
    stamp
}

fn model_config_key(key: &str) -> bool {
    const WATCHED: &[&str] = &[
        "modelRoles",
        "modelRoleStorage",
        "defaultThinkingLevel",
        "enabledModels",
        "enabledProviders",
        "disabledProviders",
        "modelProviderOrder",
        "modelPresets",
        "modelPreset",
    ];
    WATCHED.contains(&key.split('.').next().unwrap_or(key))
}

/// 模型配置变了：目录 / 默认模型作废；700ms 内没有新的写入就现读默认模型推给界面（参考版 ~1s 内刷胶囊）。
fn schedule_model_refresh(app: &AppHandle) {
    static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(700));
        if GENERATION.load(std::sync::atomic::Ordering::SeqCst) != generation {
            return;
        }
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let value = crate::commands::app::get_default_model(&state);
        crate::events::emit(&app, "defaultModel", value);
    });
}

pub(crate) fn invalidate_models(app: &AppHandle) {
    crate::startup_cache::forget_catalog();
    fetch_models::clear_cache();
    // 运行中的任务各自缓存了启动时的模型目录：providers 改了上下文窗口等参数后立刻换成新目录，
    // 旧会话的 contextUsage / 上下文面板才会同步，不用重开任务。
    if let Some(state) = app.try_state::<crate::state::AppState>() {
        if let Some(pool) = state.pool.get() {
            pool.refresh_model_catalogs();
        }
    }
    schedule_model_refresh(app);
}

fn reload_models(app: &AppHandle, state: &AppState) {
    state.service.close_service();
    invalidate_models(app);
}

/// 自定义模型编辑返回的对象里 ok:false 是领域拒绝（unsafe-env、legacy-json…），
/// 和 Err 一样不能触发关闭服务 / 清缓存。
fn edit_confirmed(result: &Result<Value, String>) -> bool {
    result
        .as_ref()
        .ok()
        .and_then(|value| value.get("ok"))
        .and_then(Value::as_bool)
        == Some(true)
}

pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        // omp 设置
        "listModels" => fetch_models::handle_list(
            state,
            args.first().and_then(Value::as_bool).unwrap_or(false),
        ),
        "listRunnerModels" => fetch_models::handle_runner_models(state),
        "getOmpConfig" => config_service::handle_get(state),
        "setOmpConfig" => {
            let result = config_service::handle_set(state, args);
            if result.is_ok() {
                if let Some(key) = args.first().and_then(Value::as_str) {
                    crate::events::emit(app, "ompConfigChanged", serde_json::json!({ "key": key }));
                    if model_config_key(key) {
                        invalidate_models(app);
                    }
                }
            }
            result
        }
        "resetOmpConfig" => {
            let result = config_service::handle_reset(state, args);
            if result.is_ok() {
                if let Some(key) = args.first().and_then(Value::as_str) {
                    crate::events::emit(app, "ompConfigChanged", serde_json::json!({ "key": key }));
                    if model_config_key(key) {
                        invalidate_models(app);
                    }
                }
            }
            result
        }

        // 模型角色 / 默认值 / 审批模式 / 实测速度 / 键位
        "getModelDefaults" => model_roles::handle_model_defaults(state, args),
        "getModelRoles" => model_roles::handle_model_roles(state, args),
        "setModelRole" => {
            let result = model_roles::handle_set_model_role(state, args);
            if result.is_ok() {
                invalidate_models(app);
            }
            result
        }
        "getApprovalMode" => model_roles::handle_approval_mode(state, args),
        "getModelPerf" => model_roles::handle_model_perf(state, args),
        "getModelInsights" => model_roles::handle_model_insights(state, args),
        "getOmpKeybindings" => keybindings::handle_get(state),

        // 自定义模型
        "listCustomProviders" => models_file::handle_list(state),
        "saveCustomProvider" => {
            let result = models_file::handle_save(state, args);
            if edit_confirmed(&result) {
                reload_models(app, state);
            }
            result
        }
        "deleteCustomProvider" => {
            let result = models_file::handle_delete(state, args);
            if edit_confirmed(&result) {
                reload_models(app, state);
            }
            result
        }
        "saveProviderOverride" => {
            let result = models_file::handle_save_override(state, args);
            if edit_confirmed(&result) {
                reload_models(app, state);
            }
            result
        }
        "fetchProviderModels" => fetch_models::handle_fetch(state, args),
        "lookupModelCapabilities" => fetch_models::handle_lookup(state, args),
        "openModelsFile" => models_file::handle_open_models(state),
        "openEnvFile" => models_file::handle_open_env(state),
        "envKeySource" => models_file::handle_env_key_source(state, args),
        "refreshModels" => {
            let result = fetch_models::handle_refresh(state);
            if result.is_ok() {
                invalidate_models(app);
            }
            result
        }

        // 集成：Skills / MCP / SSH / 插件
        "listSkills" => skills::handle_list(state, args),
        "setSkillEnabled" => skills::handle_set_enabled(state, args),
        "removeSkill" => skills::handle_remove(state, args),
        "pickSkillFolder" => skills::handle_pick(app),
        "addSkill" => skills::handle_add(state, args),
        "getMcpServerFile" => mcp_file::handle_get(state, args),
        "saveMcpServerFile" => mcp_file::handle_save(state, args),
        "listSshHosts" => ssh::handle_list(state, args),
        "addSshHost" => ssh::handle_add(state, args),
        "removeSshHost" => ssh::handle_remove(state, args),
        "listPlugins" => plugins::handle_list(state, args),
        "discoverPlugins" => plugins::handle_discover(state, args),
        "getPluginConfig" => plugins::handle_config(state, args),
        "runPluginAction" => plugins::handle_action(state, args),

        _ => return None,
    };
    Some(result)
}

/// config.yml 里是否有 `section.name` 这个键（嵌套或平铺都算）。读不了（ENOENT 除外）、解析不了按“设过”；
/// 空文件 / 只有注释（YAML 解析为 null）按“没设过”（和 Electron 的 isConfigKeyExplicit 一致）。
fn is_config_key_explicit(agent_dir: &Path, key: &str) -> bool {
    let text = match std::fs::read_to_string(agent_dir.join("config.yml")) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    let root: serde_yaml::Value = match serde_yaml::from_str(&text) {
        Ok(root) => root,
        Err(_) => return true,
    };
    if root.is_null() {
        return false;
    }
    let Some(mapping) = root.as_mapping() else {
        return true;
    };
    let Some((section, name)) = key.split_once('.') else {
        return mapping.contains_key(key);
    };
    if mapping.contains_key(key) {
        return true;
    }
    mapping
        .get(section)
        .and_then(serde_yaml::Value::as_mapping)
        .is_some_and(|nested| nested.contains_key(name))
}

/// 启动默认要写的 goal.continuationModes：已经有 "rpc" 时返回 None（什么都不写），否则原值加上 "rpc"。
fn goal_default_write(current: &Value) -> Option<Value> {
    let mut modes: Vec<Value> = current
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_string())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if modes.iter().any(|mode| mode.as_str() == Some("rpc")) {
        return None;
    }
    modes.push(Value::String("rpc".into()));
    Some(Value::Array(modes))
}

/// 启动默认（owner 2026-10-21 批准）：用户没在 config.yml 明确设过时，打开 goal 的 rpc 自动推进、关掉 omp 首次引导。
/// 只经 `omp config set` 写，读 config.yml 只读；失败只记 WARN，不挡启动。返回写过的键（写事件用）。
pub fn apply_startup_defaults(state: &AppState) -> Vec<String> {
    let dir = agent_dir(state);
    let mut written = Vec::new();
    if !is_config_key_explicit(&dir, "goal.continuationModes") {
        let current = config_service::config_list(state, None)
            .ok()
            .and_then(|list| {
                list.get("goal.continuationModes")
                    .and_then(|entry| entry.get("value"))
                    .cloned()
            })
            .unwrap_or(Value::Null);
        if let Some(modes) = goal_default_write(&current) {
            match config_service::set_config_value(state, "goal.continuationModes", &modes) {
                Ok(_) => written.push("goal.continuationModes".to_string()),
                Err(error) => log::warn!("goal.continuationModes startup default failed: {error}"),
            }
        }
    }
    if !is_config_key_explicit(&dir, "startup.setupWizard") {
        match config_service::set_config_value(
            state,
            "startup.setupWizard",
            &serde_json::Value::Bool(false),
        ) {
            Ok(_) => written.push("startup.setupWizard".to_string()),
            Err(error) => log::warn!("startup.setupWizard startup default failed: {error}"),
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_model_edits_do_not_reload() {
        assert!(edit_confirmed(&Ok(json!({ "ok": true }))));
        assert!(!edit_confirmed(&Ok(
            json!({ "ok": false, "code": "unsafe-env" })
        )));
        assert!(!edit_confirmed(&Err("write failed".into())));
    }
    use serde_json::json;

    #[test]
    fn arg_string_counts_utf16_units() {
        assert!(arg_string(&json!("😀".repeat(100)), "id", 200, false).is_ok());
        assert!(arg_string(&json!("😀".repeat(101)), "id", 200, false).is_err());
    }
}
