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
use std::time::Duration;

use serde_json::Value;
use tauri::AppHandle;

use crate::process::{self, CommandOutput, CommandSpec};
use crate::state::AppState;

/// 当前就绪的 omp 可执行文件和版本。
pub struct OmpReady {
    pub path: String,
    pub version: String,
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
                std::env::current_dir().map(|cwd| cwd.join(&path)).unwrap_or(path)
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
    match pool.list_projects().into_iter().find(|project| project.id == id) {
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
    if text.chars().count() > max_chars {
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
    value
        .as_array()
        .ok_or_else(|| format!("{name} 必须是数组"))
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

pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    let result = match name {
        // omp 设置
        "listModels" => fetch_models::handle_list(state, args.first().and_then(Value::as_bool).unwrap_or(false)),
        "listRunnerModels" => fetch_models::handle_runner_models(state),
        "getOmpConfig" => config_service::handle_get(state),
        "setOmpConfig" => {
            let result = config_service::handle_set(state, args);
            if result.is_ok() {
                if let Some(key) = args.first().and_then(Value::as_str) {
                    crate::events::emit(app, "ompConfigChanged", serde_json::json!({ "key": key }));
                }
            }
            result
        }
        "resetOmpConfig" => {
            let result = config_service::handle_reset(state, args);
            if result.is_ok() {
                if let Some(key) = args.first().and_then(Value::as_str) {
                    crate::events::emit(app, "ompConfigChanged", serde_json::json!({ "key": key }));
                }
            }
            result
        }

        // 模型角色 / 默认值 / 审批模式 / 实测速度 / 键位
        "getModelDefaults" => model_roles::handle_model_defaults(state, args),
        "getModelRoles" => model_roles::handle_model_roles(state, args),
        "setModelRole" => model_roles::handle_set_model_role(state, args),
        "getApprovalMode" => model_roles::handle_approval_mode(state, args),
        "getModelPerf" => model_roles::handle_model_perf(state, args),
        "getModelInsights" => model_roles::handle_model_insights(state, args),
        "getOmpKeybindings" => keybindings::handle_get(state),

        // 自定义模型
        "listCustomProviders" => models_file::handle_list(state),
        "saveCustomProvider" => models_file::handle_save(state, args),
        "deleteCustomProvider" => models_file::handle_delete(state, args),
        "saveProviderOverride" => models_file::handle_save_override(state, args),
        "fetchProviderModels" => fetch_models::handle_fetch(state, args),
        "lookupModelCapabilities" => fetch_models::handle_lookup(args),
        "openModelsFile" => models_file::handle_open_models(state),
        "openEnvFile" => models_file::handle_open_env(state),
        "envKeySource" => models_file::handle_env_key_source(state, args),
        "refreshModels" => fetch_models::handle_refresh(state),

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

/// 启动默认（owner 2026-10-21 批准）：用户没在 config.yml 明确设过时，打开 goal 的 rpc 自动推进、关掉 omp 首次引导。
/// 只经 `omp config set` 写，读 config.yml 只读；失败只记 WARN，不挡启动。
pub fn apply_startup_defaults(state: &AppState) {
    let dir = agent_dir(state);
    let yaml = std::fs::read_to_string(dir.join("config.yml")).ok();
    let explicit = |key: &str| -> bool {
        let Some(text) = yaml.as_deref() else {
            return false;
        };
        let Ok(root) = serde_yaml::from_str::<serde_yaml::Value>(text) else {
            return true;
        };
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
    };
    if !explicit("goal.continuationModes") {
        if let Err(error) = config_service::set_config_value(state, "goal.continuationModes", &serde_json::json!(["interactive", "rpc"])) {
            log::warn!("goal.continuationModes startup default failed: {error}");
        }
    }
    if !explicit("startup.setupWizard") {
        if let Err(error) = config_service::set_config_value(state, "startup.setupWizard", &serde_json::Value::Bool(false)) {
            log::warn!("startup.setupWizard startup default failed: {error}");
        }
    }
}
