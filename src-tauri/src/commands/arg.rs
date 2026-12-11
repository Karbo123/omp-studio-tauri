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

pub fn task_id(value: &Value) -> Result<String, String> {
    let id = string(value, "taskId")?;
    if id.is_empty() {
        return Err("taskId 不能为空".into());
    }
    if id.chars().count() > 200 {
        return Err("taskId 超过 200 个字符".into());
    }
    Ok(id)
}

pub fn project_id(value: &Value) -> Result<String, String> {
    let id = string(value, "projectId")?;
    if id.is_empty() {
        return Err("projectId 不能为空".into());
    }
    if id.chars().count() > 200 {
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
    }
}
