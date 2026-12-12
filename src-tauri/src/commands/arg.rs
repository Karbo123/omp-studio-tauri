// IPC 参数校验：渲染进程传来的一切都当不可信输入（docs/architecture/security.md「preload 和 IPC」）。
use serde_json::Value;

pub fn string(value: &Value, name: &str) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{name} 必须是字符串"))
}

pub fn boolean(value: &Value, name: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{name} 必须是布尔值"))
}

pub fn integer(value: &Value, name: &str) -> Result<i64, String> {
    value.as_i64().ok_or_else(|| format!("{name} 必须是整数"))
}

pub fn number(value: &Value, name: &str) -> Result<f64, String> {
    value.as_f64().ok_or_else(|| format!("{name} 必须是数字"))
}

pub fn record<'a>(
    value: &'a Value,
    name: &str,
) -> Result<&'a serde_json::Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{name} 必须是对象"))
}

pub fn array<'a>(value: &'a Value, name: &str) -> Result<&'a Vec<Value>, String> {
    value.as_array().ok_or_else(|| format!("{name} 必须是数组"))
}

/// IPC 的字符上限按 JS 的 `String.length`（UTF-16 码元）算：一个 emoji 算 2。
/// 参考版 `parseString` 用的就是 `.length`；`str::len()` 是字节、`chars().count()` 是标量个数，都会放宽上限。
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 子代理名（参考版 `parseAgentName`）：≤128 个 UTF-16 码元，且是合法名字。
pub fn agent_name(value: &Value) -> Result<String, String> {
    let name = string(value, "name")?;
    if utf16_len(&name) > 128 {
        return Err("name 超过 128 个字符".into());
    }
    if name.is_empty() {
        return Err("name 不能为空".into());
    }
    if !crate::tsp::subagent_revival::is_agent_name(&name) {
        return Err("name 不是合法的子代理名".into());
    }
    Ok(name)
}

pub fn task_id(value: &Value) -> Result<String, String> {
    let id = string(value, "taskId")?;
    if id.is_empty() {
        return Err("taskId 不能为空".into());
    }
    if utf16_len(&id) > 200 {
        return Err("taskId 超过 200 个字符".into());
    }
    Ok(id)
}

pub fn project_id(value: &Value) -> Result<String, String> {
    let id = string(value, "projectId")?;
    if id.is_empty() {
        return Err("projectId 不能为空".into());
    }
    if utf16_len(&id) > 200 {
        return Err("projectId 超过 200 个字符".into());
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bounds_ids_like_the_reference_validator() {
        assert_eq!(task_id(&json!("abc")).as_deref(), Ok("abc"));
        assert_eq!(project_id(&json!("p")).as_deref(), Ok("p"));
        assert!(task_id(&json!("")).is_err());
        assert!(project_id(&json!("")).is_err());
        assert!(task_id(&json!("x".repeat(201))).is_err());
        assert!(project_id(&json!("x".repeat(201))).is_err());
        assert!(task_id(&json!(42)).is_err());
        // JS `String.length` 按 UTF-16 码元：一个 emoji 算 2，100 个正好 200。
        let emoji = "😀";
        assert_eq!(utf16_len(emoji), 2);
        assert!(task_id(&json!(emoji.repeat(100))).is_ok());
        assert!(task_id(&json!(emoji.repeat(101))).is_err());
        assert!(agent_name(&json!("Outer-3.Inner")).is_ok());
        assert!(agent_name(&json!("a/b")).is_err());
        assert!(agent_name(&json!("x".repeat(129))).is_err());
    }
}
