// 插件和市场：`omp plugin …` 子命令（只用 CLI，不碰 omp 的磁盘文件）。解析在 Rust 里做。
// 改动类命令串行执行（omp 会写同一份 lockfile / registry）；读取类命令可以并行。
use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::Mutex;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::state::AppState;

use super::{project_path, service_cwd, OmpRunner};

const READ_TIMEOUT_MS: u64 = 2 * 60 * 1000;
const ACTION_TIMEOUT_MS: u64 = 10 * 60 * 1000;

fn control(value: &str) -> bool {
    value.chars().any(|ch| ch.is_control())
}

fn token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$").expect("token regex"))
}

fn plugin_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^(?:@[A-Za-z0-9][A-Za-z0-9._~-]*/)?[A-Za-z0-9][A-Za-z0-9._~-]*(?:@[A-Za-z0-9][A-Za-z0-9._-]*)?$",
        )
        .expect("plugin id regex")
    })
}

fn marketplace_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._~-]*@[A-Za-z0-9][A-Za-z0-9._-]*$")
            .expect("marketplace id regex")
    })
}

fn trim_preview(text: &str) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.is_empty() {
        return "(empty)".into();
    }
    chars.iter().take(400).collect()
}

/// 去掉 JSON 前面的 `✔ …` 提示行，取第一个以 `{` 或 `[` 开头的行起的整段。
pub fn extract_json(stdout: &str, what: &str) -> Result<Value, String> {
    let lines: Vec<&str> = stdout.split('\n').collect();
    let start = lines
        .iter()
        .position(|line| line.trim_start().starts_with('{') || line.trim_start().starts_with('['));
    let Some(start) = start else {
        return Err(format!(
            "Could not read omp {what} output: {}",
            trim_preview(stdout)
        ));
    };
    let text = lines[start..].join("\n");
    serde_json::from_str(&text)
        .map_err(|_| format!("Could not read omp {what} output: {}", trim_preview(stdout)))
}

/// 输出里的结果句：去掉 `✔` / `✘` 前缀，取第一行有内容的文字；JSON 行跳过。
pub fn action_message(stdout: &str) -> String {
    for raw in stdout.split('\n') {
        let line = raw.trim_start();
        let line = line
            .strip_prefix('✔')
            .or_else(|| line.strip_prefix('✘'))
            .unwrap_or(line)
            .trim();
        if !line.is_empty() && !line.starts_with('{') && !line.starts_with('[') {
            return line.to_string();
        }
    }
    String::new()
}

fn str_or_null(value: Option<&Value>) -> Value {
    match value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        Some(text) => json!(text),
        None => Value::Null,
    }
}

fn schema_of(value: Option<&Value>) -> Value {
    let mut out = Map::new();
    let Some(map) = value.and_then(Value::as_object) else {
        return Value::Object(out);
    };
    for (key, raw) in map {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let mut schema = Map::new();
        schema.insert(
            "type".into(),
            json!(entry
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("string")),
        );
        if let Some(default) = entry.get("default") {
            schema.insert("default".into(), default.clone());
        }
        if let Some(description) = entry
            .get("description")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            schema.insert("description".into(), json!(description));
        }
        if let Some(values) = entry.get("enum").and_then(Value::as_array) {
            schema.insert("enum".into(), Value::Array(values.clone()));
        }
        out.insert(key.clone(), Value::Object(schema));
    }
    Value::Object(out)
}

fn parse_npm_plugin(raw: &Value) -> Option<Value> {
    let record = raw.as_object()?;
    let name = record
        .get("name")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())?;
    let empty = Map::new();
    let manifest = record
        .get("manifest")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut features = Vec::new();
    if let Some(map) = manifest.get("features").and_then(Value::as_object) {
        for (feature_name, value) in map {
            let info = value.as_object();
            features.push(json!({
                "name": feature_name,
                "description": info.and_then(|info| info.get("description")).and_then(Value::as_str).filter(|text| !text.is_empty()),
                "default": info.and_then(|info| info.get("default")).and_then(Value::as_bool).unwrap_or(false),
            }));
        }
    }
    let enabled_features = match record.get("enabledFeatures") {
        Some(Value::Array(items)) => Value::Array(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|text| json!(text))
                .collect(),
        ),
        _ => Value::Null,
    };
    Some(json!({
        "kind": "npm",
        "name": name,
        "version": record.get("version").and_then(Value::as_str).unwrap_or(""),
        "description": str_or_null(manifest.get("description")),
        "enabled": record.get("enabled").and_then(Value::as_bool) != Some(false),
        "features": features,
        "enabledFeatures": enabled_features,
        "settings": schema_of(manifest.get("settings")),
    }))
}

