// 模型角色 / 默认值 / 审批模式：omp 的设置就是 studio 的设置，按项目解析（项目 .omp/config.yml 盖过全局）。
// 写入一律经 `omp config set modelRoles` 写全局。
use serde_json::{json, Map, Value};

use crate::state::AppState;

use super::config_service::{config_list, reset_config, set_config_value};
use super::model_perf;
use super::{arg_array, arg_string, project_path};

/// `omp config list --json` 结果里某个键的 value；键不存在或形状不对是 None。
pub fn value_of<'a>(listed: &'a Value, key: &str) -> Option<&'a Value> {
    listed
        .as_object()
        .and_then(|map| map.get(key))
        .and_then(Value::as_object)
        .and_then(|entry| entry.get("value"))
}

fn as_record(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

/// 套上生效预设（omp 19.6.1：配置 `modelPreset` 指着 `modelPresets` 里的一项时，预设 `modelRoles` 里列出的角色盖过
/// `modelRoles`（值为 null = 去掉这个角色），预设的 `defaultThinkingLevel` 盖过全局的；指着不存在的预设时忽略）。
/// `omp config list --json` 给的是原始值，不套预设，所以读默认值 / 角色表时在这里套（Electron 版 effectiveModelConfig）。
fn effective_model_config(listed: &Value) -> (Map<String, Value>, Option<String>) {
    let mut roles = as_record(value_of(listed, "modelRoles"));
    let mut thinking = value_of(listed, "defaultThinkingLevel")
        .and_then(Value::as_str)
        .map(str::to_string);
    let preset_name = value_of(listed, "modelPreset").and_then(Value::as_str);
    let presets = as_record(value_of(listed, "modelPresets"));
    if let Some(preset) = preset_name
        .and_then(|name| presets.get(name))
        .and_then(Value::as_object)
    {
        for (role, value) in as_record(preset.get("modelRoles")) {
            if value.is_null() {
                roles.remove(&role);
            } else {
                roles.insert(role, value);
            }
        }
        if let Some(level) = preset.get("defaultThinkingLevel").and_then(Value::as_str) {
            thinking = Some(level.to_string());
        }
    }
    roles.retain(|_, value| value.is_string());
    (roles, thinking)
}

pub fn read_model_defaults(state: &AppState, project: Option<&str>) -> Result<Value, String> {
    let listed = config_list(state, project)?;
    let (roles, thinking) = effective_model_config(&listed);
    let role = roles
        .get("default")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(json!({ "model": role, "thinkingLevel": thinking }))
}

pub fn read_model_roles(state: &AppState, project: Option<&str>) -> Result<Value, String> {
    let listed = config_list(state, project)?;
    let (roles, _) = effective_model_config(&listed);
    Ok(Value::Object(roles))
}

/// 给任意角色指定模型和思考强度（`provider/model:level`；model 为 null = 去掉角色）。写全局。
pub fn write_model_role(
    state: &AppState,
    role: &str,
    model: Option<&Value>,
    thinking: Option<&Value>,
) -> Result<Value, String> {
    let role = arg_string(&Value::String(role.to_string()), "role", 64, false)?;
    let model = match model {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_model_key(value)?),
    };
    let thinking = match thinking {
        None | Some(Value::Null) => None,
        Some(value) => Some(arg_string(value, "thinking", 16, true)?),
    };
    let listed = config_list(state, None)?;
    let mut roles = as_record(value_of(&listed, "modelRoles"));
    match model {
        None => {
            roles.remove(&role);
        }
        Some((provider, model_id)) => {
            let selector = format!("{provider}/{model_id}");
            let value = match thinking {
                Some(level) if !level.is_empty() => format!("{selector}:{level}"),
                _ => selector,
            };
            roles.insert(role, Value::String(value));
        }
    }
    if roles.is_empty() {
        reset_config(state, "modelRoles")?;
    } else {
        set_config_value(state, "modelRoles", &Value::Object(roles))?;
    }
    Ok(Value::Null)
}

pub fn parse_model_key(value: &Value) -> Result<(String, String), String> {
    let record = value
        .as_object()
        .ok_or_else(|| "model 必须是对象".to_string())?;
    let provider = arg_string(
        record.get("provider").unwrap_or(&Value::Null),
        "model.provider",
        200,
        false,
    )?;
    let model_id = arg_string(
        record.get("modelId").unwrap_or(&Value::Null),
        "model.modelId",
        500,
        false,
    )?;
    Ok((provider, model_id))
}

const APPROVAL_MODES: [&str; 4] = ["always-ask", "always-ask-cached", "write", "yolo"];

pub fn to_approval_mode(value: Option<&Value>) -> Option<&'static str> {
    let text = value?.as_str()?;
    APPROVAL_MODES.iter().copied().find(|mode| *mode == text)
}

