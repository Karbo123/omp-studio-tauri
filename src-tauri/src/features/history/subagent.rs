// 子代理记录：只读 omp 的存档 `<会话文件去掉 .jsonl>/<名字>.jsonl` 和 `<名字>.md`。
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

const DETAIL_MESSAGES: usize = 300;
const DETAIL_BYTES: usize = 8 * 1024 * 1024;
const OUTPUT_MAX_BYTES: u64 = 512 * 1024;

fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && (bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        && !name.contains("..")
}

fn paths(session_file: &str, name: &str) -> Option<(PathBuf, PathBuf)> {
    if !valid_name(name) {
        return None;
    }
    let path = Path::new(session_file);
    let file_name = path.file_name()?.to_str()?;
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".jsonl")?;
    let stem = &file_name[..stem.len()];
    let dir = path.parent()?.join(stem);
    let jsonl = dir.join(format!("{name}.jsonl"));
    let md = dir.join(format!("{name}.md"));
    (jsonl.parent() == Some(dir.as_path()) && md.parent() == Some(dir.as_path()))
        .then_some((jsonl, md))
}

/// omp 的 retry fallback：出错换模型时追加 `model_change`；之后有非错误助手回复来自别的模型就算换回去了。
#[derive(Default)]
struct FallbackTracker {
    model: Option<String>,
}

