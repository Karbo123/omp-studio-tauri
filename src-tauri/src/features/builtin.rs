// 和会话无关的 omp 内置命令（/tools /session /changelog /memory /mcp）：在服务进程里发 prompt，
// 收集 command_output 直到应答；应答 agentInvoked=true 说明命令被当成消息发给了模型，按失败处理。
use serde_json::Value;

fn plain_arg(value: &Value, label: &str) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{label} must be a string"))?
        .to_string();
    if text.is_empty() || text.len() > 4096 || text.chars().any(char::is_control) {
        return Err(format!("{label} must be a non-empty single-line string"));
    }
    Ok(text)
}

fn name_arg(value: &Value, label: &str) -> Result<String, String> {
    let text = plain_arg(value, label)?;
    if text.len() > 200 || text.chars().any(char::is_whitespace) {
        return Err(format!("{label} must not contain whitespace"));
    }
    Ok(text)
}

fn quote_arg(value: &Value, label: &str) -> Result<String, String> {
    let text = plain_arg(value, label)?;
    Ok(if text.chars().any(|ch| ch.is_whitespace() || ch == '\'') {
        format!("\"{text}\"")
    } else {
        text
    })
}

pub fn builtin_text(cmd: &Value) -> Result<String, String> {
    let kind = cmd
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "builtin command needs a kind".to_string())?;
    match kind {
        "tools" => Ok("/tools".into()),
        "session" => Ok("/session".into()),
        "changelog" => Ok("/changelog".into()),
        "memory" => {
            let op = cmd.get("op").and_then(Value::as_str).unwrap_or_default();
            if ![
                "view", "stats", "diagnose", "queue", "sync", "clear", "reset", "rebuild",
            ]
            .contains(&op)
            {
                return Err(format!("unknown memory op {op}"));
            }
            Ok(format!("/memory {op}"))
        }
        "mcp" => mcp_text(cmd),
        other => Err(format!("unknown builtin command {other}")),
    }
}

fn mcp_text(cmd: &Value) -> Result<String, String> {
    let op = cmd.get("op").and_then(Value::as_str).unwrap_or_default();
    match op {
        "list" => Ok("/mcp list".into()),
        "remove" => {
            let name = name_arg(cmd.get("name").unwrap_or(&Value::Null), "name")?;
            let scope = scope_arg(cmd)?;
            Ok(format!("/mcp remove {name} --scope {scope}"))
        }
        "add" => {
            let name = name_arg(cmd.get("name").unwrap_or(&Value::Null), "name")?;
            let scope = scope_arg(cmd)?;
            let head = format!("/mcp add {name} --scope {scope}");
            let spec = cmd
                .get("spec")
                .ok_or_else(|| "mcp add needs a spec".to_string())?;
            match spec.get("type").and_then(Value::as_str).unwrap_or_default() {
                "remote" => {
                    let url = plain_arg(spec.get("url").unwrap_or(&Value::Null), "url")?;
                    let transport = spec
                        .get("transport")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if transport != "http" && transport != "sse" {
                        return Err("transport must be http or sse".into());
                    }
                    let mut text = format!("{head} --url {url} --transport {transport}");
                    if let Some(token) = spec.get("token") {
                        text.push_str(&format!(" --token {}", plain_arg(token, "token")?));
                    }
                    Ok(text)
                }
                "stdio" => {
                    let command =
                        quote_arg(spec.get("command").unwrap_or(&Value::Null), "command")?;
                    let mut text = format!("{head} -- {command}");
                    if let Some(args) = spec.get("args").and_then(Value::as_array) {
                        for arg in args {
                            text.push(' ');
                            text.push_str(&quote_arg(arg, "arg")?);
                        }
                    }
                    Ok(text)
                }
                _ => Err("spec.type must be remote or stdio".into()),
            }
        }
        "enable" | "disable" | "test" => {
            let name = name_arg(cmd.get("name").unwrap_or(&Value::Null), "name")?;
            Ok(format!("/mcp {op} {name}"))
        }
        other => Err(format!("unknown mcp op {other}")),
    }
}

fn scope_arg(cmd: &Value) -> Result<String, String> {
    let scope = cmd.get("scope").and_then(Value::as_str).unwrap_or_default();
    if scope != "user" && scope != "project" {
        return Err("scope must be user or project".into());
    }
    Ok(scope.to_string())
}

pub fn command_name(text: &str) -> Result<String, String> {
    text.strip_prefix('/')
        .and_then(|rest| rest.split_whitespace().next())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("not a slash command: {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_simple_commands() {
        assert_eq!(builtin_text(&json!({"kind":"tools"})).unwrap(), "/tools");
        assert_eq!(
            builtin_text(&json!({"kind":"memory","op":"stats"})).unwrap(),
            "/memory stats"
        );
        assert_eq!(
            builtin_text(&json!({"kind":"mcp","op":"list"})).unwrap(),
            "/mcp list"
        );
        assert_eq!(
            builtin_text(&json!({"kind":"mcp","op":"remove","name":"x","scope":"user"})).unwrap(),
            "/mcp remove x --scope user"
        );
    }

    #[test]
    fn builds_mcp_add() {
        assert_eq!(
            builtin_text(&json!({
                "kind":"mcp","op":"add","name":"srv","scope":"project",
                "spec":{"type":"stdio","command":"npx","args":["-y","pkg"]}
            }))
            .unwrap(),
            "/mcp add srv --scope project -- npx -y pkg"
        );
        assert_eq!(
            builtin_text(&json!({
                "kind":"mcp","op":"add","name":"remote","scope":"user",
                "spec":{"type":"remote","url":"https://x","transport":"http","token":"t"}
            }))
            .unwrap(),
            "/mcp add remote --scope user --url https://x --transport http --token t"
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert!(builtin_text(&json!({"kind":"memory","op":"nope"})).is_err());
        assert!(
            builtin_text(&json!({"kind":"mcp","op":"remove","name":"a b","scope":"user"})).is_err()
        );
        assert!(
            builtin_text(&json!({"kind":"mcp","op":"remove","name":"x","scope":"bad"})).is_err()
        );
        assert_eq!(command_name("/tools x").unwrap(), "tools");
    }
}