fn parse_marketplace_plugin(raw: &Value) -> Option<Value> {
    let record = raw.as_object()?;
    let id = record
        .get("id")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())?;
    let at = id.rfind('@')?;
    if at == 0 {
        return None;
    }
    let mut installs = Vec::new();
    if let Some(entries) = record.get("entries").and_then(Value::as_array) {
        for entry in entries {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            installs.push(json!({
                "scope": entry.get("scope").and_then(Value::as_str).unwrap_or("user"),
                "version": entry.get("version").and_then(Value::as_str).unwrap_or(""),
                "installedAt": str_or_null(entry.get("installedAt")),
                "lastUpdated": str_or_null(entry.get("lastUpdated")),
                "enabled": entry.get("enabled").and_then(Value::as_bool) != Some(false),
            }));
        }
    }
    Some(json!({
        "kind": "marketplace",
        "id": id,
        "name": &id[..at],
        "marketplace": &id[at + 1..],
        "installs": installs,
    }))
}

fn merge_by_id(plugins: Vec<Value>) -> Vec<Value> {
    let mut by_id: indexmap::IndexMap<String, Value> = indexmap::IndexMap::new();
    for plugin in plugins {
        let Some(id) = plugin.get("id").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        if let Some(existing) = by_id.get_mut(&id) {
            let mut installs = existing
                .get("installs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if let Some(more) = plugin.get("installs").and_then(Value::as_array) {
                installs.extend(more.iter().cloned());
            }
            if let Some(map) = existing.as_object_mut() {
                map.insert("installs".into(), Value::Array(installs));
            }
        } else {
            by_id.insert(id, plugin);
        }
    }
    by_id.into_values().collect()
}

/// `omp plugin list --json`：`{ npm: [...], marketplace: [...] }`。
pub fn parse_plugin_list(stdout: &str) -> Result<Value, String> {
    let data = extract_json(stdout, "plugin list")?;
    let Some(record) = data.as_object() else {
        return Err(format!(
            "Could not read omp plugin list output: {}",
            trim_preview(stdout)
        ));
    };
    let (Some(npm), Some(marketplace)) = (
        record.get("npm").and_then(Value::as_array),
        record.get("marketplace").and_then(Value::as_array),
    ) else {
        return Err(format!(
            "Could not read omp plugin list output: {}",
            trim_preview(stdout)
        ));
    };
    let npm: Vec<Value> = npm.iter().filter_map(parse_npm_plugin).collect();
    let marketplace: Vec<Value> = marketplace
        .iter()
        .filter_map(parse_marketplace_plugin)
        .collect();
    Ok(json!({
        "npm": npm,
        "marketplace": merge_by_id(marketplace),
    }))
}