impl FallbackTracker {
    fn entry(&mut self, entry: &serde_json::Map<String, Value>) {
        if entry.get("type").and_then(Value::as_str) == Some("model_change") {
            let fallback = entry.get("role").and_then(Value::as_str) == Some("fallback")
                || entry
                    .get("resolvedModelIsFallback")
                    .and_then(Value::as_bool)
                    == Some(true);
            self.model = if fallback {
                entry
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            } else {
                None
            };
            return;
        }
        if self.model.is_none() || entry.get("type").and_then(Value::as_str) != Some("message") {
            return;
        }
        let Some(message) = entry.get("message").and_then(Value::as_object) else {
            return;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant")
            || message.get("stopReason").and_then(Value::as_str) == Some("error")
        {
            return;
        }
        let (Some(provider), Some(model)) = (
            message.get("provider").and_then(Value::as_str),
            message.get("model").and_then(Value::as_str),
        ) else {
            return;
        };
        if format!("{provider}/{model}") != self.model.as_deref().unwrap_or_default() {
            self.model = None;
        }
    }

    fn current(&self) -> Option<String> {
        self.model.clone()
    }
}

fn read_tail(file: &Path, max: u64) -> std::io::Result<(String, bool)> {
    let mut handle = std::fs::File::open(file)?;
    let size = handle.metadata()?.len();
    if size <= max {
        let mut text = String::new();
        handle.read_to_string(&mut text)?;
        return Ok((text, false));
    }
    handle.seek(SeekFrom::Start(size - max))?;
    let mut bytes = vec![0; max as usize];
    handle.read_exact(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let text = text
        .split_once('\n')
        .map(|(_, rest)| rest.to_string())
        .unwrap_or(text);
    Ok((text, true))
}

fn empty() -> Value {
    json!({
        "messages": null,
        "truncated": false,
        "output": null,
        "unavailable": null,
        "error": null,
        "fallbackModel": null,
    })
}

/// 读一个候选会话文件旁的子代理记录。
fn read_at(jsonl: &Path, md: &Path) -> Value {
    let mut record = empty();
    match read_tail(jsonl, DETAIL_BYTES as u64) {
        Ok((text, file_truncated)) => {
            let mut messages = Vec::new();
            let mut fallback = FallbackTracker::default();
            for line in text.lines() {
                let Ok(entry) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let Some(entry) = entry.as_object() else {
                    continue;
                };
                fallback.entry(entry);
                if entry.get("type").and_then(Value::as_str) == Some("message") {
                    if let Some(message) = entry.get("message") {
                        messages.push(message.clone());
                    }
                }
            }
            let mut start = messages.len().saturating_sub(DETAIL_MESSAGES);
            let mut bytes = 0usize;
            for index in (start..messages.len()).rev() {
                bytes += serde_json::to_string(&messages[index])
                    .map(|text| text.len())
                    .unwrap_or(0);
                if bytes > DETAIL_BYTES {
                    start = index + 1;
                    break;
                }
            }
            let truncated = file_truncated || start > 0;
            record["messages"] = Value::Array(messages.split_off(start));
            record["truncated"] = json!(truncated);
            record["fallbackModel"] = json!(fallback.current());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            record["unavailable"] = json!("no_file");
        }
        Err(error) => {
            record["unavailable"] = json!("error");
            record["error"] = json!(error.to_string());
        }
    }
    match read_tail(md, OUTPUT_MAX_BYTES) {
        Ok((text, _)) => record["output"] = json!(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            if record["unavailable"].is_null() {
                record["unavailable"] = json!("error");
                record["error"] = json!(error.to_string());
            }
        }
    }
    record
}

/// 读一个子代理的记录和最终输出；文件不存在、读失败都以 `unavailable` + 原因返回，不抛错。
/// `files` 是候选列表（当前会话 + 回溯前 + fork 父会话）：omp 换会话文件时旧记录留在旧文件旁，
/// 前一个候选缺失且没有 `.md` 时继续往历史文件找。
pub fn record(files: &[String], name: &str) -> Value {
    if files.is_empty() {
        let mut value = empty();
        value["unavailable"] = json!("no_session");
        return value;
    }
    if !valid_name(name) {
        let mut value = empty();
        value["unavailable"] = json!("error");
        value["error"] = json!(format!("invalid subagent name: {name}"));
        return value;
    }
    let mut missing: Option<Value> = None;
    let mut saw_path = false;
    for session_file in files {
        let Some((jsonl, md)) = paths(session_file, name) else {
            continue;
        };
        saw_path = true;
        let record = read_at(&jsonl, &md);
        // 找到了记录（哪怕是为空的消息列表）或确定性错误：以它为准，不再往更旧的文件回退。
        let found = record["messages"] != Value::Null
            || record["output"] != Value::Null
            || record["unavailable"].as_str() != Some("no_file");
        if found {
            return record;
        }
        missing.get_or_insert(record);
    }
    if let Some(record) = missing {
        return record;
    }
    let mut value = empty();
    value["unavailable"] = json!("error");
    value["error"] = json!(if saw_path {
        format!("invalid session file: {name}")
    } else {
        format!("invalid subagent name: {name}")
    });
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omp-studio-subagent-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `dir/<stem>.jsonl` 和它的子代理目录 `dir/<stem>/`。
    fn session(dir: &Path, stem: &str) -> (String, PathBuf) {
        let file = dir.join(format!("{stem}.jsonl"));
        let sub = dir.join(stem);
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(&file, "").unwrap();
        (file.to_string_lossy().into_owned(), sub)
    }

    #[test]
    fn validates_names() {
        assert!(valid_name("Outer-3.Inner"));
        assert!(!valid_name(".."));
        assert!(!valid_name("a/b"));
        assert!(!valid_name(""));
    }

    #[test]
    fn reads_record_and_output() {
        let dir = scratch();
        let (session, sub) = session(&dir, "session");
        std::fs::write(
            sub.join("Agent.jsonl"),
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .unwrap();
        std::fs::write(sub.join("Agent.md"), "done").unwrap();
        let value = record(&[session], "Agent");
        assert_eq!(value["output"], "done");
        assert_eq!(value["messages"][0]["role"], "user");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn falls_back_to_older_candidate_sessions() {
        let dir = scratch();
        let (current, _) = session(&dir, "current");
        let (old, old_sub) = session(&dir, "old");
        std::fs::write(
            old_sub.join("Legacy.jsonl"),
            "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":\"old\"}}\n",
        )
        .unwrap();
        let value = record(&[current, old], "Legacy");
        assert_eq!(value["unavailable"], Value::Null);
        assert_eq!(value["messages"].as_array().unwrap().len(), 1);
        assert_eq!(value["messages"][0]["role"], "assistant");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stops_at_the_first_record_even_when_it_is_empty() {
        let dir = scratch();
        let (current, current_sub) = session(&dir, "current");
        let (old, old_sub) = session(&dir, "old");
        std::fs::write(current_sub.join("Agent.jsonl"), "").unwrap();
        std::fs::write(
            old_sub.join("Agent.jsonl"),
            "{\"type\":\"message\",\"message\":{\"role\":\"user\"}}\n",
        )
        .unwrap();
        let value = record(&[current, old], "Agent");
        assert_eq!(value["unavailable"], Value::Null);
        assert_eq!(value["messages"], json!([]));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stops_at_a_deterministic_error_instead_of_falling_back() {
        let dir = scratch();
        let (current, current_sub) = session(&dir, "current");
        let (old, old_sub) = session(&dir, "old");
        // 记录路径是个目录：读失败不是 no_file，不能继续往更旧的文件找。
        std::fs::create_dir(current_sub.join("Broken.jsonl")).unwrap();
        std::fs::write(
            old_sub.join("Broken.jsonl"),
            "{\"type\":\"message\",\"message\":{\"role\":\"user\"}}\n",
        )
        .unwrap();
        let value = record(&[current, old], "Broken");
        assert_eq!(value["unavailable"], "error");
        assert!(!value["error"].as_str().unwrap().is_empty());
        assert_eq!(value["messages"], Value::Null);
        assert_eq!(value["output"], Value::Null);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stops_at_an_output_only_record() {
        let dir = scratch();
        let (current, current_sub) = session(&dir, "current");
        let (old, old_sub) = session(&dir, "old");
        std::fs::write(current_sub.join("Agent.md"), "final answer").unwrap();
        std::fs::write(
            old_sub.join("Agent.jsonl"),
            "{\"type\":\"message\",\"message\":{\"role\":\"user\"}}\n",
        )
        .unwrap();
        let value = record(&[current, old], "Agent");
        // 与 Electron 版一致：`.jsonl` 缺失时 unavailable 仍是 no_file；有 `.md` 就不再往更旧的文件回退。
        assert_eq!(value["unavailable"], "no_file");
        assert_eq!(value["output"], "final answer");
        assert_eq!(value["messages"], Value::Null);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reports_unavailable_for_missing_sessions_names_and_records() {
        let dir = scratch();
        let (current, _) = session(&dir, "current");
        assert_eq!(record(&[], "Agent")["unavailable"], "no_session");
        let bad = record(&[current.clone()], "../x");
        assert_eq!(bad["unavailable"], "error");
        assert!(bad["error"]
            .as_str()
            .unwrap()
            .contains("invalid subagent name"));
        assert_eq!(
            record(&[current.clone()], "Gamma")["unavailable"],
            "no_file"
        );
        // 会话文件不是 .jsonl：拼不出记录路径（参考版同样报 invalid subagent name）。
        let not_jsonl = vec![dir.join("session.txt").to_string_lossy().into_owned()];
        let invalid = record(&not_jsonl, "Agent");
        assert_eq!(invalid["unavailable"], "error");
        assert!(invalid["error"]
            .as_str()
            .unwrap()
            .contains("invalid subagent name"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
