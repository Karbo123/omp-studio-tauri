// IPC 参数校验：渲染进程传来的一切都当不可信输入。形状（类型、长度、枚举）在这里查，
// id 是否存在由各 handler 查表确认。错误文案是英文，和 git 模块的领域错误一致。
use serde_json::Value;

use super::branches::SwitchTarget;
use super::review::{HunkRef, LinesRef};

pub const MAX_LINE: i64 = 10_000_000;
pub const MAX_LINES_PER_OP: i64 = 100_000;
pub const REVIEW_COMMENTS_MAX: usize = 200;
/// 分支名、远端引用的长度上限（git 本身没有硬上限，这里只防超长输入）。
pub const BRANCH_MAX: usize = 255;

pub fn string(
    value: &Value,
    name: &str,
    max_chars: usize,
    allow_empty: bool,
) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{name} must be a string"))?;
    if text.encode_utf16().count() > max_chars {
        return Err(format!("{name} must be at most {max_chars} characters"));
    }
    if !allow_empty && text.is_empty() {
        return Err(format!("{name} must not be empty"));
    }
    Ok(text.to_string())
}

pub fn boolean(value: &Value, name: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{name} must be a boolean"))
}

pub fn integer(value: &Value, name: &str, min: i64, max: i64) -> Result<i64, String> {
    let number = value
        .as_i64()
        .ok_or_else(|| format!("{name} must be an integer between {min} and {max}"))?;
    if number < min || number > max {
        return Err(format!("{name} must be an integer between {min} and {max}"));
    }
    Ok(number)
}

pub fn one_of(value: &Value, name: &str, allowed: &[&str]) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("{name} must be one of {}", allowed.join(" | ")))?;
    if allowed.contains(&text) {
        Ok(text.to_string())
    } else {
        Err(format!("{name} must be one of {}", allowed.join(" | ")))
    }
}

pub fn record<'a>(
    value: &'a Value,
    name: &str,
) -> Result<&'a serde_json::Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{name} must be an object"))
}

pub fn switch_target(value: &Value) -> Result<SwitchTarget, String> {
    let record = record(value, "target")?;
    let kind = one_of(
        record.get("kind").unwrap_or(&Value::Null),
        "target.kind",
        &["local", "remote", "create"],
    )?;
    if kind == "remote" {
        return Ok(SwitchTarget::Remote {
            ref_name: string(
                record.get("ref").unwrap_or(&Value::Null),
                "target.ref",
                BRANCH_MAX,
                false,
            )?,
        });
    }
    let name = string(
        record.get("name").unwrap_or(&Value::Null),
        "target.name",
        BRANCH_MAX,
        false,
    )?;
    Ok(if kind == "local" {
        SwitchTarget::Local { name }
    } else {
        SwitchTarget::Create { name }
    })
}

pub fn task_id(value: &Value) -> Result<String, String> {
    string(value, "taskId", 200, false)
}

pub fn project_id(value: &Value) -> Result<String, String> {
    string(value, "projectId", 200, false)
}

fn hunk_fields(record: &serde_json::Map<String, Value>) -> Result<(usize, String), String> {
    let index = integer(
        record.get("index").unwrap_or(&Value::Null),
        "hunk.index",
        0,
        100_000,
    )?;
    let header = string(
        record.get("header").unwrap_or(&Value::Null),
        "hunk.header",
        1000,
        false,
    )?;
    Ok((index as usize, header))
}

pub fn hunk_ref(value: &Value) -> Result<HunkRef, String> {
    let record = record(value, "hunk")?;
    let (index, header) = hunk_fields(record)?;
    Ok(HunkRef { index, header })
}

pub fn lines_ref(value: &Value) -> Result<LinesRef, String> {
    let record = record(value, "ref")?;
    let (index, header) = hunk_fields(record)?;
    let lines = record
        .get("lines")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!("ref.lines must be an array of 1–{MAX_LINES_PER_OP} line indices")
        })?;
    if lines.is_empty() || lines.len() as i64 > MAX_LINES_PER_OP {
        return Err(format!(
            "ref.lines must be an array of 1–{MAX_LINES_PER_OP} line indices"
        ));
    }
    let mut indices = Vec::with_capacity(lines.len());
    for line in lines {
        indices.push(integer(line, "ref.lines[]", 0, MAX_LINES_PER_OP)? as usize);
    }
    Ok(LinesRef {
        index,
        header,
        lines: indices,
    })
}

pub struct ReviewComment {
    pub file: String,
    pub start_line: i64,
    pub end_line: i64,
    pub side: String,
    pub body: String,
}