/// `omp plugin doctor --json`：`[{ name, status, message }]`。
pub fn parse_doctor(stdout: &str) -> Result<Value, String> {
    let data = extract_json(stdout, "plugin doctor")?;
    let Some(items) = data.as_array() else {
        return Err(format!(
            "Could not read omp plugin doctor output: {}",
            trim_preview(stdout)
        ));
    };
    let checks: Vec<Value> = items
        .iter()
        .filter_map(Value::as_object)
        .map(|item| {
            let status = item.get("status").and_then(Value::as_str);
            json!({
                "name": item.get("name").and_then(Value::as_str).unwrap_or(""),
                "status": match status { Some("ok") => "ok", Some("warning") => "warning", _ => "error" },
                "message": item.get("message").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();
    Ok(Value::Array(checks))
}

/// `omp plugin config list <name> --json`：`{ settings, schema }`。
pub fn parse_plugin_config(stdout: &str) -> Result<Value, String> {
    let data = extract_json(stdout, "plugin config")?;
    let Some(record) = data.as_object() else {
        return Err(format!(
            "Could not read omp plugin config output: {}",
            trim_preview(stdout)
        ));
    };
    if !record.get("schema").map(Value::is_object).unwrap_or(false) {
        return Err(format!(
            "Could not read omp plugin config output: {}",
            trim_preview(stdout)
        ));
    }
    Ok(json!({
        "settings": record.get("settings").filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({})),
        "schema": schema_of(record.get("schema")),
    }))
}

fn line_leading_spaces(line: &str) -> usize {
    line.chars().take_while(|ch| *ch == ' ').count()
}

/// `omp plugin marketplace list`（纯文本）。
pub fn parse_marketplace_list(stdout: &str) -> Result<Vec<Value>, String> {
    if stdout
        .lines()
        .any(|line| line.trim_start().starts_with("No marketplaces configured"))
    {
        return Ok(Vec::new());
    }
    if !stdout
        .lines()
        .any(|line| line.trim_start().starts_with("Configured Marketplaces:"))
    {
        return Err(format!(
            "Could not read omp marketplace list output: {}",
            trim_preview(stdout)
        ));
    }
    let mut out = Vec::new();
    for line in stdout.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line_leading_spaces(line) != 2 {
            continue;
        }
        let rest = &line[2..];
        let Some(split) = rest.find("  ") else {
            continue;
        };
        let name = rest[..split].trim();
        let source = rest[split..].trim();
        if name.is_empty() || source.is_empty() {
            continue;
        }
        out.push(json!({ "name": name, "source": source }));
    }
    Ok(out)
}

/// `omp plugin discover <市场>`（纯文本）。
pub fn parse_discover(stdout: &str) -> Result<Vec<Value>, String> {
    if stdout
        .lines()
        .any(|line| line.trim_start().starts_with("No plugins available"))
    {
        return Ok(Vec::new());
    }
    if !stdout
        .lines()
        .any(|line| line.trim_start().starts_with("Available Plugins"))
    {
        return Err(format!(
            "Could not read omp discover output: {}",
            trim_preview(stdout)
        ));
    }
    let mut entries: Vec<(String, Option<String>, Vec<String>)> = Vec::new();
    for line in stdout.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let spaces = line_leading_spaces(line);
        let rest = line.trim_start_matches(' ');
        if spaces == 2 && !rest.is_empty() && !rest.chars().any(char::is_whitespace) {
            let label = rest.trim();
            match label.rfind('@') {
                Some(at) if at > 0 => entries.push((
                    label[..at].to_string(),
                    Some(label[at + 1..].to_string()),
                    Vec::new(),
                )),
                _ => entries.push((label.to_string(), None, Vec::new())),
            }
        } else if spaces >= 4 && !rest.is_empty() {
            if let Some(last) = entries.last_mut() {
                last.2.push(rest.trim().to_string());
            }
        }
    }
    Ok(entries
        .into_iter()
        .map(|(name, version, description)| {
            json!({
                "name": name,
                "version": version,
                "description": description.join(" "),
            })
        })
        .collect())
}

#[derive(Clone, Debug, Default)]
pub struct PluginAction {
    pub kind: String,
    pub id: Option<String>,
    pub scope: Option<String>,
    pub feature: Option<String>,
    pub on: Option<bool>,
    pub key: Option<String>,
    pub value: Option<String>,
    pub source: Option<String>,
    pub name: Option<String>,
    pub fix: Option<bool>,
}

fn bad(message: &str) -> String {
    format!("invalid plugin action: {message}")
}

fn plugin_id(value: Option<&Value>, label: &str) -> Result<String, String> {
    let Some(Value::String(text)) = value else {
        return Err(bad(&format!("{label} is not a plugin id")));
    };
    if text.len() > 200 || !plugin_id_re().is_match(text) {
        return Err(bad(&format!("{label} is not a plugin id")));
    }
    Ok(text.clone())
}

fn token(value: Option<&Value>, label: &str) -> Result<String, String> {
    let Some(Value::String(text)) = value else {
        return Err(bad(&format!(
            "{label} must be 1-100 chars of letters, digits, . _ -"
        )));
    };
    if !token_re().is_match(text) {
        return Err(bad(&format!(
            "{label} must be 1-100 chars of letters, digits, . _ -"
        )));
    }
    Ok(text.clone())
}

fn optional_scope(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) if text.as_str() == "user" || text.as_str() == "project" => {
            Ok(Some(text.clone()))
        }
        _ => Err(bad("scope must be user or project")),
    }
}

