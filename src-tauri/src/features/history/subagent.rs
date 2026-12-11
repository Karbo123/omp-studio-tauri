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

pub fn record(session_file: Option<&str>, name: &str) -> Value {
    let empty = json!({
        "messages": null,
        "truncated": false,
        "output": null,
        "unavailable": null,
        "error": null,
        "fallbackModel": null,
    });
    let Some(session_file) = session_file else {
        let mut value = empty;
        value["unavailable"] = json!("no_session");
        return value;
    };
    let Some((jsonl, md)) = paths(session_file, name) else {
        let mut value = empty;
        value["unavailable"] = json!("error");
        value["error"] = json!(format!("invalid subagent name: {name}"));
        return value;
    };
    let mut record = empty;
    match read_tail(&jsonl, DETAIL_BYTES as u64) {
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
    match read_tail(&md, OUTPUT_MAX_BYTES) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_names() {
        assert!(valid_name("Outer-3.Inner"));
        assert!(!valid_name(".."));
        assert!(!valid_name("a/b"));
        assert!(!valid_name(""));
    }

    #[test]
    fn reads_record_and_output() {
        let dir = std::env::temp_dir().join(format!("omp-studio-subagent-{}", std::process::id()));
        let session = dir.join("session.jsonl");
        let sub = dir.join("session");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(&session, "").unwrap();
        std::fs::write(
            sub.join("Agent.jsonl"),
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .unwrap();
        std::fs::write(sub.join("Agent.md"), "done").unwrap();
        let value = record(Some(session.to_str().unwrap()), "Agent");
        assert_eq!(value["output"], "done");
        assert_eq!(value["messages"][0]["role"], "user");
        std::fs::remove_dir_all(&dir).ok();
    }
}
