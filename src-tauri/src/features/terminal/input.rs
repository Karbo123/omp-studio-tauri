// 终端 IPC 的参数校验（纯函数）。渲染进程传来的一切都不可信；文案和上限与 Electron 版
// src/main/terminal/input.ts、src/main/ipc/validate.ts 一致。
use serde_json::Value;

pub const TERMINAL_INPUT_MAX_CHARS: usize = 65_536;
pub const TERMINAL_SIZE_RANGE: (u16, u16) = (2, 1000);
const KEY_MAX_CHARS: usize = 200;
const SHELL_PATH_MAX_CHARS: usize = 1024;

fn parse_string(value: &Value, name: &str, max_chars: usize) -> Result<String, String> {
    let Some(text) = value.as_str() else {
        return Err(format!("{name} 必须是字符串"));
    };
    if crate::commands::arg::utf16_len(text) > max_chars {
        return Err(format!("{name} 超过 {max_chars} 个字符"));
    }
    if text.is_empty() {
        return Err(format!("{name} 不能为空"));
    }
    Ok(text.to_owned())
}

/// 键是任务 id 或草稿的键；是否真的存在由管理器取目录时确认。
pub fn terminal_key(value: &Value) -> Result<String, String> {
    parse_string(value, "terminal key", KEY_MAX_CHARS)
}

pub fn draft_key(value: &Value) -> Result<String, String> {
    let key = parse_string(value, "draft key", KEY_MAX_CHARS)?;
    if !key.starts_with("new:") {
        return Err("draft key 必须以 new: 开头".to_owned());
    }
    Ok(key)
}

pub fn task_id(value: &Value) -> Result<String, String> {
    parse_string(value, "taskId", KEY_MAX_CHARS)
}

pub fn shell_path(value: &Value) -> Result<String, String> {
    parse_string(value, "terminal shell", SHELL_PATH_MAX_CHARS)
}

fn dimension(value: &Value, name: &str) -> Result<u16, String> {
    let (min, max) = TERMINAL_SIZE_RANGE;
    match value.as_f64() {
        Some(number)
            if number.fract() == 0.0 && number >= f64::from(min) && number <= f64::from(max) =>
        {
            Ok(number as u16)
        }
        _ => Err(format!("{name} 必须是 {min}–{max} 的整数")),
    }
}

pub fn size(cols: &Value, rows: &Value) -> Result<(u16, u16), String> {
    Ok((dimension(cols, "cols")?, dimension(rows, "rows")?))
}

/// 键盘输入：字符串，可以为空以外的任意内容（控制字符、转义序列都是合法输入），只限长度。
pub fn input(value: &Value) -> Result<String, String> {
    let Some(text) = value.as_str() else {
        return Err("data 必须是字符串".to_owned());
    };
    if text.is_empty() {
        return Err("data 不能为空".to_owned());
    }
    if crate::commands::arg::utf16_len(text) > TERMINAL_INPUT_MAX_CHARS {
        return Err(format!("data 超过 {TERMINAL_INPUT_MAX_CHARS} 个字符"));
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn terminal_key_is_a_non_empty_limited_string() {
        assert_eq!(terminal_key(&json!("task-1")).unwrap(), "task-1");
        assert_eq!(terminal_key(&json!("new:chats")).unwrap(), "new:chats");
        assert_eq!(terminal_key(&json!("x".repeat(200))).unwrap().len(), 200);
        assert_eq!(
            terminal_key(&json!("")).unwrap_err(),
            "terminal key 不能为空"
        );
        assert_eq!(
            terminal_key(&json!(7)).unwrap_err(),
            "terminal key 必须是字符串"
        );
        assert_eq!(
            terminal_key(&json!("x".repeat(201))).unwrap_err(),
            "terminal key 超过 200 个字符"
        );
        // JS `String.length` 按 UTF-16 码元：一个 emoji 算 2，100 个正好 200。
        assert!(terminal_key(&json!("😀".repeat(100))).is_ok());
        assert!(terminal_key(&json!("😀".repeat(101))).is_err());
    }

    #[test]
    fn draft_key_must_start_with_new() {
        assert_eq!(draft_key(&json!("new:abc")).unwrap(), "new:abc");
        assert_eq!(draft_key(&json!("new:chats")).unwrap(), "new:chats");
        assert_eq!(
            draft_key(&json!("task-1")).unwrap_err(),
            "draft key 必须以 new: 开头"
        );
        assert_eq!(draft_key(&json!("")).unwrap_err(), "draft key 不能为空");
    }

    #[test]
    fn size_range_is_two_to_one_thousand() {
        assert_eq!(size(&json!(80), &json!(24)).unwrap(), (80, 24));
        assert_eq!(size(&json!(2), &json!(1000)).unwrap(), (2, 1000));
        assert_eq!(size(&json!(80.0), &json!(24)).unwrap(), (80, 24));
        assert_eq!(
            size(&json!(1), &json!(24)).unwrap_err(),
            "cols 必须是 2–1000 的整数"
        );
        assert_eq!(
            size(&json!(80), &json!(1001)).unwrap_err(),
            "rows 必须是 2–1000 的整数"
        );
        assert!(size(&json!(80.5), &json!(24)).is_err());
        assert!(size(&json!("80"), &json!(24)).is_err());
        assert!(size(&json!(null), &json!(24)).is_err());
    }

    #[test]
    fn input_allows_control_characters_but_limits_length() {
        assert_eq!(input(&json!("\u{1b}[A")).unwrap(), "\u{1b}[A");
        assert_eq!(input(&json!("")).unwrap_err(), "data 不能为空");
        assert_eq!(input(&json!(null)).unwrap_err(), "data 必须是字符串");
        assert!(input(&json!("x".repeat(TERMINAL_INPUT_MAX_CHARS))).is_ok());
        assert_eq!(
            input(&json!("x".repeat(TERMINAL_INPUT_MAX_CHARS + 1))).unwrap_err(),
            "data 超过 65536 个字符"
        );
        assert!(input(&json!("😀".repeat(TERMINAL_INPUT_MAX_CHARS / 2))).is_ok());
        assert!(input(&json!("😀".repeat(TERMINAL_INPUT_MAX_CHARS / 2 + 1))).is_err());
    }
}