/// 校验来自渲染进程的值；不合法抛错。
pub fn parse_plugin_action(value: &Value) -> Result<PluginAction, String> {
    let Some(record) = value.as_object() else {
        return Err(bad("expected an object"));
    };
    let kind = record.get("kind").and_then(Value::as_str);
    match kind {
        Some("enable") | Some("disable") | Some("uninstall") => Ok(PluginAction {
            kind: kind.unwrap().to_string(),
            id: Some(plugin_id(record.get("id"), "id")?),
            scope: optional_scope(record.get("scope"))?,
            ..Default::default()
        }),
        Some("upgrade") => match record.get("id") {
            Some(Value::Null) => Ok(PluginAction {
                kind: "upgrade".into(),
                ..Default::default()
            }),
            None => Err(bad("id is not a plugin id")),
            Some(_) => Ok(PluginAction {
                kind: "upgrade".into(),
                id: Some(plugin_id(record.get("id"), "id")?),
                scope: optional_scope(record.get("scope"))?,
                ..Default::default()
            }),
        },
        Some("install") => {
            let id = plugin_id(record.get("id"), "id")?;
            if !marketplace_id_re().is_match(&id) {
                return Err(bad("install needs name@marketplace"));
            }
            Ok(PluginAction {
                kind: "install".into(),
                id: Some(id),
                scope: optional_scope(record.get("scope"))?,
                ..Default::default()
            })
        }
        Some("feature") => {
            let on = record
                .get("on")
                .and_then(Value::as_bool)
                .ok_or_else(|| bad("on must be a boolean"))?;
            Ok(PluginAction {
                kind: "feature".into(),
                id: Some(plugin_id(record.get("id"), "id")?),
                feature: Some(token(record.get("feature"), "feature")?),
                on: Some(on),
                ..Default::default()
            })
        }
        Some("configSet") => {
            let value = record.get("value").and_then(Value::as_str);
            let Some(value) = value else {
                return Err(bad(
                    "value must be a non-empty single-line string that does not start with '-'",
                ));
            };
            if value.is_empty() || value.len() > 2000 || control(value) || value.starts_with('-') {
                return Err(bad(
                    "value must be a non-empty single-line string that does not start with '-'",
                ));
            }
            Ok(PluginAction {
                kind: "configSet".into(),
                id: Some(plugin_id(record.get("id"), "id")?),
                key: Some(token(record.get("key"), "key")?),
                value: Some(value.to_string()),
                ..Default::default()
            })
        }
        Some("configDelete") => Ok(PluginAction {
            kind: "configDelete".into(),
            id: Some(plugin_id(record.get("id"), "id")?),
            key: Some(token(record.get("key"), "key")?),
            ..Default::default()
        }),
        Some("marketplaceAdd") => {
            let Some(source) = record.get("source").and_then(Value::as_str) else {
                return Err(bad(
                    "source must be a non-empty single-line string that does not start with '-'",
                ));
            };
            let source = source.trim();
            if source.is_empty()
                || source.len() > 2000
                || control(source)
                || source.starts_with('-')
            {
                return Err(bad(
                    "source must be a non-empty single-line string that does not start with '-'",
                ));
            }
            Ok(PluginAction {
                kind: "marketplaceAdd".into(),
                source: Some(source.to_string()),
                ..Default::default()
            })
        }
        Some("marketplaceRemove") => Ok(PluginAction {
            kind: "marketplaceRemove".into(),
            name: Some(token(record.get("name"), "name")?),
            ..Default::default()
        }),
        Some("marketplaceUpdate") => match record.get("name") {
            Some(Value::Null) => Ok(PluginAction {
                kind: "marketplaceUpdate".into(),
                ..Default::default()
            }),
            None => Err(bad("name must be 1-100 chars of letters, digits, . _ -")),
            Some(_) => Ok(PluginAction {
                kind: "marketplaceUpdate".into(),
                name: Some(token(record.get("name"), "name")?),
                ..Default::default()
            }),
        },
        Some("doctor") => {
            let fix = record
                .get("fix")
                .and_then(Value::as_bool)
                .ok_or_else(|| bad("fix must be a boolean"))?;
            Ok(PluginAction {
                kind: "doctor".into(),
                fix: Some(fix),
                ..Default::default()
            })
        }
        Some(other) => Err(bad(&format!(
            "unknown action {}",
            serde_json::to_string(other).unwrap_or_else(|_| "\"\"".into())
        ))),
        None => Err(bad("unknown action undefined")),
    }
}

