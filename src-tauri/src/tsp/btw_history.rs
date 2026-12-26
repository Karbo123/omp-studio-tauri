// 旁路提问的历史：omp 把每个话题存成 `<会话文件去掉 .jsonl>/btw-history/entry-<id>.json`。
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

const MAX_BYTES: u64 = 1_000_000;
const MAX_RECORDS: usize = 50;
const STATUSES: [&str; 5] = ["running", "complete", "cancelled", "error", "interrupted"];

pub fn history_dir(session_file: &str) -> Option<PathBuf> {
    let stem = session_file.strip_suffix(".jsonl")?;
    Some(Path::new(&format!("{stem}/btw-history")).to_path_buf())
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

static INJECT_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<inject>(.*?)(?:</inject>|$)").expect("static regex"));

/// 回答里要转给主会话的那一段（omp 的 `<inject>` 块）显示成引用，不露标签。
fn rewrite_inject(answer: &str) -> String {
    let quote = |body: &str| {
        body.trim()
            .split('\n')
            .map(|line| format!("> {line}").trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let replaced = INJECT_BLOCK.replace_all(answer, |caps: &regex::Captures| {
        format!(
            "\n{}\n",
            quote(caps.get(1).map(|m| m.as_str()).unwrap_or(""))
        )
    });
    replaced.trim().to_string()
}

fn parse_turn(value: &Value) -> Option<Value> {
    let question = value.get("question")?.as_str()?;
    let answer = rewrite_inject(value.get("answer")?.as_str()?);
    let status = value.get("status")?.as_str()?;
    if !STATUSES.contains(&status) {
        return None;
    }
    let created_at = finite(value.get("createdAt"))?;
    let updated_at = finite(value.get("updatedAt"))?;
    let mut turn = serde_json::json!({
        "question": question,
        "answer": answer,
        "status": status,
        "createdAt": created_at,
        "updatedAt": updated_at,
    });
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        turn["error"] = Value::String(error.to_string());
    }
    Some(turn)
}

pub fn parse_entry(text: &str) -> Option<Value> {
    let raw: Value = serde_json::from_str(text).ok()?;
    let id = raw.get("id")?.as_str()?;
    if id.is_empty() {
        return None;
    }
    let mut record = parse_turn(&raw)?;
    record["id"] = Value::String(id.to_string());
    record["leafId"] = raw.get("leafId").cloned().unwrap_or(Value::Null);
    if let Some(follow_ups) = raw.get("followUps") {
        let follow_ups = follow_ups.as_array()?;
        let mut parsed = Vec::new();
        for turn in follow_ups {
            parsed.push(parse_turn(turn)?);
        }
        if !parsed.is_empty() {
            record["followUps"] = Value::Array(parsed);
        }
    }
    Some(record)
}

/// 写它的进程已经不在、磁盘上还标着 running 的一问：按 interrupted 读（并进镜像时只对磁盘独有的记录调用）。
pub fn interrupt_running(record: &mut Value) {
    if let Some(latest) = record
        .get_mut("followUps")
        .and_then(Value::as_array_mut)
        .and_then(|turns| turns.last_mut())
    {
        if latest.get("status").and_then(Value::as_str) == Some("running") {
            latest["status"] = Value::String("interrupted".into());
        }
        return;
    }
    if record.get("status").and_then(Value::as_str) == Some("running") {
        record["status"] = Value::String("interrupted".into());
    }
}

/// 读会话的全部话题（最新 50 个，从新到旧）；目录不存在返回空。
pub fn read_history(session_file: &str) -> Vec<Value> {
    let Some(dir) = history_dir(session_file) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("entry-") || !name.ends_with(".json") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > MAX_BYTES {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Some(record) = parse_entry(&text) else {
            continue;
        };
        records.push(record);
    }
    records.sort_by_key(|record| {
        std::cmp::Reverse(record.get("createdAt").and_then(Value::as_i64).unwrap_or(0))
    });
    records.truncate(MAX_RECORDS);
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_sidecar_directory() {
        let dir = std::env::temp_dir().join(format!("omp-btw-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let session = dir.join("s.jsonl");
        std::fs::write(&session, "").unwrap();
        let history = dir.join("s").join("btw-history");
        std::fs::create_dir_all(&history).unwrap();
        let entry = serde_json::json!({
            "id": "abc", "question": "q", "answer": "a",
            "status": "running", "createdAt": 10, "updatedAt": 20,
        });
        std::fs::write(history.join("entry-abc.json"), entry.to_string()).unwrap();
        let records = read_history(&session.to_string_lossy());
        assert_eq!(records.len(), 1);
        // 读盘只解析，不猜进程死活；并进镜像时由 merge_btw_disk 给磁盘独有的 running 记录标 interrupted。
        assert_eq!(records[0]["status"], "running");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quotes_inject_blocks_in_disk_answers() {
        let entry = serde_json::json!({
            "id": "abc", "question": "q", "answer": "Sure.\n<inject>\nrun the tests\n</inject>",
            "status": "complete", "createdAt": 10, "updatedAt": 20,
        });
        let parsed = parse_entry(&entry.to_string()).unwrap();
        assert_eq!(parsed["answer"], "Sure.\n\n> run the tests");
    }

    #[test]
    fn parses_entries_and_marks_running_interrupted() {
        let entry = serde_json::json!({
            "id": "abc", "leafId": null, "question": "q", "answer": "a",
            "status": "running", "createdAt": 10, "updatedAt": 20,
        });
        let mut parsed = parse_entry(&entry.to_string()).unwrap();
        assert_eq!(parsed["id"], "abc");
        interrupt_running(&mut parsed);
        assert_eq!(parsed["status"], "interrupted");
        assert!(parse_entry("{}").is_none());
    }
}