pub fn review_comments(value: &Value) -> Result<Vec<ReviewComment>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("comments must be an array of 1–{REVIEW_COMMENTS_MAX} items"))?;
    if items.is_empty() || items.len() > REVIEW_COMMENTS_MAX {
        return Err(format!(
            "comments must be an array of 1–{REVIEW_COMMENTS_MAX} items"
        ));
    }
    let mut comments = Vec::with_capacity(items.len());
    for item in items {
        let record = record(item, "comment")?;
        let start_line = integer(
            record.get("startLine").unwrap_or(&Value::Null),
            "comment.startLine",
            1,
            MAX_LINE,
        )?;
        let end_line = integer(
            record.get("endLine").unwrap_or(&Value::Null),
            "comment.endLine",
            1,
            MAX_LINE,
        )?;
        if end_line < start_line {
            return Err("comment.endLine must not be less than startLine".into());
        }
        comments.push(ReviewComment {
            file: string(
                record.get("file").unwrap_or(&Value::Null),
                "comment.file",
                1024,
                false,
            )?,
            start_line,
            end_line,
            side: one_of(
                record.get("side").unwrap_or(&Value::Null),
                "comment.side",
                &["old", "new"],
            )?,
            body: string(
                record.get("body").unwrap_or(&Value::Null),
                "comment.body",
                20_000,
                false,
            )?,
        });
    }
    Ok(comments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_hunk_and_lines_refs() {
        let hunk = hunk_ref(&json!({ "index": 2, "header": "@@ -1 +1 @@" })).unwrap();
        assert_eq!(hunk.index, 2);
        assert_eq!(hunk.header, "@@ -1 +1 @@");
        assert!(hunk_ref(&json!({ "index": -1, "header": "x" })).is_err());
        assert!(hunk_ref(&json!({ "index": 0, "header": "" })).is_err());

        let lines = lines_ref(&json!({
            "index": 0,
            "header": "@@ -1 +1 @@",
            "lines": [1, 3]
        }))
        .unwrap();
        assert_eq!(lines.lines, vec![1, 3]);
        assert!(lines_ref(&json!({ "index": 0, "header": "x", "lines": [] })).is_err());
    }

    #[test]
    fn validates_review_comments() {
        let comments = review_comments(&json!([{
            "file": "a.ts",
            "startLine": 2,
            "endLine": 4,
            "side": "old",
            "body": "x"
        }]))
        .unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].end_line, 4);
        assert!(review_comments(&json!([])).is_err());
        assert!(review_comments(&json!([{
            "file": "a.ts", "startLine": 4, "endLine": 2, "side": "new", "body": "x"
        }]))
        .is_err());
        assert!(review_comments(&json!([{
            "file": "a.ts", "startLine": 1, "endLine": 1, "side": "both", "body": "x"
        }]))
        .is_err());
    }

    #[test]
    fn validates_switch_targets() {
        assert_eq!(
            switch_target(&json!({ "kind": "local", "name": "main" })).unwrap(),
            SwitchTarget::Local {
                name: "main".into()
            }
        );
        assert_eq!(
            switch_target(&json!({ "kind": "remote", "ref": "origin/x" })).unwrap(),
            SwitchTarget::Remote {
                ref_name: "origin/x".into()
            }
        );
        assert_eq!(
            switch_target(&json!({ "kind": "create", "name": " 功能 " })).unwrap(),
            SwitchTarget::Create {
                name: " 功能 ".into()
            }
        );
        assert!(switch_target(&json!({ "kind": "bogus", "name": "x" })).is_err());
        assert!(switch_target(&json!({ "kind": "local", "ref": "origin/x" })).is_err());
        assert!(switch_target(&json!({ "kind": "remote", "name": "x" })).is_err());
        assert!(switch_target(&json!({ "kind": "local", "name": "" })).is_err());
        assert!(switch_target(&json!({ "kind": "remote", "ref": 1 })).is_err());
        assert!(
            switch_target(&json!({ "kind": "create", "name": "x".repeat(BRANCH_MAX + 1) }))
                .is_err()
        );
        assert!(switch_target(&json!(null)).is_err());
    }

    #[test]
    fn string_limits_are_in_characters() {
        assert_eq!(string(&json!("中文"), "path", 2, false).unwrap(), "中文");
        assert!(string(&json!("中文"), "path", 1, false).is_err());
        assert!(string(&json!(""), "path", 10, false).is_err());
        assert_eq!(string(&json!(""), "body", 10, true).unwrap(), "");
    }
}