fn scope_args(scope: Option<&String>) -> Vec<String> {
    match scope {
        Some(scope) => vec!["--scope".into(), scope.clone()],
        None => Vec::new(),
    }
}

/// 动作 → `omp` 的参数数组（不含可执行文件）。
pub fn plugin_action_args(action: &PluginAction) -> Vec<String> {
    match action.kind.as_str() {
        "enable" | "disable" | "uninstall" => {
            let mut args = vec![
                "plugin".into(),
                action.kind.clone(),
                action.id.clone().unwrap_or_default(),
            ];
            args.extend(scope_args(action.scope.as_ref()));
            args.push("--json".into());
            args
        }
        "upgrade" => match &action.id {
            None => vec!["plugin".into(), "upgrade".into(), "--json".into()],
            Some(id) => {
                let mut args = vec!["plugin".into(), "upgrade".into(), id.clone()];
                args.extend(scope_args(action.scope.as_ref()));
                args.push("--json".into());
                args
            }
        },
        "install" => {
            let mut args = vec![
                "plugin".into(),
                "install".into(),
                action.id.clone().unwrap_or_default(),
            ];
            args.extend(scope_args(action.scope.as_ref()));
            args.push("--json".into());
            args
        }
        "feature" => vec![
            "plugin".into(),
            "features".into(),
            action.id.clone().unwrap_or_default(),
            if action.on.unwrap_or(false) {
                "--enable".to_string()
            } else {
                "--disable".to_string()
            },
            action.feature.clone().unwrap_or_default(),
            "--json".into(),
        ],
        "configSet" => vec![
            "plugin".into(),
            "config".into(),
            "set".into(),
            action.id.clone().unwrap_or_default(),
            action.key.clone().unwrap_or_default(),
            action.value.clone().unwrap_or_default(),
        ],
        "configDelete" => vec![
            "plugin".into(),
            "config".into(),
            "delete".into(),
            action.id.clone().unwrap_or_default(),
            action.key.clone().unwrap_or_default(),
        ],
        "marketplaceAdd" => vec![
            "plugin".into(),
            "marketplace".into(),
            "add".into(),
            action.source.clone().unwrap_or_default(),
        ],
        "marketplaceRemove" => vec![
            "plugin".into(),
            "marketplace".into(),
            "remove".into(),
            action.name.clone().unwrap_or_default(),
        ],
        "marketplaceUpdate" => match &action.name {
            None => vec!["plugin".into(), "marketplace".into(), "update".into()],
            Some(name) => vec![
                "plugin".into(),
                "marketplace".into(),
                "update".into(),
                name.clone(),
            ],
        },
        "doctor" => {
            if action.fix == Some(true) {
                vec![
                    "plugin".into(),
                    "doctor".into(),
                    "--json".into(),
                    "--fix".into(),
                ]
            } else {
                vec!["plugin".into(), "doctor".into(), "--json".into()]
            }
        }
        _ => Vec::new(),
    }
}

fn run_checked(runner: &OmpRunner, args: Vec<String>) -> Result<String, String> {
    let output = runner.run(args.clone())?;
    if output.code == 0 {
        return Ok(output.stdout_text());
    }
    let stdout = output.stdout_text();
    let stderr = output.stderr_text();
    let mut message = action_message(&stdout);
    if message.is_empty() {
        message = action_message(&stderr);
    }
    if message.is_empty() {
        let head: Vec<String> = args.iter().take(3).cloned().collect();
        message = format!("omp {} exited with code {}", head.join(" "), output.code);
    }
    Err(message)
}

