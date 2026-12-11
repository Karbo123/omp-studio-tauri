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
    let dir = Path::new(session_file).with_extension("");
    let jsonl = dir.join(format!("{name}.jsonl"));
    let md = dir.join(format!("{name}.md"));
    (jsonl.parent() == Some(dir.as_path()) && md.parent() == Some(dir.as_path())).then_some((jsonl, md))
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
    let text = text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or(text);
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
            for line in text.lines() {
                let Ok(entry) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if entry.get("type").and_then(Value::as_str) == Some("message") {
                    if let Some(message) = entry.get("message") {
                        messages.push(message.clone());
                    }
                }
            }
            let mut start = messages.len().saturating_sub(DETAIL_MESSAGES);
            let mut bytes = 0usize;
            for index in (start..messages.len()).rev() {
                bytes += serde_json::to_string(&messages[index]).map(|text| text.len()).unwrap_or(0);
                if bytes > DETAIL_BYTES {
                    start = index + 1;
                    break;
                }
            }
            let truncated = file_truncated || start > 0;
            record["messages"] = Value::Array(messages.split_off(start));
            record["truncated"] = json!(truncated);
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
        std::fs::write(sub.join("Agent.jsonl"), "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n").unwrap();
        std::fs::write(sub.join("Agent.md"), "done").unwrap();
        let value = record(Some(session.to_str().unwrap()), "Agent");
        assert_eq!(value["output"], "done");
        assert_eq!(value["messages"][0]["role"], "user");
        std::fs::remove_dir_all(&dir).ok();
    }
}
