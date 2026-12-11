// 设置 → 集成 → SSH 主机：`omp ssh list|add|remove`（omp 18.12.5 的 CLI，没有 rpc 命令）。
// 读写都只经 omp 自己的命令，不直接改 ssh.json。参数用数组、值一律写成 `--flag=value`。
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::process::CommandOutput;
use crate::state::AppState;

use super::{
    arg_bool, arg_integer, arg_one_of, arg_record, arg_string, project_path, service_cwd, OmpRunner,
};

const SSH_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SshHost {
    pub name: String,
    pub scope: String,
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub compat: bool,
}

#[derive(Clone, Debug)]
pub struct SshHostInput {
    pub name: String,
    pub host: String,
    pub username: Option<String>,
    pub port: Option<u32>,
    pub key_path: Option<String>,
    pub description: Option<String>,
    pub compat: bool,
    pub scope: String,
}

fn has_control(value: &str) -> bool {
    value.chars().any(|ch| ch.is_control())
}

fn check_ssh_name(name: &str) -> Result<&str, String> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if valid {
        Ok(name)
    } else {
        Err("name may only contain letters, digits, . _ -".into())
    }
}

/// 地址和用户名最终会交给 ssh：不允许空白，也不允许以 `-` 开头（否则会被 ssh 当成选项）。
fn ssh_word<'a>(value: &'a str, label: &str) -> Result<&'a str, String> {
    let mut chars = value.chars();
    let valid = match chars.next() {
        Some(first) => !first.is_whitespace() && first != '-' && value.len() <= 255,
        None => false,
    };
    if valid && !chars.any(char::is_whitespace) && !has_control(value) {
        Ok(value)
    } else {
        Err(format!("{label} is invalid"))
    }
}

fn single_line<'a>(value: &'a str, label: &str, max_chars: usize) -> Result<&'a str, String> {
    if value.trim().is_empty() || value.len() > max_chars || has_control(value) {
        Err(format!("{label} is invalid"))
    } else {
        Ok(value)
    }
}

/// 添加主机的 CLI 参数（不含 `omp`）。校验失败抛错，不改写输入。
pub fn ssh_add_args(input: &SshHostInput) -> Result<Vec<String>, String> {
    let mut args = vec![
        "ssh".to_string(),
        "add".to_string(),
        check_ssh_name(&input.name)?.to_string(),
        format!("--host={}", ssh_word(&input.host, "host")?),
    ];
    if let Some(username) = input.username.as_deref().filter(|value| !value.is_empty()) {
        args.push(format!("--user={}", ssh_word(username, "user")?));
    }
    if let Some(port) = input.port {
        if !(1..=65535).contains(&port) {
            return Err("port must be 1-65535".into());
        }
        args.push(format!("--port={port}"));
    }
    if let Some(key_path) = input.key_path.as_deref().filter(|value| !value.is_empty()) {
        args.push(format!("--key={}", single_line(key_path, "key", 1024)?));
    }
    if let Some(description) = input
        .description
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        args.push(format!(
            "--desc={}",
            single_line(description, "description", 500)?
        ));
    }
    if input.compat {
        args.push("--compat".into());
    }
    args.push(format!("--scope={}", input.scope));
    args.push("--json".into());
    Ok(args)
}

pub fn ssh_remove_args(name: &str, scope: &str) -> Result<Vec<String>, String> {
    Ok(vec![
        "ssh".into(),
        "remove".into(),
        check_ssh_name(name)?.to_string(),
        format!("--scope={scope}"),
        "--json".into(),
    ])
}