pub fn list_plugins(runner: &OmpRunner) -> Result<Value, String> {
    // 读取类命令互不依赖，和参考版 Promise.all 一样一起跑；失败时先报列表的错。
    let (list, marketplaces) = std::thread::scope(|scope| {
        let list = scope.spawn(|| {
            run_checked(
                runner,
                vec!["plugin".into(), "list".into(), "--json".into()],
            )
        });
        let marketplaces = scope.spawn(|| {
            run_checked(
                runner,
                vec!["plugin".into(), "marketplace".into(), "list".into()],
            )
        });
        (
            list.join()
                .unwrap_or_else(|_| Err("omp plugin list panicked".into())),
            marketplaces
                .join()
                .unwrap_or_else(|_| Err("omp plugin marketplace list panicked".into())),
        )
    });
    let list = list?;
    let marketplaces = marketplaces?;
    let mut snapshot = parse_plugin_list(&list)?;
    let marketplaces = parse_marketplace_list(&marketplaces)?;
    if let Some(map) = snapshot.as_object_mut() {
        map.insert("marketplaces".into(), Value::Array(marketplaces));
    }
    Ok(snapshot)
}

pub fn discover_plugins(runner: &OmpRunner, marketplace: &str) -> Result<Value, String> {
    let stdout = run_checked(
        runner,
        vec!["plugin".into(), "discover".into(), marketplace.to_string()],
    )?;
    Ok(Value::Array(parse_discover(&stdout)?))
}

pub fn read_plugin_config(runner: &OmpRunner, id: &str) -> Result<Value, String> {
    let stdout = run_checked(
        runner,
        vec![
            "plugin".into(),
            "config".into(),
            "list".into(),
            id.to_string(),
            "--json".into(),
        ],
    )?;
    parse_plugin_config(&stdout)
}

fn action_queue() -> &'static Mutex<()> {
    static QUEUE: OnceLock<Mutex<()>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(()))
}

pub fn run_plugin_action(runner: &OmpRunner, action: &PluginAction) -> Result<Value, String> {
    let _guard = action_queue().lock();
    let stdout = run_checked(runner, plugin_action_args(action))?;
    if action.kind == "doctor" {
        Ok(json!({ "text": "", "checks": parse_doctor(&stdout)? }))
    } else {
        Ok(json!({ "text": action_message(&stdout), "checks": Value::Null }))
    }
}

pub fn parse_marketplace_name(value: &Value) -> Result<String, String> {
    token(Some(value), "marketplace")
}

pub fn parse_plugin_name(value: &Value) -> Result<String, String> {
    plugin_id(Some(value), "plugin")
}

fn runner_for(
    state: &AppState,
    timeout_ms: u64,
    project: Option<String>,
) -> Result<OmpRunner, String> {
    let cwd = match project {
        Some(project) => std::path::PathBuf::from(project),
        None => service_cwd(state)?,
    };
    OmpRunner::new(state, &cwd, Duration::from_millis(timeout_ms))
}

pub fn handle_list(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let project = project_path(state, args.first().unwrap_or(&Value::Null))?;
    let runner = runner_for(state, READ_TIMEOUT_MS, project)?;
    list_plugins(&runner)
}

pub fn handle_discover(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let marketplace = parse_marketplace_name(args.first().unwrap_or(&Value::Null))?;
    let runner = runner_for(state, READ_TIMEOUT_MS, None)?;
    discover_plugins(&runner, &marketplace)
}

pub fn handle_config(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let plugin = parse_plugin_name(args.first().unwrap_or(&Value::Null))?;
    let runner = runner_for(state, READ_TIMEOUT_MS, None)?;
    read_plugin_config(&runner, &plugin)
}