/// 启动缓存只存全局模式字符串；项目覆盖的值不记（别的项目首屏会读错）。
pub(crate) fn record_approval_mode(mode: Option<&'static str>) {
    if let Some(mode) = mode {
        crate::startup_cache::set_approval_mode(&json!(mode));
    }
}

/// 项目文件不存在是正常的（false）；存在但 YAML 解析不了就报错，不当成"没设"。
fn project_sets(cwd: &str) -> Result<bool, String> {
    let file = std::path::Path::new(cwd).join(".omp").join("config.yml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    let doc: serde_yaml::Value =
        serde_yaml::from_str(&text).map_err(|error| format!("{}: {error}", file.display()))?;
    let value = doc.get("tools").and_then(|tools| tools.get("approvalMode"));
    Ok(matches!(value, Some(serde_yaml::Value::String(_))))
}

pub fn read_approval_mode(state: &AppState, project: Option<&str>) -> Result<Value, String> {
    let listed = config_list(state, project)?;
    let mode = to_approval_mode(value_of(&listed, "tools.approvalMode"));
    let source = match project {
        Some(cwd) if project_sets(cwd)? => "project",
        _ => "global",
    };
    Ok(json!({ "mode": mode, "source": source }))
}

fn finite_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// `listed` 是在项目目录里读的；`global` 是中性目录里读的，没有项目时为 None。
pub fn compaction_settings(listed: &Value, global: Option<&Value>) -> Value {
    let thresholds = value_of(listed, "compaction.modelThresholds");
    let mut model_thresholds = Map::new();
    if let Some(Value::Object(map)) = thresholds {
        for (pattern, value) in map {
            if value.is_number() || value.is_string() {
                model_thresholds.insert(pattern.clone(), value.clone());
            }
        }
    }
    let keys = [
        "compaction.enabled",
        "compaction.thresholdTokens",
        "compaction.thresholdPercent",
        "compaction.reserveTokens",
        "compaction.modelThresholds",
        "compaction.modelThresholdsEnabled",
    ];
    let differs = match global {
        Some(global) => keys.iter().any(|key| {
            value_of(listed, key).map(|value| value.to_string())
                != value_of(global, key).map(|value| value.to_string())
        }),
        None => false,
    };
    let reserve = finite_number(value_of(listed, "compaction.reserveTokens"));
    json!({
        "enabled": value_of(listed, "compaction.enabled") != Some(&Value::Bool(false)),
        "thresholdTokens": finite_number(value_of(listed, "compaction.thresholdTokens")).unwrap_or(-1.0),
        "thresholdPercent": finite_number(value_of(listed, "compaction.thresholdPercent")).unwrap_or(-1.0),
        "reserveTokens": match reserve { Some(value) if value > 0.0 => Value::from(value), _ => Value::Null },
        "modelThresholds": Value::Object(model_thresholds),
        "modelThresholdsEnabled": value_of(listed, "compaction.modelThresholdsEnabled") != Some(&Value::Bool(false)),
        "source": if differs { "project" } else { "global" },
    })
}

pub fn read_model_insights(
    state: &AppState,
    project: Option<&str>,
    keys: &[Value],
) -> Result<Value, String> {
    // 参考版：compaction 读失败给 null，perf 读失败给 {}，整个请求不失败。
    let compaction = match config_list(state, project) {
        Ok(listed) => {
            let global = match project {
                Some(_) => config_list(state, None).ok(),
                None => None,
            };
            if project.is_some() && global.is_none() {
                Value::Null
            } else {
                compaction_settings(&listed, global.as_ref())
            }
        }
        Err(error) => {
            log::warn!("model insights: cannot read the config list: {error}");
            Value::Null
        }
    };
    let perf = match model_perf::read_model_perf(&super::agent_dir(state), keys) {
        Ok(perf) => perf,
        Err(error) => {
            log::warn!("model insights: cannot read agent.db: {error}");
            json!({})
        }
    };
    Ok(json!({ "perf": perf, "compaction": compaction }))
}

/// getModelDefaults(projectId) / getModelRoles(projectId) / getApprovalMode(projectId) / setModelRole。
pub fn handle_model_defaults(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let project = project_path(state, args.first().unwrap_or(&Value::Null))?;
    let value = read_model_defaults(state, project.as_deref())?;
    let project_id = args
        .first()
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    crate::startup_cache::set_model_defaults(project_id, &value);
    Ok(value)
}

pub fn handle_model_roles(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let project = project_path(state, args.first().unwrap_or(&Value::Null))?;
    read_model_roles(state, project.as_deref())
}

pub fn handle_approval_mode(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let project = project_path(state, args.first().unwrap_or(&Value::Null))?;
    let value = read_approval_mode(state, project.as_deref())?;
    // 启动缓存只存全局模式字符串；项目覆盖的值不记（别的项目首屏会读错）。
    if value.get("source").and_then(Value::as_str) != Some("project") {
        record_approval_mode(to_approval_mode(value.get("mode")));
    }
    Ok(value)
}

pub fn handle_set_model_role(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let role = arg_string(args.first().unwrap_or(&Value::Null), "role", 64, false)?;
    write_model_role(state, &role, args.get(1), args.get(2))
}

fn parse_keys(value: &Value, max: usize) -> Result<Vec<Value>, String> {
    let items = arg_array(value, "keys")?;
    if items.len() > max {
        return Err(format!("keys 必须是不超过 {max} 项的数组"));
    }
    for item in items {
        parse_model_key(item)?;
    }
    Ok(items.clone())
}

pub fn handle_model_perf(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let keys = parse_keys(args.first().unwrap_or(&Value::Null), 10_000)?;
    model_perf::read_model_perf(&super::agent_dir(state), &keys)
}

pub fn handle_model_insights(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let project = project_path(state, args.first().unwrap_or(&Value::Null))?;
    let keys = parse_keys(args.get(1).unwrap_or(&Value::Null), 10_000)?;
    read_model_insights(state, project.as_deref(), &keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_the_active_model_preset() {
        let listed = json!({
            "modelRoles": {"value": {"default": "anthropic/x:high", "smol": "openai/s", "task": "openai/t"}},
            "defaultThinkingLevel": {"value": "medium"},
            "modelPreset": {"value": "work"},
            "modelPresets": {"value": {"work": {
                "modelRoles": {"default": "deepseek/d:low", "smol": null},
                "defaultThinkingLevel": "high"
            }}}
        });
        let (roles, thinking) = effective_model_config(&listed);
        assert_eq!(roles.get("default"), Some(&json!("deepseek/d:low")));
        assert_eq!(roles.get("task"), Some(&json!("openai/t")));
        assert!(!roles.contains_key("smol"));
        assert_eq!(thinking.as_deref(), Some("high"));
        let missing = json!({
            "modelRoles": {"value": {"default": "a/b"}},
            "modelPreset": {"value": "nope"},
            "modelPresets": {"value": {}}
        });
        let (roles, _) = effective_model_config(&missing);
        assert_eq!(roles.get("default"), Some(&json!("a/b")));
    }

    #[test]
    fn reads_defaults_and_roles() {
        let listed = json!({
            "modelRoles": {"value": {"default": "anthropic/x:high", "smol": 3, "task": "openai/y"}},
            "defaultThinkingLevel": {"value": "medium"}
        });
        assert_eq!(
            value_of(&listed, "modelRoles").and_then(|roles| roles.get("default")),
            Some(&json!("anthropic/x:high"))
        );
        let roles = as_record(value_of(&listed, "modelRoles"));
        assert_eq!(roles.len(), 3);
    }

    #[test]
    fn maps_known_approval_modes_only() {
        assert_eq!(to_approval_mode(Some(&json!("yolo"))), Some("yolo"));
        assert_eq!(to_approval_mode(Some(&json!("write"))), Some("write"));
        assert_eq!(to_approval_mode(Some(&json!("unknown"))), None);
        assert_eq!(to_approval_mode(None), None);
    }

    #[test]
    fn shapes_compaction_settings() {
        let listed = json!({
            "compaction.enabled": {"value": false},
            "compaction.thresholdTokens": {"value": -1},
            "compaction.thresholdPercent": {"value": 80},
            "compaction.reserveTokens": {"value": 0},
            "compaction.modelThresholds": {"value": {"a/b": 100, "c/*": "50%", "bad": true}},
            "compaction.modelThresholdsEnabled": {"value": false}
        });
        let settings = compaction_settings(&listed, None);
        assert_eq!(settings["enabled"], json!(false));
        assert_eq!(settings["thresholdTokens"], json!(-1.0));
        assert_eq!(settings["thresholdPercent"], json!(80.0));
        assert_eq!(settings["reserveTokens"], Value::Null);
        assert_eq!(
            settings["modelThresholds"],
            json!({"a/b": 100, "c/*": "50%"})
        );
        assert_eq!(settings["modelThresholdsEnabled"], json!(false));
        assert_eq!(settings["source"], json!("global"));
    }

    #[test]
    fn compaction_source_is_project_when_values_differ() {
        let listed = json!({"compaction.thresholdTokens": {"value": 10}});
        let global = json!({"compaction.thresholdTokens": {"value": 20}});
        assert_eq!(
            compaction_settings(&listed, Some(&global))["source"],
            json!("project")
        );
        let same = json!({"compaction.thresholdTokens": {"value": 10}});
        assert_eq!(
            compaction_settings(&listed, Some(&same))["source"],
            json!("global")
        );
    }
}