/// 解析 `ssh list --json`；形状不对抛错（界面显示原文）。
pub fn parse_ssh_list(stdout: &str) -> Result<Vec<SshHost>, String> {
    let parsed: Value = serde_json::from_str(stdout)
        .map_err(|_| format!("omp ssh list did not print JSON: {}", trim_preview(stdout)))?;
    let top = parsed
        .as_object()
        .ok_or_else(|| "omp ssh list: expected a JSON object".to_string())?;
    let mut hosts = Vec::new();
    for scope in ["user", "project"] {
        let Some(group) = top.get(scope).and_then(Value::as_object) else {
            return Err(format!("omp ssh list: missing \"{scope}\""));
        };
        for (name, entry) in group {
            let Some(fields) = entry.as_object() else {
                return Err(format!("omp ssh list: bad entry \"{name}\""));
            };
            let Some(host) = fields.get("host").and_then(Value::as_str) else {
                return Err(format!("omp ssh list: bad entry \"{name}\""));
            };
            hosts.push(SshHost {
                name: name.clone(),
                scope: scope.to_string(),
                host: host.to_string(),
                username: fields
                    .get("username")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                port: fields
                    .get("port")
                    .and_then(Value::as_u64)
                    .and_then(|port| u32::try_from(port).ok()),
                key_path: fields
                    .get("keyPath")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                description: fields
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                compat: fields
                    .get("compat")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
    }
    Ok(hosts)
}

fn trim_preview(stdout: &str) -> String {
    let chars: Vec<char> = stdout.trim().chars().collect();
    chars.iter().take(300).collect()
}

/// 写操作的结果：成功返回 omp 的一句话，失败抛带原话的错（去掉 `Error: ` 前缀）。
pub fn ssh_write_result(output: &CommandOutput) -> Result<String, String> {
    let stdout = output.stdout_text();
    if output.code == 0 {
        return Ok(stdout.trim().to_string());
    }
    let stderr = output.stderr_text();
    let text = if !stdout.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    let message = text
        .strip_prefix("Error:")
        .map(str::trim_start)
        .unwrap_or(text);
    if message.is_empty() {
        Err(format!("omp ssh exited with code {}", output.code))
    } else {
        Err(message.to_string())
    }
}

pub fn list_ssh_hosts(runner: &OmpRunner) -> Result<Vec<SshHost>, String> {
    let output = runner.run(vec!["ssh".into(), "list".into(), "--json".into()])?;
    if output.code != 0 {
        ssh_write_result(&output)?;
    }
    parse_ssh_list(&output.stdout_text())
}

pub fn run_ssh_write(runner: &OmpRunner, args: Vec<String>) -> Result<String, String> {
    let output = runner.run(args)?;
    ssh_write_result(&output)
}

fn optional_string(
    record: &serde_json::Map<String, Value>,
    key: &str,
    max_chars: usize,
) -> Result<Option<String>, String> {
    match record.get(key) {
        None => Ok(None),
        Some(value) => Ok(Some(arg_string(value, key, max_chars, true)?)),
    }
}

pub fn parse_ssh_host_input(value: &Value) -> Result<SshHostInput, String> {
    let record = arg_record(value, "input")?;
    let port = match record.get("port") {
        None | Some(Value::Null) => None,
        Some(value) => Some(arg_integer(value, "port", 1, 65535)? as u32),
    };
    Ok(SshHostInput {
        name: arg_string(
            record.get("name").unwrap_or(&Value::Null),
            "name",
            64,
            false,
        )?,
        host: arg_string(
            record.get("host").unwrap_or(&Value::Null),
            "host",
            255,
            false,
        )?,
        username: optional_string(record, "username", 255)?,
        port,
        key_path: optional_string(record, "keyPath", 1024)?,
        description: optional_string(record, "description", 500)?,
        compat: arg_bool(record.get("compat").unwrap_or(&Value::Null), "compat")?,
        scope: arg_one_of(
            record.get("scope").unwrap_or(&Value::Null),
            "scope",
            &["user", "project"],
        )?,
    })
}

fn runner_for(state: &AppState, project: Option<String>) -> Result<OmpRunner, String> {
    let cwd = match project {
        Some(project) => std::path::PathBuf::from(project),
        None => service_cwd(state)?,
    };
    OmpRunner::new(state, &cwd, Duration::from_millis(SSH_TIMEOUT_MS))
}

pub fn handle_list(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let project = project_path(state, args.first().unwrap_or(&Value::Null))?;
    let runner = runner_for(state, project)?;
    let hosts = list_ssh_hosts(&runner)?;
    serde_json::to_value(hosts).map_err(|error| error.to_string())
}

pub fn handle_add(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let input = parse_ssh_host_input(args.first().unwrap_or(&Value::Null))?;
    let project = project_path(state, args.get(1).unwrap_or(&Value::Null))?;
    if input.scope == "project" && project.is_none() {
        return Err("项目范围的主机需要 projectId".into());
    }
    let runner = runner_for(
        state,
        if input.scope == "project" {
            project
        } else {
            None
        },
    )?;
    let text = run_ssh_write(&runner, ssh_add_args(&input)?)?;
    Ok(json!({ "text": text }))
}

pub fn handle_remove(state: &AppState, args: &[Value]) -> Result<Value, String> {
    let name = arg_string(args.first().unwrap_or(&Value::Null), "name", 64, false)?;
    let scope = arg_one_of(
        args.get(1).unwrap_or(&Value::Null),
        "scope",
        &["user", "project"],
    )?;
    let project = project_path(state, args.get(2).unwrap_or(&Value::Null))?;
    if scope == "project" && project.is_none() {
        return Err("项目范围的主机需要 projectId".into());
    }
    let runner = runner_for(state, if scope == "project" { project } else { None })?;
    let text = run_ssh_write(&runner, ssh_remove_args(&name, &scope)?)?;
    Ok(json!({ "text": text }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> SshHostInput {
        SshHostInput {
            name: "box".into(),
            host: "example.com".into(),
            username: Some("me".into()),
            port: Some(2222),
            key_path: Some("C:\\keys\\id".into()),
            description: Some("dev box".into()),
            compat: true,
            scope: "user".into(),
        }
    }

    #[test]
    fn builds_add_arguments() {
        let args = ssh_add_args(&input()).expect("args");
        assert_eq!(
            args,
            vec![
                "ssh",
                "add",
                "box",
                "--host=example.com",
                "--user=me",
                "--port=2222",
                "--key=C:\\keys\\id",
                "--desc=dev box",
                "--compat",
                "--scope=user",
                "--json"
            ]
        );
    }

    #[test]
    fn rejects_bad_names_and_words() {
        let mut bad = input();
        bad.name = "bad name".into();
        assert_eq!(
            ssh_add_args(&bad),
            Err("name may only contain letters, digits, . _ -".into())
        );
        let mut bad = input();
        bad.host = "-oops".into();
        assert_eq!(ssh_add_args(&bad), Err("host is invalid".into()));
        let mut bad = input();
        bad.port = Some(0);
        assert_eq!(ssh_add_args(&bad), Err("port must be 1-65535".into()));
    }

    #[test]
    fn parses_host_lists() {
        let stdout = r#"{
            "project": {"p1": {"host": "p.example.com", "port": 22}},
            "user": {"u1": {"host": "u.example.com", "username": "me", "compat": true}}
        }"#;
        let hosts = parse_ssh_list(stdout).expect("hosts");
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].name, "u1");
        assert_eq!(hosts[0].scope, "user");
        assert_eq!(hosts[0].username.as_deref(), Some("me"));
        assert!(hosts[0].compat);
        assert_eq!(hosts[1].name, "p1");
        assert_eq!(hosts[1].port, Some(22));
    }

    #[test]
    fn missing_scope_is_an_error() {
        assert!(parse_ssh_list(r#"{"user":{}}"#).is_err());
    }
}