pub fn handle_action(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let action = parse_plugin_action(args.first().unwrap_or(&Value::Null))?;
    let project_value = args.get(1).unwrap_or(&Value::Null);
    let project = if action.scope.as_deref() == Some("project") {
        if project_value.is_null() {
            return Err("project scope needs a projectId".into());
        }
        project_path(state, project_value)?
    } else {
        None
    };
    if action.scope.as_deref() == Some("project") && project.is_none() {
        return Err("project scope needs a projectId".into());
    }
    let runner = runner_for(state, ACTION_TIMEOUT_MS, project)?;
    run_plugin_action(&runner, &action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plugin_lists_and_merges_marketplace_installs() {
        let stdout = r#"✔ Loaded plugins
{
  "npm": [{"name": "p", "version": "1.2", "manifest": {"description": "d", "features": {"f": {"description": "fd", "default": true}}, "settings": {"n": {"type": "number", "default": 1}}}, "enabledFeatures": ["f"], "enabled": false}],
  "marketplace": [
    {"id": "m@market", "entries": [{"scope": "user", "version": "1", "enabled": false}]},
    {"id": "m@market", "entries": [{"scope": "project", "version": "2"}]}
  ]
}"#;
        let snapshot = parse_plugin_list(stdout).expect("list");
        assert_eq!(snapshot["npm"][0]["name"], json!("p"));
        assert_eq!(snapshot["npm"][0]["enabled"], json!(false));
        assert_eq!(snapshot["npm"][0]["features"][0]["default"], json!(true));
        assert_eq!(snapshot["npm"][0]["settings"]["n"]["type"], json!("number"));
        assert_eq!(snapshot["marketplace"].as_array().unwrap().len(), 1);
        assert_eq!(
            snapshot["marketplace"][0]["installs"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(snapshot["marketplace"][0]["name"], json!("m"));
        assert_eq!(snapshot["marketplace"][0]["marketplace"], json!("market"));
    }

    #[test]
    fn parses_marketplace_and_discover_text() {
        let list = "Configured Marketplaces:\n\n  official  anthropics/claude-plugins-official\n  comm  anthropics/claude-plugins-community\n";
        let markets = parse_marketplace_list(list).expect("markets");
        assert_eq!(markets.len(), 2);
        assert_eq!(markets[0]["name"], json!("official"));
        assert_eq!(
            markets[1]["source"],
            json!("anthropics/claude-plugins-community")
        );
        let discover = "Available Plugins (official):\n\n  demo@1.2.0\n    First line\n    Second line\n  other\n";
        let plugins = parse_discover(discover).expect("discover");
        assert_eq!(plugins.len(), 2);
        assert_eq!(plugins[0]["version"], json!("1.2.0"));
        assert_eq!(plugins[0]["description"], json!("First line Second line"));
        assert_eq!(plugins[1]["version"], Value::Null);
    }

    #[test]
    fn empty_text_states_are_empty() {
        assert!(parse_marketplace_list("No marketplaces configured\n")
            .unwrap()
            .is_empty());
        assert!(parse_discover("No plugins available\n").unwrap().is_empty());
    }

    #[test]
    fn validates_actions_and_builds_args() {
        let action =
            parse_plugin_action(&json!({"kind": "install", "id": "p@m", "scope": "project"}))
                .expect("action");
        assert_eq!(
            plugin_action_args(&action),
            vec!["plugin", "install", "p@m", "--scope", "project", "--json"]
        );
        let action = parse_plugin_action(&json!({"kind": "upgrade", "id": null})).expect("upgrade");
        assert_eq!(
            plugin_action_args(&action),
            vec!["plugin", "upgrade", "--json"]
        );
        let action =
            parse_plugin_action(&json!({"kind": "feature", "id": "p", "feature": "f", "on": true}))
                .expect("feature");
        assert_eq!(
            plugin_action_args(&action),
            vec!["plugin", "features", "p", "--enable", "f", "--json"]
        );
        let action =
            parse_plugin_action(&json!({"kind": "configSet", "id": "p", "key": "k", "value": "v"}))
                .expect("config");
        assert_eq!(
            plugin_action_args(&action),
            vec!["plugin", "config", "set", "p", "k", "v"]
        );
        assert!(parse_plugin_action(
            &json!({"kind": "configSet", "id": "p", "key": "k", "value": "-1"})
        )
        .is_err());
        assert!(parse_plugin_action(&json!({"kind": "install", "id": "p"})).is_err());
        assert!(parse_plugin_action(&json!({"kind": "nope"})).is_err());
    }

    #[test]
    fn extracts_messages_and_doctor_checks() {
        assert_eq!(action_message("✔ Installed p\n{\"x\":1}\n"), "Installed p");
        assert_eq!(action_message("{\"enabled\":\"p\"}"), "");
        let checks = parse_doctor(
            r#"[{"name":"a","status":"ok","message":"fine"},{"name":"b","status":"weird"}]"#,
        )
        .expect("doctor");
        assert_eq!(checks[0]["status"], json!("ok"));
        assert_eq!(checks[1]["status"], json!("error"));
    }
}
